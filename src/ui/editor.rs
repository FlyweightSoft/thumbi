//! The editor of code: SQL, JSON, YAML. Line numbers, colors, folding,
//! suggestions, marks under what is wrong, find and replace.
//!
//! It fills what it is in. Return, Escape and ⌘Z it has no use for go on to
//! the window.

mod area;
mod find;
mod rows;
mod suggest;

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::accesskit::ActionData;
use gpui::prelude::*;
use gpui::{
    AccessibleAction, AnyWindowHandle, App, Axis, Bounds, ClipboardItem, Context, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Role, ShapedLine, SharedString, Subscription,
    Task, TextRun, UTF16Selection, Window, actions, anchored, deferred, div, point, px,
};
use lsp_types::{Diagnostic, DiagnosticSeverity};

use self::area::Area;
use self::find::Find;
use self::rows::{Region, Row, Wrap};
pub use self::suggest::CompletionProvider;
use self::suggest::Suggest;
use super::code::{self, Kind as Color};
use super::input::edit::{Edit, Kind, utf16_offset};
use super::input::{self, BLINK};
use super::look::{Copy, Cut, Paste, Redo, SelectAll, Undo, look};
use super::menu::{ContextMenuExt as _, PopupMenuItem};
use super::scrollbar::{ScrollBar, Scrolls};
use super::theme::ActiveTheme as _;

actions!(
    thumbi_editor,
    [
        Tab,
        ShiftTab,
        Indent,
        Outdent,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        FindOpen,
        FindNext,
        FindPrevious,
        FindClose,
    ]
);

/// (Moving and deleting are bound for every box: see `input::bind_keys`.)
const CONTEXT: &str = "Input ThumbiInput ThumbiEditor";

pub fn bind_keys(cx: &mut App) {
    let on = Some("ThumbiEditor");
    let find = Some("ThumbiFind > Input");
    cx.bind_keys([
        KeyBinding::new("tab", Tab, on),
        KeyBinding::new("shift-tab", ShiftTab, on),
        KeyBinding::new("secondary-]", Indent, on),
        KeyBinding::new("secondary-[", Outdent, on),
        KeyBinding::new("pageup", PageUp, on),
        KeyBinding::new("pagedown", PageDown, on),
        KeyBinding::new("shift-pageup", SelectPageUp, on),
        KeyBinding::new("shift-pagedown", SelectPageDown, on),
        KeyBinding::new("secondary-f", FindOpen, on),
        KeyBinding::new("secondary-g", FindNext, on),
        KeyBinding::new("secondary-shift-g", FindPrevious, on),
        KeyBinding::new("secondary-f", FindOpen, find),
        KeyBinding::new("secondary-g", FindNext, find),
        KeyBinding::new("secondary-shift-g", FindPrevious, find),
        KeyBinding::new("escape", FindClose, find),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditorEvent {
    /// By the person or by [`EditorState::replace`], not by `set_value`.
    Change,
    /// Also when another window comes to the front.
    Blur,
}

/// Something wrong with a part of the text.
#[derive(Clone, Debug, PartialEq)]
struct Mark {
    range: Range<usize>,
    severity: DiagnosticSeverity,
    message: SharedString,
}

/// How far it is scrolled, and how far it can be.
#[derive(Clone, Default)]
struct Scroll(Rc<Cell<(Point<Pixels>, Point<Pixels>)>>);

impl Scroll {
    fn set(&self, at: Point<Pixels>, most: Point<Pixels>) {
        let x = at.x.clamp(px(0.), most.x);
        let y = at.y.clamp(px(0.), most.y);
        self.0.set((point(x, y), most));
    }
}

impl Scrolls for Scroll {
    fn scrolled(&self) -> Point<Pixels> {
        self.0.get().0
    }

    fn most(&self) -> Point<Pixels> {
        self.0.get().1
    }

    fn go(&self, part: f32, axis: Axis) {
        let (at, most) = self.0.get();
        let at = match axis {
            Axis::Vertical => point(at.x, most.y * part),
            Axis::Horizontal => point(most.x * part, at.y),
        };
        self.set(at, most);
    }
}

/// What the text is measured with, and where it was last drawn.
#[derive(Clone, PartialEq)]
struct Metrics {
    font: Font,
    size: Pixels,
    line_height: Pixels,
    /// How wide a character is.
    em: Pixels,
    /// How wide it is before the text: the line numbers.
    gutter: Pixels,
    bounds: Bounds<Pixels>,
}

/// Above the first row, and under the last.
const PAD: Pixels = px(8.);
const PAD_LEFT: Pixels = px(10.);

/// A row as it is drawn.
struct Shaped {
    line: ShapedLine,
    tabs: Vec<(usize, usize)>,
    /// How far in it begins.
    left: Pixels,
}

impl Shaped {
    /// Where byte `at` of the row is.
    fn x(&self, at: usize) -> Pixels {
        self.left + self.line.x_for_index(rows::to_drawn(&self.tabs, at))
    }

    /// The byte nearest to `x`.
    fn at(&self, x: Pixels) -> usize {
        let x = x - self.left;
        let mut at = self.line.closest_index_for_x(x);
        // (GPUI says the end for all of the last character.)
        let last = self.line.text.char_indices().next_back();
        if let Some((start, _)) = last.filter(|_| at == self.line.text.len()) {
            let middle = (self.line.x_for_index(start) + self.line.width()) / 2.;
            at = if x < middle { start } else { at };
        }
        rows::of_drawn(&self.tabs, at)
    }
}

pub struct EditorState {
    edit: Edit,
    focus: FocusHandle,
    window: AnyWindowHandle,
    language: SharedString,
    placeholder: SharedString,
    numbers: bool,
    wrap: bool,
    /// How many spaces an indent is.
    tab: usize,
    readonly: bool,

    /// Made from the text whenever it changes.
    lines: Vec<Range<usize>>,
    colors: Vec<(Range<usize>, Color)>,
    regions: Vec<Region>,
    /// Where the lines begin that are folded.
    folded: Vec<usize>,
    marks: Vec<Mark>,
    /// The mark under the pointer.
    hovered: Option<usize>,

    /// Made when next needed, for the metrics below.
    rows: Vec<Row>,
    laid: bool,
    widest: Pixels,
    metrics: Option<Metrics>,

    scroll: Scroll,
    /// Scroll to the caret when next drawn.
    show_caret: bool,
    /// Up and Down keep to this, over shorter lines too.
    column: Option<Pixels>,
    /// What the press that is being dragged selected.
    dragging: Option<(Range<usize>, usize)>,
    caret_on: bool,
    _blink: Option<Task<()>>,

    provider: Option<Rc<dyn CompletionProvider>>,
    suggest: Option<Suggest>,
    _asked: Option<Task<()>>,
    find: Option<Find>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for EditorState {}

impl Focusable for EditorState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EditorState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let subs = vec![
            cx.on_focus_in(&focus, window, |this, _, cx| this.blink(cx)),
            cx.on_focus_out(&focus, window, |this, _, _, cx| {
                this._blink = None;
                this.dragging = None;
                this.edit.unmark();
                this.dismiss(cx);
                cx.emit(EditorEvent::Blur);
                cx.notify();
            }),
        ];
        let mut state = Self {
            edit: Edit::default(),
            focus,
            window: window.window_handle(),
            language: SharedString::default(),
            placeholder: SharedString::default(),
            numbers: false,
            wrap: false,
            tab: 4,
            readonly: false,
            lines: Vec::new(),
            colors: Vec::new(),
            regions: Vec::new(),
            folded: Vec::new(),
            marks: Vec::new(),
            hovered: None,
            rows: Vec::new(),
            laid: false,
            widest: px(0.),
            metrics: None,
            scroll: Scroll::default(),
            show_caret: false,
            column: None,
            dragging: None,
            caret_on: true,
            _blink: None,
            provider: None,
            suggest: None,
            _asked: None,
            find: None,
            _subs: subs,
        };
        state.read();
        state
    }

    /// `sql`, `json` or `yaml`; anything else is plain.
    pub fn language(mut self, name: impl Into<SharedString>) -> Self {
        self.language = name.into();
        self.read();
        self
    }

    pub fn line_number(mut self, shown: bool) -> Self {
        self.numbers = shown;
        self
    }

    pub fn soft_wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    pub fn tab_size(mut self, spaces: usize) -> Self {
        self.tab = spaces.max(1);
        self
    }

    pub fn placeholder(mut self, hint: impl Into<SharedString>) -> Self {
        self.placeholder = hint.into();
        self
    }

    pub fn default_value(mut self, text: impl Into<SharedString>) -> Self {
        self.reset(text.into());
        self
    }

    pub fn set_line_number(&mut self, shown: bool, cx: &mut Context<Self>) {
        (self.numbers, self.laid) = (shown, false);
        cx.notify();
    }

    pub fn set_soft_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        (self.wrap, self.laid) = (wrap, false);
        cx.notify();
    }

    pub fn set_tab_size(&mut self, spaces: usize, cx: &mut Context<Self>) {
        (self.tab, self.laid) = (spaces.max(1), false);
        cx.notify();
    }

    /// Only to read, select and copy.
    pub fn set_readonly(&mut self, readonly: bool, cx: &mut Context<Self>) {
        self.readonly = readonly;
        self.dismiss(cx);
        cx.notify();
    }

    /// Where suggestions come from while typing.
    pub fn set_provider(&mut self, provider: Rc<dyn CompletionProvider>) {
        self.provider = Some(provider);
    }

    pub fn text(&self) -> &SharedString {
        self.edit.text()
    }

    pub fn value(&self) -> SharedString {
        self.edit.text().clone()
    }

    /// Show another text from its start, without telling anyone.
    pub fn set_value(
        &mut self,
        text: impl Into<SharedString>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset(text.into());
        self.dismiss(cx);
        cx.notify();
    }

    pub fn cursor(&self) -> usize {
        self.edit.head()
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.edit.selection()
    }

    pub fn selected_text(&self) -> &str {
        self.edit.selected()
    }

    pub fn set_selected_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.edit.select(range);
        self.touched(cx);
    }

    pub fn select_all(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.all(cx);
    }

    /// `text` in place of what is selected. Undo takes it back.
    pub fn replace(&mut self, text: impl AsRef<str>, _: &mut Window, cx: &mut Context<Self>) {
        self.change(self.edit.selection(), text.as_ref(), Kind::Other, cx);
    }

    /// To a line and a place in it, as a language server counts them.
    pub fn set_cursor_position(
        &mut self,
        at: lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go(offset(self.text(), &self.lines, at), false, cx);
        self.focus.focus(window, cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// What is wrong with the text, instead of what was before.
    pub fn set_diagnostics(&mut self, found: &[Diagnostic], cx: &mut Context<Self>) {
        let marks = found.iter().map(|d| {
            let start = offset(self.text(), &self.lines, d.range.start);
            let end = offset(self.text(), &self.lines, d.range.end).max(start);
            Mark {
                range: start..end,
                severity: d.severity.unwrap_or(DiagnosticSeverity::ERROR),
                message: d.message.clone().into(),
            }
        });
        self.marks = marks.collect();
        self.hovered = None;
        cx.notify();
    }

    fn reset(&mut self, text: SharedString) {
        self.edit.reset(text);
        self.edit.go(0, false);
        self.folded.clear();
        self.marks.clear();
        self.scroll = Scroll::default();
        self.column = None;
        self.read();
    }

    /// The text is another one: what is made from it is, too.
    fn read(&mut self) {
        let text = self.edit.text();
        self.lines = rows::lines(text);
        self.colors = code::kinds(&self.language, text);
        self.regions = rows::regions(&self.language, text, &self.lines, &self.colors);
        let starts: Vec<usize> = (self.regions.iter().map(|r| self.lines[r.line].start)).collect();
        self.folded
            .retain(|start| starts.binary_search(start).is_ok());
        self.hovered = None;
        self.laid = false;
        if let Some(find) = &mut self.find {
            find.look(self.edit.text());
        }
    }

    /// As [`Self::read`], with what belongs to a place still at it.
    fn reread(&mut self, before: &str) {
        let (was, added) = changed(before, self.edit.text());
        let moved = |at: usize| at - was.len() + added;
        self.folded = (self.folded.iter().copied())
            .filter(|at| *at <= was.start || *at >= was.end)
            .map(|at| if at <= was.start { at } else { moved(at) })
            .collect();
        self.marks.retain_mut(|mark| {
            let r = &mut mark.range;
            if r.start >= was.end && r.start > was.start {
                *r = moved(r.start)..moved(r.end);
            } else if r.end > was.start {
                // (Changed: it may be right by now.)
                return false;
            }
            true
        });
        self.read();
    }

    /// The caret moved or the text changed: show both.
    fn touched(&mut self, cx: &mut Context<Self>) {
        self.show_caret = true;
        self.column = None;
        // (Never in what is folded away.)
        let (at, lines) = (self.edit.head(), &self.lines);
        let line = rows::line_of(lines, at);
        let hides = |r: &&Region| r.line < line && line < r.end;
        let opened: Vec<usize> = (self.regions.iter().filter(hides))
            .map(|r| lines[r.line].start)
            .collect();
        let folded = self.folded.len();
        self.folded.retain(|start| !opened.contains(start));
        self.laid &= folded == self.folded.len();
        if self._blink.is_some() {
            self.blink(cx);
        }
        cx.notify();
    }

    /// On now, and then on and off.
    fn blink(&mut self, cx: &mut Context<Self>) {
        self.caret_on = true;
        self._blink = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let on = this.update(cx, |this, cx| {
                    this.caret_on = !this.caret_on;
                    cx.notify();
                });
                if on.is_err() {
                    return;
                }
            }
        }));
    }

    fn change(&mut self, range: Range<usize>, text: &str, kind: Kind, cx: &mut Context<Self>) {
        if self.readonly || (range.is_empty() && text.is_empty()) {
            return;
        }
        let before = self.edit.text().clone();
        let now = cx.background_executor().now();
        self.edit.replace(range, text, kind, now);
        self.changed(&before, cx);
    }

    fn changed(&mut self, before: &str, cx: &mut Context<Self>) {
        self.reread(before);
        self.touched(cx);
        cx.emit(EditorEvent::Change);
    }

    /// Typed by the person, and not pasted.
    fn typed(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let mut chars = text.chars();
        let one = chars.next().filter(|_| chars.next().is_none());
        if let Some(c) = one.filter(|_| range.is_empty() && !self.language.is_empty()) {
            let next = self.edit.text()[range.end..].chars().next();
            let closes = matches!(c, ')' | ']' | '}' | '"' | '\'');
            if closes && next == Some(c) {
                // It is there already.
                return self.go(range.end + 1, false, cx);
            }
            let before = self.edit.text()[..range.start].chars().next_back();
            let free = next.is_none_or(|c| c.is_whitespace() || ")]},;".contains(c));
            let pair = match c {
                '(' => "()",
                '[' => "[]",
                '{' => "{}",
                // (Not the one in "don't".)
                _ if before.is_some_and(|c| c.is_alphanumeric() || c == '_') => "",
                '"' => "\"\"",
                '\'' => "''",
                _ => "",
            };
            if free && !pair.is_empty() && !self.readonly {
                self.change(range.clone(), pair, Kind::Type, cx);
                self.edit.go(range.start + 1, false);
                return self.ask_after(text, cx);
            }
        }
        self.change(range, text, Kind::Type, cx);
        self.ask_after(text, cx);
    }

    fn go(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        self.edit.go(to, select);
        self.dismiss(cx);
        self.touched(cx);
    }

    fn all(&mut self, cx: &mut Context<Self>) {
        self.edit.select(0..self.edit.text().len());
        self.dismiss(cx);
        cx.notify();
    }

    // ---- where things are ----

    /// The regions that are folded, in order.
    fn hidden(&self) -> Vec<Region> {
        let is = |r: &&Region| self.folded.contains(&self.lines[r.line].start);
        self.regions.iter().filter(is).copied().collect()
    }

    fn lay_out(&mut self, window: &mut Window) {
        let Some(m) = self.metrics.clone().filter(|_| !self.laid) else {
            return;
        };
        let width = m.bounds.size.width - m.gutter - px(14.);
        let system = window.text_system().clone();
        let mut wrapper = system.line_wrapper(m.font.clone(), m.size);
        let wrap = (self.wrap && width > m.em * 8.).then_some(Wrap {
            wrapper: &mut wrapper,
            width,
            space: m.em,
        });
        let text = self.edit.text().clone();
        self.rows = rows::rows(&text, &self.lines, &self.hidden(), wrap, self.tab);
        self.laid = true;
        // (The longest in bytes is the widest, or near enough: what is seen
        // to be wider counts when it is drawn.)
        let longest = self.rows.iter().max_by_key(|r| r.range.len()).cloned();
        self.widest = longest.map_or(px(0.), |row| {
            let shaped = self.shape(&row, window);
            shaped.left + shaped.line.width()
        });
    }

    /// The row that `at` is in. Of two it is between, the later.
    fn row_of(&self, at: usize) -> usize {
        let after = self.rows.partition_point(|r| r.range.start <= at);
        after.saturating_sub(1)
    }

    /// A row without its colors.
    fn shape(&self, row: &Row, window: &mut Window) -> Shaped {
        let (text, tabs) = rows::expand(&self.edit.text()[row.range.clone()], self.tab);
        let m = self.metrics.as_ref().expect("drawn before");
        let run = TextRun {
            len: text.len(),
            font: m.font.clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = (window.text_system()).shape_line(text.into(), m.size, &[run], None);
        Shaped {
            line,
            tabs,
            left: m.em * row.indent as f32,
        }
    }

    /// Where `at` is, from the top left of the text.
    fn place(&self, at: usize, window: &mut Window) -> Point<Pixels> {
        let ix = self.row_of(at);
        let Some((row, m)) = self.rows.get(ix).zip(self.metrics.as_ref()) else {
            return Point::default();
        };
        let within = at.clamp(row.range.start, row.range.end) - row.range.start;
        point(self.shape(row, window).x(within), m.line_height * ix as f32)
    }

    /// The place in row `ix` nearest to `x`.
    fn nearest(&self, ix: usize, x: Pixels, window: &mut Window) -> usize {
        let Some(row) = self.rows.get(ix) else {
            return self.edit.text().len();
        };
        let at = row.range.start + self.shape(row, window).at(x);
        // The end of a part is the start of the next: stay on this.
        let goes_on = self.rows.get(ix + 1).is_some_and(|next| !next.first);
        match goes_on && at == row.range.end {
            true => self.edit.before(at),
            false => at,
        }
    }

    /// From the window to the text.
    fn inside(&self, at: Point<Pixels>) -> Point<Pixels> {
        let Some(m) = &self.metrics else {
            return Point::default();
        };
        at - m.bounds.origin - point(m.gutter, PAD) + self.scroll.scrolled()
    }

    fn under(&mut self, at: Point<Pixels>, window: &mut Window) -> usize {
        self.lay_out(window);
        let (p, Some(m)) = (self.inside(at), &self.metrics) else {
            return 0;
        };
        if p.y < px(0.) {
            return 0;
        }
        let row = (p.y / m.line_height) as usize;
        if row >= self.rows.len() {
            return self.edit.text().len();
        }
        self.nearest(row, p.x, window)
    }

    /// The start or the end of the row the caret is on.
    fn row_edge(&mut self, end: bool, window: &mut Window) -> usize {
        self.lay_out(window);
        let ix = self.row_of(self.edit.head());
        match self.rows.get(ix) {
            Some(row) if !end => row.range.start,
            Some(_) => self.nearest(ix, px(1e7), window),
            None => self.edit.head(),
        }
    }

    // ---- what the keys do ----

    fn sideways(&mut self, on: bool, select: bool, cx: &mut Context<Self>) {
        let selection = self.edit.selection();
        let to = match (select || selection.is_empty(), on) {
            (true, true) => self.edit.after(self.edit.head()),
            (true, false) => self.edit.before(self.edit.head()),
            (false, true) => selection.end,
            (false, false) => selection.start,
        };
        self.go(to, select, cx);
    }

    fn vertical(&mut self, by: isize, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        if by.abs() == 1
            && !select
            && let Some(suggest) = &mut self.suggest
        {
            suggest.step(by);
            return cx.notify();
        }
        self.lay_out(window);
        let at = self.edit.head();
        let x = self.column.unwrap_or_else(|| self.place(at, window).x);
        let row = self.row_of(at) as isize + by;
        let to = match row {
            ..0 => 0,
            row if row as usize >= self.rows.len() => self.edit.text().len(),
            row => self.nearest(row as usize, x, window),
        };
        self.go(to, select, cx);
        self.column = Some(x);
    }

    /// How many rows are in view at once, less one to go on from.
    fn page(&self) -> isize {
        let m = self.metrics.as_ref();
        m.map_or(1, |m| {
            ((m.bounds.size.height / m.line_height) as isize - 1).max(1)
        })
    }

    fn delete(&mut self, to: usize, cx: &mut Context<Self>) {
        let selection = self.edit.selection();
        let range = match selection.is_empty() {
            false => selection,
            true => self.edit.head().min(to)..self.edit.head().max(to),
        };
        let asked = self.suggest.is_some();
        self.change(range, "", Kind::Delete, cx);
        if asked {
            self.ask_again(cx);
        }
    }

    fn delete_back(&mut self, cx: &mut Context<Self>) {
        let at = self.edit.head();
        let pairs = ["()", "[]", "{}", "\"\"", "''"];
        let within = at.saturating_sub(1)..at + 1;
        let pair = self.edit.text().get(within.clone());
        // Both of a pair with nothing in it.
        if self.edit.selection().is_empty()
            && !self.language.is_empty()
            && pair.is_some_and(|p| pairs.contains(&p))
        {
            return self.change(within, "", Kind::Delete, cx);
        }
        self.delete(self.edit.before(at), cx);
    }

    /// A new line, as far in as this one; further after an open bracket.
    fn enter(&mut self, cx: &mut Context<Self>) {
        if self.accept(cx) {
            return;
        }
        if self.readonly {
            return cx.propagate();
        }
        let at = self.edit.selection();
        let text = self.edit.text();
        let before = &text[self.edit.line(at.start).start..at.start];
        let blank = before.len() - before.trim_start_matches([' ', '\t']).len();
        let indent = before[..blank].to_string();
        let (last, next) = (
            before.trim_end().chars().next_back(),
            text[at.end..].chars().next(),
        );
        let opens = last.filter(|c| matches!(c, '(' | '[' | '{'));
        let yaml = matches!(self.language.as_ref(), "yaml" | "yml") && last == Some(':');
        let mut new = format!("\n{indent}");
        if opens.is_some() || yaml {
            new.push_str(&" ".repeat(self.tab));
        }
        let caret = at.start + new.len();
        let closes = matches!(
            (opens, next),
            (Some('('), Some(')')) | (Some('['), Some(']')) | (Some('{'), Some('}'))
        );
        if closes {
            new.push_str(&format!("\n{indent}"));
        }
        self.change(at, &new, Kind::Other, cx);
        self.edit.go(caret, false);
    }

    fn tab_key(&mut self, cx: &mut Context<Self>) {
        if self.accept(cx) {
            return;
        }
        if self.readonly {
            return cx.propagate();
        }
        let selection = self.edit.selection();
        if selection.is_empty() {
            return self.change(selection, &" ".repeat(self.tab), Kind::Other, cx);
        }
        self.indent(true, cx);
    }

    /// The lines of the selection, one step in or out.
    fn indent(&mut self, more: bool, cx: &mut Context<Self>) {
        if self.readonly {
            return cx.propagate();
        }
        let selection = self.edit.selection();
        let reversed = self.edit.is_reversed();
        let first = rows::line_of(&self.lines, selection.start);
        let mut last = rows::line_of(&self.lines, selection.end);
        // (A selection to the start of a line leaves that alone.)
        if last > first && self.lines[last].start == selection.end {
            last -= 1;
        }
        let text = self.edit.text();
        let block = self.lines[first].start..self.lines[last].end;
        let (mut new, mut at) = (String::new(), block.start);
        let (mut start, mut end) = (selection.start, selection.end);
        for line in &self.lines[first..=last] {
            new.push_str(&text[at..line.start]);
            let content = &text[line.clone()];
            if more {
                let by = if content.is_empty() && first < last {
                    0
                } else {
                    self.tab
                };
                new.push_str(&" ".repeat(by));
                start += if line.start <= selection.start { by } else { 0 };
                end += if line.start <= selection.end { by } else { 0 };
                at = line.start;
            } else {
                let spaces = content.len() - content.trim_start_matches(' ').len();
                let by = match content.starts_with('\t') {
                    true => 1,
                    false => spaces.min(self.tab),
                };
                start -= by.min(selection.start.saturating_sub(line.start));
                end -= by.min(selection.end.saturating_sub(line.start));
                at = line.start + by;
            }
        }
        new.push_str(&text[at..block.end]);
        if new == text[block.clone()] {
            return;
        }
        self.change(block, &new, Kind::Other, cx);
        let (from, to) = if reversed { (end, start) } else { (start, end) };
        self.edit.go(from, false);
        self.edit.go(to, true);
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.suggest.is_some() {
            self.dismiss(cx);
        } else if self.find.is_some() {
            self.close_find(window, cx);
        } else {
            cx.propagate();
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.edit.selected();
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        true
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        if !self.readonly && self.copy(cx) {
            self.change(self.edit.selection(), "", Kind::Other, cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            let text = text.replace("\r\n", "\n");
            self.change(self.edit.selection(), &text, Kind::Other, cx);
        }
    }

    fn step_back(&mut self, redo: bool, cx: &mut Context<Self>) {
        // (What is only shown has no changes: the window may.)
        if self.readonly {
            return cx.propagate();
        }
        let can = match redo {
            true => self.edit.can_redo(),
            false => self.edit.can_undo(),
        };
        if !can {
            return;
        }
        let before = self.edit.text().clone();
        match redo {
            true => self.edit.redo(),
            false => self.edit.undo(),
        }
        self.dismiss(cx);
        self.changed(&before, cx);
    }

    // ---- the mouse ----

    fn unit(&self, at: usize, clicks: usize) -> Range<usize> {
        match clicks {
            0 | 1 => at..at,
            2 => self.edit.word(at),
            _ => self.edit.line(at),
        }
    }

    fn fold(&mut self, line: usize, cx: &mut Context<Self>) {
        let start = self.lines[line].start;
        if self.folded.contains(&start) {
            self.folded.retain(|at| *at != start);
        } else {
            self.folded.push(start);
            // (The caret does not go away with its line.)
            let region = self.regions.iter().find(|r| r.line == line);
            let at = rows::line_of(&self.lines, self.edit.head());
            if region.is_some_and(|r| r.line < at && at < r.end) {
                self.edit.go(self.lines[line].end, false);
            }
        }
        self.laid = false;
        cx.notify();
    }

    /// The line whose number or fold mark is at `at`.
    fn gutter_line(&self, at: Point<Pixels>) -> Option<&Row> {
        let m = self.metrics.as_ref()?;
        let p = self.inside(at);
        if at.x >= m.bounds.left() + m.gutter || p.y < px(0.) || !self.numbers {
            return None;
        }
        self.rows.get((p.y / m.line_height) as usize)
    }

    fn press(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        self.focus.focus(window, cx);
        self.lay_out(window);
        if let Some(line) = self.gutter_line(ev.position).map(|r| r.line) {
            if self.regions.iter().any(|r| r.line == line) {
                return self.fold(line, cx);
            }
            let end = (self.lines.get(line + 1)).map_or(self.lines[line].end, |next| next.start);
            self.edit.select(self.lines[line].start..end);
            return self.pressed(cx);
        }
        let at = self.under(ev.position, window);
        if ev.modifiers.shift {
            self.dragging = Some((self.edit.selection(), 1));
            return self.go(at, true, cx);
        }
        let unit = self.unit(at, ev.click_count);
        self.edit.select(unit.clone());
        self.dragging = Some((unit, ev.click_count));
        self.pressed(cx);
    }

    /// (What was pressed is in view: only the caret is to be seen.)
    fn pressed(&mut self, cx: &mut Context<Self>) {
        self.dismiss(cx);
        self.touched(cx);
    }

    /// For its menu: on what is selected, or where the press was.
    fn press_right(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        self.focus.focus(window, cx);
        let (at, selection) = (self.under(ev.position, window), self.edit.selection());
        if at < selection.start || at > selection.end {
            self.edit.go(at, false);
        }
        self.pressed(cx);
    }

    fn drag_to(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((first, clicks)) = self.dragging.clone() else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            return;
        }
        // Whole words after a double click, whole lines after a third.
        let under = self.under(ev.position, window);
        let over = self.unit(under, clicks);
        let (from, to) = match over.start < first.start {
            true => (first.end, over.start),
            false => (first.start, over.end.max(first.end)),
        };
        let selection = self.edit.selection();
        let now = match self.edit.is_reversed() {
            true => (selection.end, selection.start),
            false => (selection.start, selection.end),
        };
        if (from, to) != now {
            self.edit.go(from, false);
            self.edit.go(to, true);
            self.touched(cx);
        }
    }

    /// The pointer moved over it, with no button down.
    fn hover(&mut self, at: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let over = at.filter(|_| !self.marks.is_empty()).and_then(|at| {
            let p = self.inside(at);
            let here = self.under(at, window);
            let on = self.place(here, window);
            let m = self.metrics.as_ref()?;
            // (Not beside or under the text.)
            if (on.x - p.x).abs() > m.em * 2. || p.y < on.y || p.y > on.y + m.line_height {
                return None;
            }
            let is = |mark: &Mark| mark.range.start <= here && here <= mark.range.end;
            self.marks.iter().position(is)
        });
        if over != self.hovered {
            self.hovered = over;
            cx.notify();
        }
    }
}

/// What of `before` is another text now, and how long that is.
fn changed(before: &str, now: &str) -> (Range<usize>, usize) {
    let (a, b) = (before.as_bytes(), now.as_bytes());
    let start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let same = a[start..].iter().rev().zip(b[start..].iter().rev());
    let end = same.take_while(|(a, b)| a == b).count();
    (start..a.len() - end, b.len() - end - start)
}

/// A place as a language server counts it: a line, and UTF-16 units in it.
fn offset(text: &str, lines: &[Range<usize>], at: lsp_types::Position) -> usize {
    match lines.get(at.line as usize) {
        Some(line) => line.start + utf16_offset(&text[line.clone()], at.character as usize),
        None => text.len(),
    }
}

/// The other way round.
pub fn position(text: &str, at: usize) -> lsp_types::Position {
    let before = &text[..at];
    let start = before.rfind('\n').map_or(0, |ix| ix + 1);
    lsp_types::Position {
        line: before.matches('\n').count() as u32,
        character: before[start..].encode_utf16().count() as u32,
    }
}

/// How the system types into it: letters, input methods, dictation.
impl EntityInputHandler for EditorState {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.edit.of_utf16(&range);
        *adjusted = Some(self.edit.to_utf16(&range));
        Some(self.edit.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.edit.to_utf16(&self.edit.selection()),
            reversed: self.edit.is_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.edit.marked().map(|m| self.edit.to_utf16(&m))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.edit.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.edit.of_utf16(&r));
        let range = range.or(self.edit.marked());
        let range = range.unwrap_or_else(|| self.edit.selection());
        // (An empty one may end a composition: that is no change.)
        if range.is_empty() && text.is_empty() {
            self.edit.unmark();
        }
        self.typed(range, &text.replace("\r\n", "\n"), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        select: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.readonly {
            return;
        }
        let range = range.map(|r| self.edit.of_utf16(&r));
        let range = range.or(self.edit.marked());
        let range = range.unwrap_or_else(|| self.edit.selection());
        // (Within the new text, as the system counts.)
        let select = select.map(|s| utf16_offset(text, s.start)..utf16_offset(text, s.end));
        let before = self.edit.text().clone();
        let now = cx.background_executor().now();
        self.edit.compose(range, text, select, now);
        self.changed(&before, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.lay_out(window);
        let range = self.edit.of_utf16(&range);
        let from = self.on_screen(range.start, window)?;
        let to = self.on_screen(range.end, window)?;
        let m = self.metrics.as_ref()?;
        let end = point(to.x.max(from.x), from.y + m.line_height);
        Some(Bounds::from_corners(from, end))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.under(at, window);
        Some(self.edit.to_utf16(&(at..at)).start)
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit.select(self.edit.of_utf16(&range));
        self.touched(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.edit.text().encode_utf16().count())
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.readonly
    }
}

impl EditorState {
    /// Where the top of `at` is in the window.
    fn on_screen(&self, at: usize, window: &mut Window) -> Option<Point<Pixels>> {
        let m = self.metrics.as_ref()?;
        let p = self.place(at, window);
        Some(m.bounds.origin + point(m.gutter, PAD) + p - self.scroll.scrolled())
    }
}

/// The editor. It fills what it is in.
#[derive(IntoElement)]
pub struct Editor {
    state: Entity<EditorState>,
}

impl Editor {
    pub fn new(state: &Entity<EditorState>) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

impl RenderOnce for Editor {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state;
        let menu = state.update(cx, |s, cx| s.render_suggest(window, cx));
        let wrong = state.update(cx, |s, cx| s.render_mark(window, cx));
        let find = state.update(cx, |s, cx| s.render_find(cx));
        let s = state.read(cx);
        let (focus, scroll, empty) = (s.focus.clone(), s.scroll.clone(), s.text().is_empty());
        let (readonly, wrap) = (s.readonly, s.wrap);
        let field = div()
            .id(("editor", state.entity_id()))
            .role(Role::MultilineTextInput)
            .aria_label(s.placeholder.clone())
            .aria_placeholder(s.placeholder.clone())
            .aria_value(s.value())
            .size_full();
        let text = state.clone();
        let field = keys(field, &state)
            .key_context(CONTEXT)
            .track_focus(&focus)
            .child(Area(state.clone()))
            .context_menu(move |menu, _, cx| {
                let some = !text.read(cx).selected_text().is_empty();
                let item = |name: &'static str, on: bool, action: Box<dyn gpui::Action>| {
                    let does = action.boxed_clone();
                    PopupMenuItem::new(name)
                        .action(action)
                        .on_click(move |_, window, cx| {
                            window.dispatch_action(does.boxed_clone(), cx);
                        })
                        .disabled(!on)
                };
                let pasted = cx.read_from_clipboard().and_then(|c| c.text());
                let paste = pasted.is_some() && !readonly;
                menu.item(item("Cut", some && !readonly, Box::new(Cut)))
                    .item(item("Copy", some, Box::new(Copy)))
                    .item(item("Paste", paste, Box::new(Paste)))
                    .separator()
                    .item(item("Find", true, Box::new(FindOpen)))
                    .item(item("Select All", !empty, Box::new(SelectAll)))
            });
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .children(find)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(field)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right(px(2.))
                            .bottom_0()
                            .w(px(6.))
                            .child(ScrollBar::new(("down", state.entity_id()), &scroll)),
                    )
                    .when(!wrap, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right(px(8.))
                                .bottom(px(2.))
                                .h(px(6.))
                                .child(
                                    ScrollBar::new(("across", state.entity_id()), &scroll)
                                        .horizontal(),
                                ),
                        )
                    }),
            )
            .children(menu)
            .children(wrong)
    }
}

impl EditorState {
    /// What is wrong with what the pointer is on.
    fn render_mark(&mut self, window: &mut Window, cx: &App) -> Option<impl IntoElement + use<>> {
        let mark = self.marks.get(self.hovered?)?.clone();
        self.lay_out(window);
        let at = self.on_screen(mark.range.start, window)?;
        let down = self.metrics.as_ref()?.line_height + px(2.);
        let c = look(cx);
        let words = div()
            .occlude()
            .max_w(px(480.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(severity_color(mark.severity, cx).opacity(0.6))
            .bg(c.raised)
            .text_color(c.raised_text)
            .font_family(crate::settings::ui_font())
            .text_sm()
            .shadow_md()
            .child(mark.message);
        let shown = anchored().position(at + point(px(0.), down));
        Some(deferred(shown.snap_to_window_with_margin(px(8.)).child(words)).with_priority(ABOVE))
    }
}

fn severity_color(severity: DiagnosticSeverity, cx: &App) -> gpui::Hsla {
    let t = cx.theme();
    match severity {
        DiagnosticSeverity::ERROR => t.red,
        DiagnosticSeverity::WARNING => t.yellow,
        _ => t.blue,
    }
}

/// Over the side panels and the dialogs, as an editor may be in one.
const ABOVE: usize = 4;

type Field = gpui::Stateful<gpui::Div>;

/// What its keys, its mouse and assistive tools do.
fn keys(field: Field, state: &Entity<EditorState>) -> Field {
    fn on<A: gpui::Action>(
        field: Field,
        state: &Entity<EditorState>,
        f: impl Fn(&mut EditorState, &mut Window, &mut Context<EditorState>) + 'static,
    ) -> Field {
        let state = state.clone();
        field.on_action(move |_: &A, window, cx| state.update(cx, |s, cx| f(s, window, cx)))
    }
    macro_rules! on {
        ($($action:ty => $f:expr,)*) => {{
            let field = field;
            $(let field = on::<$action>(field, state, $f);)*
            field
        }};
    }
    let field = on! {
        input::Enter => |s, _, cx| s.enter(cx),
        input::ShiftEnter => |s, _, cx| s.enter(cx),
        input::Escape => EditorState::escape,
        input::MoveUp => |s, w, cx| s.vertical(-1, false, w, cx),
        input::MoveDown => |s, w, cx| s.vertical(1, false, w, cx),
        input::SelectUp => |s, w, cx| s.vertical(-1, true, w, cx),
        input::SelectDown => |s, w, cx| s.vertical(1, true, w, cx),
        PageUp => |s, w, cx| s.vertical(-s.page(), false, w, cx),
        PageDown => |s, w, cx| s.vertical(s.page(), false, w, cx),
        SelectPageUp => |s, w, cx| s.vertical(-s.page(), true, w, cx),
        SelectPageDown => |s, w, cx| s.vertical(s.page(), true, w, cx),
        input::MoveLeft => |s, _, cx| s.sideways(false, false, cx),
        input::MoveRight => |s, _, cx| s.sideways(true, false, cx),
        input::SelectLeft => |s, _, cx| s.sideways(false, true, cx),
        input::SelectRight => |s, _, cx| s.sideways(true, true, cx),
        input::MoveWordLeft => |s, _, cx| s.go(s.edit.word_before(s.edit.head()), false, cx),
        input::MoveWordRight => |s, _, cx| s.go(s.edit.word_after(s.edit.head()), false, cx),
        input::SelectWordLeft => |s, _, cx| s.go(s.edit.word_before(s.edit.head()), true, cx),
        input::SelectWordRight => |s, _, cx| s.go(s.edit.word_after(s.edit.head()), true, cx),
        input::MoveLineStart => |s, w, cx| { let to = s.row_edge(false, w); s.go(to, false, cx) },
        input::MoveLineEnd => |s, w, cx| { let to = s.row_edge(true, w); s.go(to, false, cx) },
        input::SelectLineStart => |s, w, cx| { let to = s.row_edge(false, w); s.go(to, true, cx) },
        input::SelectLineEnd => |s, w, cx| { let to = s.row_edge(true, w); s.go(to, true, cx) },
        input::MoveStart => |s, _, cx| s.go(0, false, cx),
        input::MoveEnd => |s, _, cx| s.go(usize::MAX, false, cx),
        input::SelectStart => |s, _, cx| s.go(0, true, cx),
        input::SelectEnd => |s, _, cx| s.go(usize::MAX, true, cx),
        input::DeleteBack => |s, _, cx| s.delete_back(cx),
        input::DeleteForward => |s, _, cx| s.delete(s.edit.after(s.edit.head()), cx),
        input::DeleteWordBack => |s, _, cx| s.delete(s.edit.word_before(s.edit.head()), cx),
        input::DeleteWordForward => |s, _, cx| s.delete(s.edit.word_after(s.edit.head()), cx),
        input::DeleteLineBack => |s, w, cx| { let to = s.row_edge(false, w); s.delete(to, cx) },
        input::DeleteLineForward => |s, w, cx| { let to = s.row_edge(true, w); s.delete(to, cx) },
        Tab => |s, _, cx| s.tab_key(cx),
        ShiftTab => |s, _, cx| s.indent(false, cx),
        Indent => |s, _, cx| s.indent(true, cx),
        Outdent => |s, _, cx| s.indent(false, cx),
        SelectAll => |s, _, cx| s.all(cx),
        Copy => |s, _, cx| { s.copy(cx); },
        Cut => |s, _, cx| s.cut(cx),
        Paste => |s, _, cx| s.paste(cx),
        Undo => |s, _, cx| s.step_back(false, cx),
        Redo => |s, _, cx| s.step_back(true, cx),
        FindOpen => EditorState::open_find,
        FindNext => |s, _, cx| s.find_step(1, cx),
        FindPrevious => |s, _, cx| s.find_step(-1, cx),
    };
    let (press, right) = (state.clone(), state.clone());
    let (set, insert) = (state.clone(), state.clone());
    field
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            press.update(cx, |s, cx| s.press(ev, window, cx));
        })
        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
            right.update(cx, |s, cx| s.press_right(ev, window, cx));
        })
        .on_a11y_action(AccessibleAction::SetValue, move |data, _, cx| {
            if let Some(ActionData::Value(text)) = data {
                set.update(cx, |s, cx| {
                    s.change(0..s.edit.text().len(), text, Kind::Other, cx);
                });
            }
        })
        .on_a11y_action(AccessibleAction::ReplaceSelectedText, move |data, _, cx| {
            if let Some(ActionData::Value(text)) = data {
                insert.update(cx, |s, cx| {
                    s.change(s.edit.selection(), text, Kind::Other, cx);
                });
            }
        })
}

#[cfg(test)]
mod tests;
