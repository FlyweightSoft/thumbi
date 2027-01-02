//! A box to type in: one line, or with [`InputState::auto_grow`] several.
//!
//! Return and Escape also go on to the window the box is in (its default
//! button, its Cancel), and so do Up and Down when there is one line.

mod area;
pub(super) mod edit;

use std::ops::Range;
use std::time::Duration;

use gpui::accesskit::ActionData;
use gpui::prelude::*;
use gpui::{
    AccessibleAction, AnyElement, App, Bounds, BoxShadow, ClipboardItem, Context, CursorStyle,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Role, SharedString, StyleRefinement,
    Subscription, Task, UTF16Selection, Window, actions, div, point, px, rems, svg,
};

use self::area::{Area, Drawn};
use self::edit::{Edit, Kind, utf16_offset};
use super::look::{self, look};
use super::menu::{ContextMenuExt as _, PopupMenuItem};

// (The Edit menu sends these to whatever has the focus.)
pub use super::look::{Copy, Cut, Paste, Redo, SelectAll, Undo};

actions!(
    thumbi_input,
    [
        Enter,
        ShiftEnter,
        CommandEnter,
        Escape,
        MoveUp,
        MoveDown,
        MoveLeft,
        MoveRight,
        MoveWordLeft,
        MoveWordRight,
        MoveLineStart,
        MoveLineEnd,
        MoveStart,
        MoveEnd,
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectStart,
        SelectEnd,
        DeleteBack,
        DeleteForward,
        DeleteWordBack,
        DeleteWordForward,
        DeleteLineBack,
        DeleteLineForward,
    ]
);

/// (What holds a box binds its own keys on "Itself > Input". Call this before
/// those are bound: the later ones win.)
const CONTEXT: &str = "Input ThumbiInput";
pub(super) const BLINK: Duration = Duration::from_millis(530);

pub fn bind_keys(cx: &mut App) {
    fn bind(cx: &mut App, key: &str, action: impl gpui::Action) {
        cx.bind_keys([KeyBinding::new(key, action, Some("ThumbiInput"))]);
    }
    bind(cx, "enter", Enter);
    bind(cx, "shift-enter", ShiftEnter);
    bind(cx, "secondary-enter", CommandEnter);
    bind(cx, "escape", Escape);
    bind(cx, "up", MoveUp);
    bind(cx, "down", MoveDown);
    bind(cx, "left", MoveLeft);
    bind(cx, "right", MoveRight);
    bind(cx, "home", MoveLineStart);
    bind(cx, "end", MoveLineEnd);
    bind(cx, "shift-up", SelectUp);
    bind(cx, "shift-down", SelectDown);
    bind(cx, "shift-left", SelectLeft);
    bind(cx, "shift-right", SelectRight);
    bind(cx, "shift-home", SelectLineStart);
    bind(cx, "shift-end", SelectLineEnd);
    bind(cx, "backspace", DeleteBack);
    bind(cx, "shift-backspace", DeleteBack);
    bind(cx, "delete", DeleteForward);
    bind(cx, "secondary-a", SelectAll);
    bind(cx, "secondary-c", Copy);
    bind(cx, "secondary-x", Cut);
    bind(cx, "secondary-v", Paste);
    bind(cx, "secondary-z", Undo);
    bind(cx, "secondary-shift-z", Redo);
    if cfg!(target_os = "macos") {
        bind(cx, "alt-left", MoveWordLeft);
        bind(cx, "alt-right", MoveWordRight);
        bind(cx, "alt-shift-left", SelectWordLeft);
        bind(cx, "alt-shift-right", SelectWordRight);
        bind(cx, "cmd-left", MoveLineStart);
        bind(cx, "cmd-right", MoveLineEnd);
        bind(cx, "cmd-shift-left", SelectLineStart);
        bind(cx, "cmd-shift-right", SelectLineEnd);
        bind(cx, "cmd-up", MoveStart);
        bind(cx, "cmd-down", MoveEnd);
        bind(cx, "cmd-shift-up", SelectStart);
        bind(cx, "cmd-shift-down", SelectEnd);
        bind(cx, "alt-backspace", DeleteWordBack);
        bind(cx, "alt-delete", DeleteWordForward);
        bind(cx, "cmd-backspace", DeleteLineBack);
        bind(cx, "cmd-delete", DeleteLineForward);
        // The Emacs keys every Mac text box has.
        bind(cx, "ctrl-a", MoveLineStart);
        bind(cx, "ctrl-e", MoveLineEnd);
        bind(cx, "ctrl-b", MoveLeft);
        bind(cx, "ctrl-f", MoveRight);
        bind(cx, "ctrl-p", MoveUp);
        bind(cx, "ctrl-n", MoveDown);
        bind(cx, "ctrl-h", DeleteBack);
        bind(cx, "ctrl-d", DeleteForward);
        bind(cx, "ctrl-k", DeleteLineForward);
    } else {
        bind(cx, "ctrl-left", MoveWordLeft);
        bind(cx, "ctrl-right", MoveWordRight);
        bind(cx, "ctrl-shift-left", SelectWordLeft);
        bind(cx, "ctrl-shift-right", SelectWordRight);
        bind(cx, "ctrl-home", MoveStart);
        bind(cx, "ctrl-end", MoveEnd);
        bind(cx, "ctrl-shift-home", SelectStart);
        bind(cx, "ctrl-shift-end", SelectEnd);
        bind(cx, "ctrl-backspace", DeleteWordBack);
        bind(cx, "ctrl-delete", DeleteWordForward);
        bind(cx, "ctrl-y", Redo);
        bind(cx, "ctrl-insert", Copy);
        bind(cx, "shift-insert", Paste);
        bind(cx, "shift-delete", Cut);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputEvent {
    /// By the person, not by [`InputState::set_value`].
    Change,
    PressEnter {
        shift: bool,
    },
    Focus,
    /// Also when another window comes to the front.
    Blur,
}

pub struct InputState {
    edit: Edit,
    focus: FocusHandle,
    placeholder: SharedString,
    /// Shown as dots, and never copied.
    masked: bool,
    /// The least and the most rows it is tall, when it has several lines.
    rows: Option<(usize, usize)>,
    /// In several lines: Return is for who listens, ⇧Return a new line.
    submits: bool,
    disabled: bool,

    drawn: Drawn,
    scroll: Point<Pixels>,
    /// Scroll to the caret when next drawn.
    show_caret: bool,
    /// Up and Down keep to this, over shorter lines too.
    column: Option<Pixels>,
    /// What the press that is being dragged selected.
    dragging: Option<(Range<usize>, usize)>,
    caret_on: bool,
    _blink: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<InputEvent> for InputState {}

impl Focusable for InputState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl InputState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        // (In and out, so its own right-click menu does not count as leaving.)
        let subs = vec![
            cx.on_focus_in(&focus, window, |this, _, cx| {
                this.blink(cx);
                cx.emit(InputEvent::Focus);
            }),
            cx.on_focus_out(&focus, window, |this, _, _, cx| {
                this._blink = None;
                this.dragging = None;
                this.edit.unmark();
                cx.emit(InputEvent::Blur);
                cx.notify();
            }),
        ];
        Self {
            edit: Edit::default(),
            focus,
            placeholder: SharedString::default(),
            masked: false,
            rows: None,
            submits: false,
            disabled: false,
            drawn: Drawn::default(),
            scroll: Point::default(),
            show_caret: false,
            column: None,
            dragging: None,
            caret_on: true,
            _blink: None,
            _subs: subs,
        }
    }

    pub fn placeholder(mut self, hint: impl Into<SharedString>) -> Self {
        self.placeholder = hint.into();
        self
    }

    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    /// Several lines: as tall as its text, from `least` to `most` rows.
    pub fn auto_grow(mut self, least: usize, most: usize) -> Self {
        self.rows = Some((least, most.max(least)));
        self
    }

    pub fn submit_on_enter(mut self, submits: bool) -> Self {
        self.submits = submits;
        self
    }

    pub fn default_value(mut self, value: impl Into<SharedString>) -> Self {
        self.edit.reset(value.into());
        self
    }

    pub fn value(&self) -> SharedString {
        self.edit.text().clone()
    }

    /// Show another text, without telling anyone.
    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit.reset(value.into());
        self.scroll = Point::default();
        self.touched(cx);
    }

    pub fn set_placeholder(
        &mut self,
        hint: impl Into<SharedString>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = hint.into();
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    pub fn set_selected_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.edit.select(range);
        self.touched(cx);
    }

    pub fn select_all(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.edit.select(0..self.edit.text().len());
        self.touched(cx);
    }

    /// The text as it is shown. What is not a dot keeps its byte offset.
    fn shown(&self) -> SharedString {
        let text = self.edit.text();
        if self.masked {
            return "•".repeat(text.chars().count()).into();
        }
        // (A value of several lines in a box of one keeps them.)
        if self.rows.is_none() && text.contains(['\n', '\r']) {
            return text.replace(['\n', '\r'], " ").into();
        }
        text.clone()
    }

    fn to_shown(&self, at: usize) -> usize {
        match self.masked {
            true => self.edit.text()[..at].chars().count() * "•".len(),
            false => at,
        }
    }

    fn of_shown(&self, at: usize) -> usize {
        if !self.masked {
            return at;
        }
        let text = self.edit.text();
        let nth = text.char_indices().nth(at / "•".len());
        nth.map_or(text.len(), |(ix, _)| ix)
    }

    /// The caret moved or the text changed: show both.
    fn touched(&mut self, cx: &mut Context<Self>) {
        self.show_caret = true;
        self.column = None;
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
        if self.disabled || (range.is_empty() && text.is_empty()) {
            return;
        }
        let now = cx.background_executor().now();
        self.edit.replace(range, text, kind, now);
        self.touched(cx);
        cx.emit(InputEvent::Change);
    }

    /// Typed or pasted: a box of one line has no use for line ends.
    fn fits(&self, text: &str) -> String {
        match self.rows {
            Some(_) => text.replace("\r\n", "\n"),
            None => text.replace(['\n', '\r'], ""),
        }
    }

    fn go(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        self.edit.go(to, select);
        self.touched(cx);
    }

    /// Without a word's shape to give away.
    fn word_before(&self, at: usize) -> usize {
        match self.masked {
            true => 0,
            false => self.edit.word_before(at),
        }
    }

    fn word_after(&self, at: usize) -> usize {
        match self.masked {
            true => self.edit.text().len(),
            false => self.edit.word_after(at),
        }
    }

    /// The start or the end of the row the caret is on, as it is wrapped.
    fn row_edge(&self, end: bool) -> usize {
        let caret = self.drawn.place(self.to_shown(self.edit.head()));
        let x = if end { px(1e6) } else { px(0.) };
        let y = caret.y + self.drawn.line_height / 2.;
        if self.rows.is_none() {
            return if end { self.edit.text().len() } else { 0 };
        }
        self.of_shown(self.drawn.nearest(point(x, y)))
    }

    fn left(&mut self, select: bool, cx: &mut Context<Self>) {
        let selection = self.edit.selection();
        let to = match select || selection.is_empty() {
            true => self.edit.before(self.edit.head()),
            false => selection.start,
        };
        self.go(to, select, cx);
    }

    fn right(&mut self, select: bool, cx: &mut Context<Self>) {
        let selection = self.edit.selection();
        let to = match select || selection.is_empty() {
            true => self.edit.after(self.edit.head()),
            false => selection.end,
        };
        self.go(to, select, cx);
    }

    fn vertical(&mut self, down: bool, select: bool, cx: &mut Context<Self>) {
        if self.rows.is_none() {
            if select {
                let to = if down { self.edit.text().len() } else { 0 };
                return self.go(to, true, cx);
            }
            return cx.propagate();
        }
        let caret = self.drawn.place(self.edit.head());
        let x = self.column.unwrap_or(caret.x);
        let row = self.drawn.line_height;
        let y = caret.y + row / 2. + if down { row } else { -row };
        let to = if y < px(0.) {
            0
        } else if y > self.drawn.height() {
            self.edit.text().len()
        } else {
            self.drawn.nearest(point(x, y))
        };
        self.go(to, select, cx);
        self.column = Some(x);
    }

    fn delete(&mut self, to: impl Fn(&Self, usize) -> usize, cx: &mut Context<Self>) {
        let selection = self.edit.selection();
        let range = match selection.is_empty() {
            false => selection,
            true => {
                let (at, to) = (self.edit.head(), to(self, self.edit.head()));
                at.min(to)..at.max(to)
            }
        };
        self.change(range, "", Kind::Delete, cx);
    }

    fn enter(&mut self, shift: bool, command: bool, cx: &mut Context<Self>) {
        let breaks = self.rows.is_some() && (!self.submits || (shift && !command));
        if breaks {
            self.change(self.edit.selection(), "\n", Kind::Other, cx);
        } else if !shift && !command {
            cx.propagate();
        }
        cx.emit(InputEvent::PressEnter { shift });
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.edit.selected();
        if text.is_empty() || self.masked {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        true
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        if !self.disabled && self.copy(cx) {
            self.change(self.edit.selection(), "", Kind::Other, cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            let text = self.fits(&text);
            self.change(self.edit.selection(), &text, Kind::Other, cx);
        }
    }

    fn step_back(&mut self, redo: bool, cx: &mut Context<Self>) {
        let can = match redo {
            true => self.edit.can_redo(),
            false => self.edit.can_undo(),
        };
        if !can || self.disabled {
            return;
        }
        match redo {
            true => self.edit.redo(),
            false => self.edit.undo(),
        }
        self.touched(cx);
        cx.emit(InputEvent::Change);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.change(0..self.edit.text().len(), "", Kind::Other, cx);
    }

    fn under(&self, at: Point<Pixels>) -> usize {
        let p = at - self.drawn.bounds.origin + self.scroll;
        // (Beside a single line is as good as on it.)
        let y = match self.rows {
            Some(_) => p.y,
            None => self.drawn.line_height / 2.,
        };
        // (Before the hint is where typing begins.)
        if self.edit.text().is_empty() {
            return 0;
        }
        self.of_shown(self.drawn.nearest(point(p.x, y)))
    }

    /// What a press of `clicks` in a row takes at `at`.
    fn unit(&self, at: usize, clicks: usize) -> Range<usize> {
        let all = 0..self.edit.text().len();
        match clicks {
            0 | 1 => at..at,
            _ if self.masked || self.rows.is_none() && clicks > 2 => all,
            2 => self.edit.word(at),
            _ => self.edit.line(at),
        }
    }

    fn press(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // (What it is in may want the focus too, as a grid does.)
        window.prevent_default();
        self.focus.focus(window, cx);
        let at = self.under(ev.position);
        if ev.modifiers.shift {
            let selection = self.edit.selection();
            self.dragging = Some((selection, 1));
            return self.go(at, true, cx);
        }
        let unit = self.unit(at, ev.click_count);
        self.edit.select(unit.clone());
        self.dragging = Some((unit, ev.click_count));
        self.touched(cx);
    }

    /// For its menu: on what is selected, or where the press was.
    fn press_right(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        self.focus.focus(window, cx);
        let (at, selection) = (self.under(ev.position), self.edit.selection());
        if at < selection.start || at > selection.end {
            self.edit.go(at, false);
        }
        self.touched(cx);
    }

    fn drag_to(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((first, clicks)) = self.dragging.clone() else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            return;
        }
        // Whole words after a double click, whole lines after a third.
        let over = self.unit(self.under(ev.position), clicks);
        let (from, to) = match over.start < first.start {
            true => (first.end, over.start),
            false => (first.start, over.end.max(first.end)),
        };
        if (from, to) != self.reach() {
            self.edit.go(from, false);
            self.edit.go(to, true);
            self.touched(cx);
        }
    }

    /// Where the selection was begun, and where it is now.
    fn reach(&self) -> (usize, usize) {
        let s = self.edit.selection();
        match self.edit.is_reversed() {
            true => (s.end, s.start),
            false => (s.start, s.end),
        }
    }
}

/// How the system types into it: letters, input methods, dictation.
impl EntityInputHandler for InputState {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.masked {
            return None;
        }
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
        let text = self.fits(text);
        // (An empty one may end a composition: that is no change.)
        if range.is_empty() && text.is_empty() {
            self.edit.unmark();
        }
        self.change(range, &text, Kind::Type, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        select: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range.map(|r| self.edit.of_utf16(&r));
        let range = range.or(self.edit.marked());
        let range = range.unwrap_or_else(|| self.edit.selection());
        let text = self.fits(text);
        // (Within the new text, as the system counts.)
        let select = select.map(|s| utf16_offset(&text, s.start)..utf16_offset(&text, s.end));
        let now = cx.background_executor().now();
        self.edit.compose(range, &text, select, now);
        self.touched(cx);
        cx.emit(InputEvent::Change);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.edit.of_utf16(&range);
        let from = self.drawn.place(self.to_shown(range.start));
        let to = self.drawn.place(self.to_shown(range.end));
        let origin = bounds.origin - self.scroll;
        let end = point(to.x.max(from.x), from.y + self.drawn.line_height);
        Some(Bounds::from_corners(origin + from, origin + end))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.under(at);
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
        !self.disabled
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Medium,
    Small,
    XSmall,
}

/// The box. As wide as what it is in, unless its caller says.
#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    style: StyleRefinement,
    size: Size,
    bare: bool,
    disabled: bool,
    cleanable: bool,
    mask_toggle: bool,
    prefix: Option<AnyElement>,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            size: Size::Medium,
            bare: false,
            disabled: false,
            cleanable: false,
            mask_toggle: false,
            prefix: None,
        }
    }

    pub fn small(mut self) -> Self {
        self.size = Size::Small;
        self
    }

    pub fn xsmall(mut self) -> Self {
        self.size = Size::XSmall;
        self
    }

    /// Only the text, in something that has an edge of its own.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// With a button that empties it.
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.cleanable = cleanable;
        self
    }

    /// With a button that shows the secret in it.
    pub fn mask_toggle(mut self) -> Self {
        self.mask_toggle = true;
        self
    }

    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }
}

impl Styled for Input {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// A button in a box's right end. It leaves the focus where it is.
fn inner_button(
    id: &'static str,
    label: &'static str,
    icon: SharedString,
    state: &Entity<InputState>,
    cx: &App,
    f: fn(&mut InputState, &mut Context<InputState>),
) -> AnyElement {
    let (c, state) = (look(cx), state.clone());
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .cursor(CursorStyle::Arrow)
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            state.update(cx, f);
        })
        .child(svg().path(icon).size(px(14.)).text_color(c.muted))
        .into_any_element()
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = look(cx);
        let state = self.state;
        if state.read(cx).disabled != self.disabled {
            state.update(cx, |s, _| s.disabled = self.disabled);
        }
        let s = state.read(cx);
        let (focus, masked, several) = (s.focus.clone(), s.masked, s.rows.is_some());
        let empty = s.edit.text().is_empty();
        let focused = focus.contains_focused(window, cx) && window.is_window_active();
        let clear = (self.cleanable && !empty && !self.disabled).then(|| {
            let f = InputState::clear;
            inner_button("clear", "Clear", look::clear_icon(), &state, cx, f)
        });
        let reveal = self.mask_toggle.then(|| {
            let label = if masked { "Show" } else { "Hide" };
            inner_button(
                "reveal",
                label,
                look::eye_icon(masked),
                &state,
                cx,
                |s, cx| {
                    s.masked = !s.masked;
                    s.touched(cx);
                },
            )
        });

        let (height, pad) = match self.size {
            Size::Medium => (2., 10.),
            Size::Small => (1.5, 8.),
            Size::XSmall => (1.25, 4.),
        };
        let mut field = div()
            .id(("input", state.entity_id()))
            .role(if masked {
                Role::PasswordInput
            } else if several {
                Role::MultilineTextInput
            } else {
                Role::TextInput
            })
            // (The only name it has: what is written beside it is not tied to it.)
            .aria_label(s.placeholder.clone())
            .aria_placeholder(s.placeholder.clone())
            .when(!masked, |d| d.aria_value(s.edit.text().clone()))
            .flex()
            .gap(px(6.))
            .w_full()
            .min_w_0()
            .text_sm()
            .line_height(rems(1.25))
            .map(|d| match several {
                true => d.when(!self.bare, |d| d.py(px(8.))),
                false => d.items_center().h(rems(height)),
            })
            .when(!self.bare, |d| {
                d.px(px(pad))
                    .bg(c.surface)
                    .border_1()
                    .border_color(if focused { c.ring } else { c.field_border })
                    .rounded(c.radius)
                    .when(focused, |d| {
                        d.shadow(vec![BoxShadow {
                            color: c.ring.opacity(0.5),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(2.),
                            inset: false,
                        }])
                    })
            })
            .children(self.prefix)
            .child(div().flex_1().min_w_0().child(Area {
                state: state.clone(),
                muted: c.muted,
            }))
            .children(clear)
            .children(reveal);
        field.style().refine(&self.style);
        if self.disabled {
            return field.opacity(0.5).into_any_element();
        }
        keys(field, &state)
            .key_context(CONTEXT)
            .track_focus(&focus)
            .cursor_text()
            .context_menu(move |menu, _, cx| {
                let s = state.read(cx);
                let some = !s.edit.selected().is_empty() && !s.masked;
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
                menu.item(item("Cut", some, Box::new(Cut)))
                    .item(item("Copy", some, Box::new(Copy)))
                    .item(item("Paste", pasted.is_some(), Box::new(Paste)))
                    .separator()
                    .item(item("Select All", !empty, Box::new(SelectAll)))
            })
            .into_any_element()
    }
}

type Field = gpui::Stateful<gpui::Div>;

/// What its keys, its mouse and assistive tools do.
fn keys(field: Field, state: &Entity<InputState>) -> Field {
    fn on<A: gpui::Action>(
        field: Field,
        state: &Entity<InputState>,
        f: impl Fn(&mut InputState, &mut Context<InputState>) + 'static,
    ) -> Field {
        let state = state.clone();
        field.on_action(move |_: &A, _, cx| state.update(cx, |s, cx| f(s, cx)))
    }
    macro_rules! on {
        ($($action:ident => $f:expr,)*) => {{
            let field = field;
            $(let field = on::<$action>(field, state, $f);)*
            field
        }};
    }
    let field = on! {
        Enter => |s, cx| s.enter(false, false, cx),
        ShiftEnter => |s, cx| s.enter(true, false, cx),
        CommandEnter => |s, cx| s.enter(false, true, cx),
        MoveUp => |s, cx| s.vertical(false, false, cx),
        MoveDown => |s, cx| s.vertical(true, false, cx),
        SelectUp => |s, cx| s.vertical(false, true, cx),
        SelectDown => |s, cx| s.vertical(true, true, cx),
        MoveLeft => |s, cx| s.left(false, cx),
        MoveRight => |s, cx| s.right(false, cx),
        SelectLeft => |s, cx| s.left(true, cx),
        SelectRight => |s, cx| s.right(true, cx),
        MoveWordLeft => |s, cx| s.go(s.word_before(s.edit.head()), false, cx),
        MoveWordRight => |s, cx| s.go(s.word_after(s.edit.head()), false, cx),
        SelectWordLeft => |s, cx| s.go(s.word_before(s.edit.head()), true, cx),
        SelectWordRight => |s, cx| s.go(s.word_after(s.edit.head()), true, cx),
        MoveLineStart => |s, cx| s.go(s.row_edge(false), false, cx),
        MoveLineEnd => |s, cx| s.go(s.row_edge(true), false, cx),
        SelectLineStart => |s, cx| s.go(s.row_edge(false), true, cx),
        SelectLineEnd => |s, cx| s.go(s.row_edge(true), true, cx),
        MoveStart => |s, cx| s.go(0, false, cx),
        MoveEnd => |s, cx| s.go(usize::MAX, false, cx),
        SelectStart => |s, cx| s.go(0, true, cx),
        SelectEnd => |s, cx| s.go(usize::MAX, true, cx),
        DeleteBack => |s, cx| s.delete(|s, at| s.edit.before(at), cx),
        DeleteForward => |s, cx| s.delete(|s, at| s.edit.after(at), cx),
        DeleteWordBack => |s, cx| s.delete(InputState::word_before, cx),
        DeleteWordForward => |s, cx| s.delete(InputState::word_after, cx),
        DeleteLineBack => |s, cx| s.delete(|s, _| s.row_edge(false), cx),
        DeleteLineForward => |s, cx| s.delete(|s, _| s.row_edge(true), cx),
        SelectAll => |s, cx| {
            s.edit.select(0..s.edit.text().len());
            s.touched(cx);
        },
        Copy => |s, cx| {
            s.copy(cx);
        },
        Cut => InputState::cut,
        Paste => InputState::paste,
        Undo => |s, cx| s.step_back(false, cx),
        Redo => |s, cx| s.step_back(true, cx),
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
                    let text = s.fits(text);
                    s.change(0..s.edit.text().len(), &text, Kind::Other, cx);
                });
            }
        })
        .on_a11y_action(AccessibleAction::ReplaceSelectedText, move |data, _, cx| {
            if let Some(ActionData::Value(text)) = data {
                insert.update(cx, |s, cx| {
                    let text = s.fits(text);
                    s.change(s.edit.selection(), &text, Kind::Other, cx);
                });
            }
        })
}

#[cfg(test)]
mod tests;
