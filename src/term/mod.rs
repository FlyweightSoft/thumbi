//! A terminal: `alacritty_terminal` keeps the screen, this view paints its
//! cell grid and turns keys, the mouse and the clipboard into what the shell
//! expects. The bytes come from and go to a [`Shell`].

pub mod colors;
pub mod keys;
pub mod local;

use std::sync::mpsc::{Receiver, Sender, channel};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{CursorShape, NamedColor, Processor};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;
use tokio::sync::mpsc::UnboundedSender;

use crate::ssh::shell::{In, Out, Shell};
use colors::Palette;

gpui_kit::actions!(
    terminal,
    [
        TermCopy,
        TermPaste,
        TermClear,
        TermTab,
        TermBackTab,
        TermEscape,
        TermFind
    ]
);

/// Keys the app binds elsewhere (Tab moves focus, Escape closes overlays)
/// belong to the shell while a terminal has the focus.
pub fn bind_keys(cx: &mut App) {
    const CONTEXT: Option<&str> = Some("Terminal");
    cx.bind_keys([
        KeyBinding::new("secondary-c", TermCopy, CONTEXT),
        KeyBinding::new("secondary-v", TermPaste, CONTEXT),
        KeyBinding::new("secondary-k", TermClear, CONTEXT),
        KeyBinding::new("tab", TermTab, CONTEXT),
        KeyBinding::new("shift-tab", TermBackTab, CONTEXT),
        KeyBinding::new("escape", TermEscape, CONTEXT),
        KeyBinding::new("secondary-f", TermFind, CONTEXT),
    ]);
}

/// Space between the window edge and the text.
const PAD: f32 = 6.;

/// Hands the emulator's requests (answers to the shell, title changes) to
/// the view.
struct Listener(Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

struct GridSize {
    cols: usize,
    rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

pub enum TerminalEvent {
    /// The shell set another window title.
    Title,
    /// This was typed, and goes to the terminals beside this one too.
    Typed(Vec<u8>),
}

pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    events: Receiver<Event>,
    /// `None` once the shell has ended.
    tx: Option<UnboundedSender<In>>,
    focus: FocusHandle,
    cols: usize,
    rows: usize,
    /// Where the grid was last painted, and one cell's size.
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    palette: Palette,
    title: Option<String>,
    /// What is typed here is typed in the panes beside it as well.
    pub shared: bool,
    /// Wheel movement not yet worth a whole line.
    wheel: f32,
    selecting: bool,
    /// The cell the mouse last reported to the program.
    reported: Option<(usize, usize)>,
    /// The find bar's field (made the first time ⌘F is pressed).
    search: Option<Entity<InputState>>,
    searching: bool,
    /// The match shown, so the next search goes on from it.
    found: Option<(Cell, Cell)>,
    search_note: Option<&'static str>,
    /// Text an input method is still composing (not yet the shell's),
    /// drawn at the cursor until it is committed or cancelled.
    marked: Option<String>,
    /// The cursor cell as last painted, where the input method's window
    /// goes.
    cursor_cell: Option<Bounds<Pixels>>,
    _subscriptions: Vec<Subscription>,
}

/// The text as a regular expression that matches just that text.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl EventEmitter<TerminalEvent> for Terminal {}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// One frame of the grid, ready to paint.
struct Frame {
    background: Hsla,
    /// Cell backgrounds and the selection.
    fills: Vec<(Bounds<Pixels>, Hsla)>,
    /// Runs of text and where each starts.
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    /// Bars drawn over the text (beam / underline / hollow cursor).
    marks: Vec<(Bounds<Pixels>, Hsla)>,
    /// Text drawn over everything (what an input method is composing).
    overlay: Vec<(Point<Pixels>, ShapedLine)>,
    line_height: Pixels,
}

/// How a cell's glyph is drawn.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    color: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// Text shaped as one line, starting at a column.
struct Chunk {
    col: usize,
    text: String,
    looks: Vec<(Look, usize)>,
    /// The last character may not be one cell wide in its font: what
    /// follows starts a chunk of its own, at its own column.
    closed: bool,
}

impl Chunk {
    fn push(&mut self, s: &str, look: Look) {
        self.text.push_str(s);
        match self.looks.last_mut() {
            Some((last, len)) if *last == look => *len += s.len(),
            _ => self.looks.push((look, s.len())),
        }
    }
}

impl Terminal {
    pub fn new(shell: Shell, cx: &mut Context<Self>) -> Self {
        let (cols, rows) = (80, 24);
        let (events_tx, events) = channel();
        let term = Term::new(
            Config::default(),
            &GridSize { cols, rows },
            Listener(events_tx),
        );
        let Shell { tx, mut rx } = shell;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            while let Some(first) = rx.recv().await {
                // Everything that has arrived, in one redraw.
                let mut batch = vec![first];
                while batch.len() < 512
                    && let Ok(more) = rx.try_recv()
                {
                    batch.push(more);
                }
                let alive = weak.update(cx, |this: &mut Terminal, cx| {
                    for out in batch {
                        match out {
                            Out::Data(bytes) => this.feed(&bytes, cx),
                            Out::Closed(why) => this.shell_ended(&why, cx),
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let theme = cx.theme();
        Self {
            term,
            parser: Processor::new(),
            events,
            tx: Some(tx),
            focus: cx.focus_handle(),
            cols,
            rows,
            origin: Point::default(),
            cell: size(px(8.), px(17.)),
            palette: Palette {
                ansi: crate::theme::terminal_ansi(),
                dark: theme.is_dark(),
                foreground: theme.foreground,
                background: theme.background,
            },
            title: None,
            shared: false,
            wheel: 0.,
            selecting: false,
            reported: None,
            search: None,
            searching: false,
            found: None,
            search_note: None,
            marked: None,
            cursor_cell: None,
            _subscriptions: Vec::new(),
        }
    }

    /// Type a line into the shell, as if it were typed and Return pressed.
    pub fn run_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let mut bytes = text.trim_end_matches(['\r', '\n']).as_bytes().to_vec();
        bytes.push(b'\r');
        self.type_bytes(bytes, cx);
    }

    // ---- find ----

    /// ⌘F: show the find bar and put the cursor in it.
    fn open_search(&mut self, _: &TermFind, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.search {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
                self._subscriptions.push(cx.subscribe_in(
                    &input,
                    window,
                    |this, _, ev: &InputEvent, _, cx| match ev {
                        // Return looks further back, ⇧Return forward again.
                        InputEvent::PressEnter { shift, .. } => this.find(*shift, cx),
                        InputEvent::Change => {
                            this.found = None;
                            this.search_note = None;
                            cx.notify();
                        }
                        _ => {}
                    },
                ));
                self.search = Some(input.clone());
                input
            }
        };
        self.searching = true;
        input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = false;
        self.found = None;
        self.search_note = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Select the next place the text appears: towards the newest line with
    /// `forward`, else further back in the history.
    fn find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(input) = &self.search else {
            return;
        };
        let query = input.read(cx).value().to_string();
        if query.is_empty() {
            return;
        }
        let Ok(mut regex) = RegexSearch::new(&literal(&query)) else {
            return;
        };
        let origin = match (self.found, forward) {
            (Some((_, end)), true) => end.add(&self.term, Boundary::None, 1),
            (Some((start, _)), false) => start.sub(&self.term, Boundary::None, 1),
            // The first search starts from the end of what is on screen.
            (None, _) => self.grid_point(self.cols.saturating_sub(1), self.rows.saturating_sub(1)),
        };
        let direction = if forward {
            Direction::Right
        } else {
            Direction::Left
        };
        match self
            .term
            .search_next(&mut regex, origin, direction, Side::Left, None)
        {
            Some(found) => {
                let (start, end) = (*found.start(), *found.end());
                let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
                selection.update(end, Side::Right);
                self.term.selection = Some(selection);
                self.term.scroll_to_point(start);
                self.found = Some((start, end));
                self.search_note = None;
            }
            None => {
                self.found = None;
                self.search_note = Some("No matches");
            }
        }
        cx.notify();
    }

    fn render_search(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.search.as_ref().filter(|_| self.searching)?;
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let chrome = crate::theme::chrome(cx);
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(chrome)
                .border_b_1()
                .border_color(border)
                .on_action(cx.listener(
                    |this, _: &gpui_kit::component::input::Escape, window, cx| {
                        this.close_search(window, cx)
                    },
                ))
                .child(
                    div()
                        .w(px(260.))
                        .flex_none()
                        .child(Input::new(input).small()),
                )
                .child(
                    Button::new("term-find-prev")
                        .small()
                        .label("Previous")
                        .on_click(cx.listener(|this, _, _, cx| this.find(false, cx))),
                )
                .child(
                    Button::new("term-find-next")
                        .small()
                        .label("Next")
                        .on_click(cx.listener(|this, _, _, cx| this.find(true, cx))),
                )
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(muted)
                        .children(self.search_note),
                )
                .child(
                    Button::new("term-find-done")
                        .label("Done")
                        .cancel()
                        .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
                )
                .into_any_element(),
        )
    }

    /// The window title the shell set, if any.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref().filter(|t| !t.trim().is_empty())
    }

    pub fn ended(&self) -> bool {
        self.tx.is_none()
    }

    fn send(&self, bytes: Vec<u8>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(In::Data(bytes));
        }
    }

    fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.parser.advance(&mut self.term, bytes);
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::PtyWrite(text) => self.send(text.into_bytes()),
                Event::Title(title) => {
                    self.title = Some(title);
                    cx.emit(TerminalEvent::Title);
                }
                Event::ResetTitle => {
                    self.title = None;
                    cx.emit(TerminalEvent::Title);
                }
                Event::ClipboardStore(_, text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                Event::ColorRequest(index, answer) => {
                    let color = self.palette.report(index, self.term.colors());
                    self.send(answer(color).into_bytes());
                }
                Event::TextAreaSizeRequest(answer) => {
                    let size = WindowSize {
                        num_lines: self.rows as u16,
                        num_cols: self.cols as u16,
                        cell_width: f32::from(self.cell.width) as u16,
                        cell_height: f32::from(self.cell.height) as u16,
                    };
                    self.send(answer(size).into_bytes());
                }
                // Reading the clipboard is never the server's to ask for.
                _ => {}
            }
        }
    }

    fn shell_ended(&mut self, why: &str, cx: &mut Context<Self>) {
        self.tx = None;
        let note = format!("\r\n\x1b[0;2m[{why}]\x1b[0m\r\n");
        self.feed(note.as_bytes(), cx);
    }

    // ---- input ----

    fn key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        // ⇧PageUp / ⇧PageDown page through the history.
        if ks.modifiers.shift && !self.mode().contains(TermMode::ALT_SCREEN) {
            let page = match ks.key.as_str() {
                "pageup" => Some(Scroll::PageUp),
                "pagedown" => Some(Scroll::PageDown),
                _ => None,
            };
            if let Some(page) = page {
                self.term.scroll_display(page);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        // Text keys come through the text input (`replace_text_in_range`)
        // with what was really typed; handling them here too would lose
        // dead keys and input methods, or type them twice.
        if keys::types_text(ks, ev.prefer_character_input) {
            return;
        }
        if let Some(bytes) = keys::bytes(ks, self.mode()) {
            self.type_bytes(bytes, cx);
            cx.stop_propagation();
        }
    }

    /// Send what the user typed, back at the live end of the screen.
    fn type_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.shared {
            cx.emit(TerminalEvent::Typed(bytes.clone()));
        }
        self.receive(bytes, cx);
    }

    /// Take what was typed, here or in a pane that shares its typing.
    pub fn receive(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.term.scroll_display(Scroll::Bottom);
        self.send(bytes);
        cx.notify();
    }

    fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    fn copy(&mut self, _: &TermCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.term.selection_to_string().filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &TermPaste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            let bytes = keys::paste(&text, self.mode());
            self.type_bytes(bytes, cx);
        }
    }

    /// ⌘K: drop the history and redraw the prompt (Ctrl-L).
    fn clear(&mut self, _: &TermClear, _: &mut Window, cx: &mut Context<Self>) {
        self.parser.advance(&mut self.term, b"\x1b[3J");
        self.type_bytes(vec![0x0c], cx);
    }

    // ---- mouse ----

    /// The cell under a window position (clamped to the grid), and which
    /// half of it.
    fn cell_at(&self, pos: Point<Pixels>) -> (usize, usize, Side) {
        let x = f32::from(pos.x - self.origin.x) / f32::from(self.cell.width);
        let y = f32::from(pos.y - self.origin.y) / f32::from(self.cell.height);
        let col = (x.max(0.) as usize).min(self.cols.saturating_sub(1));
        let row = (y.max(0.) as usize).min(self.rows.saturating_sub(1));
        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (col, row, side)
    }

    fn grid_point(&self, col: usize, row: usize) -> Cell {
        let offset = self.term.grid().display_offset() as i32;
        Cell::new(Line(row as i32 - offset), Column(col))
    }

    /// The program on screen asked for mouse events (and ⇧ isn't held to
    /// select text instead).
    fn mouse_goes_to_program(&self, modifiers: &Modifiers) -> bool {
        !modifiers.shift && self.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// Tell the program about a mouse button (`code`: 0 left, 1 middle,
    /// 2 right, +32 while dragging, 64 / 65 wheel up / down).
    fn report_mouse(&self, code: u8, pressed: bool, col: usize, row: usize, m: &Modifiers) {
        let code = code + 8 * m.alt as u8 + 16 * m.control as u8;
        if self.mode().contains(TermMode::SGR_MOUSE) {
            let end = if pressed { 'M' } else { 'm' };
            self.send(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).into_bytes());
        } else if col < 223 && row < 223 {
            // The old encoding: one byte each, a release has no button.
            let code = if pressed { code } else { code | 3 };
            self.send(vec![
                0x1b,
                b'[',
                b'M',
                32 + code,
                33 + col as u8,
                33 + row as u8,
            ]);
        }
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let (col, row, side) = self.cell_at(ev.position);
        if self.mouse_goes_to_program(&ev.modifiers) {
            self.reported = Some((col, row));
            self.report_mouse(0, true, col, row, &ev.modifiers);
            return;
        }
        let kind = match ev.click_count {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        self.term.selection = Some(Selection::new(kind, self.grid_point(col, row), side));
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (col, row, side) = self.cell_at(ev.position);
        if self.selecting {
            // Past the top or bottom edge: bring more lines into view.
            let y = ev.position.y - self.origin.y;
            if y < px(0.) {
                self.term.scroll_display(Scroll::Delta(1));
            } else if y > self.cell.height * self.rows as f32 {
                self.term.scroll_display(Scroll::Delta(-1));
            }
            let point = self.grid_point(col, row);
            if let Some(selection) = self.term.selection.as_mut() {
                selection.update(point, side);
            }
            cx.notify();
        } else if self.mouse_goes_to_program(&ev.modifiers)
            && self
                .mode()
                .intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
            && self.reported != Some((col, row))
        {
            self.reported = Some((col, row));
            self.report_mouse(32, true, col, row, &ev.modifiers);
        }
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            // A click without a drag selects nothing.
            if self.term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                self.term.selection = None;
            }
            cx.notify();
        } else if self.reported.take().is_some() {
            let (col, row, _) = self.cell_at(ev.position);
            self.report_mouse(0, false, col, row, &ev.modifiers);
        }
    }

    fn scroll_wheel(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.cell.height;
        self.wheel += f32::from(ev.delta.pixel_delta(line).y) / f32::from(line);
        let lines = self.wheel.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.wheel -= lines as f32;
        let mode = self.mode();
        if self.mouse_goes_to_program(&ev.modifiers) {
            let (col, row, _) = self.cell_at(ev.position);
            let code = if lines > 0 { 64 } else { 65 };
            for _ in 0..lines.unsigned_abs().min(20) {
                self.report_mouse(code, true, col, row, &ev.modifiers);
            }
        } else if mode.contains(TermMode::ALT_SCREEN) {
            // A full-screen program (less, vim) has no history here: the
            // wheel moves its cursor.
            let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            self.send(key.repeat(lines.unsigned_abs().min(20) as usize));
        } else {
            self.term.scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    // ---- drawing ----

    /// Fit the grid to `bounds` (telling the shell when its size changes)
    /// and lay out what is on screen.
    fn layout(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Frame {
        let theme = cx.theme();
        self.palette = Palette {
            ansi: crate::theme::terminal_ansi(),
            dark: theme.is_dark(),
            foreground: theme.foreground,
            background: theme.background,
        };
        let selection_color = theme.accent.opacity(0.3);
        let palette = self.palette;

        let font_size = px(crate::settings::table_text());
        let family = crate::settings::editor_font();
        let text_system = window.text_system().clone();
        let font_id = text_system.resolve_font(&font(family.clone()));
        let cell_w = text_system
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let cell_h = px((f32::from(font_size) * 1.3).round());
        self.cell = size(cell_w, cell_h);
        self.origin = bounds.origin + point(px(PAD), px(PAD));

        let cols = ((f32::from(bounds.size.width) - 2. * PAD) / f32::from(cell_w)).floor();
        let rows = ((f32::from(bounds.size.height) - 2. * PAD) / f32::from(cell_h)).floor();
        let (cols, rows) = ((cols as usize).max(2), (rows as usize).max(1));
        if (cols, rows) != (self.cols, self.rows) {
            self.cols = cols;
            self.rows = rows;
            self.term.resize(GridSize { cols, rows });
            if let Some(tx) = &self.tx {
                let _ = tx.send(In::Resize(cols as u16, rows as u16));
            }
        }

        let focused = self.focus.is_focused(window);
        let origin = self.origin;
        let at = |col: usize, row: usize| origin + point(cell_w * col as f32, cell_h * row as f32);
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let cursor_color = content.colors[NamedColor::Cursor]
            .map(|c| {
                palette.resolve(
                    alacritty_terminal::vte::ansi::Color::Spec(c),
                    content.colors,
                )
            })
            .unwrap_or(palette.foreground);
        let cursor_row = content.cursor.point.line.0 + offset;
        let cursor = (content.cursor.shape != CursorShape::Hidden
            && cursor_row >= 0
            && (cursor_row as usize) < rows)
            .then_some((content.cursor.point.column.0, cursor_row as usize));
        let block_cursor = focused && content.cursor.shape == CursorShape::Block;

        let mut frame = Frame {
            background: palette.background,
            fills: Vec::new(),
            lines: Vec::new(),
            marks: Vec::new(),
            overlay: Vec::new(),
            line_height: cell_h,
        };
        let mut chunks: Vec<(usize, Chunk)> = Vec::new();
        // The fill being extended: row, first column, columns, color.
        let mut fill: Option<(usize, usize, usize, Hsla)> = None;
        let flush_fill = |fill: &mut Option<(usize, usize, usize, Hsla)>,
                          fills: &mut Vec<(Bounds<Pixels>, Hsla)>| {
            if let Some((row, col, n, color)) = fill.take() {
                fills.push((
                    Bounds::new(at(col, row), size(cell_w * n as f32, cell_h)),
                    color,
                ));
            }
        };
        // Spaces seen since the last glyph of the open chunk.
        let mut gap = 0usize;

        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            if row < 0 || row as usize >= rows {
                continue;
            }
            let (row, col) = (row as usize, indexed.point.column.0);
            let cell = indexed.cell;
            let flags = cell.flags;
            let mut fg = palette.resolve(cell.fg, content.colors);
            let mut bg = palette.resolve(cell.bg, content.colors);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = fg.opacity(0.66);
            }
            let selected = content
                .selection
                .is_some_and(|range| range.contains(indexed.point));
            let under_cursor = block_cursor && cursor == Some((col, row));
            let fill_color = if under_cursor {
                Some(cursor_color)
            } else if selected {
                Some(selection_color)
            } else {
                (bg != palette.background).then_some(bg)
            };
            if under_cursor {
                fg = palette.background;
            }
            match (&mut fill, fill_color) {
                (Some((r, c, n, color)), Some(new))
                    if *r == row && *c + *n == col && *color == new =>
                {
                    *n += 1;
                }
                (_, new) => {
                    flush_fill(&mut fill, &mut frame.fills);
                    fill = new.map(|color| (row, col, 1, color));
                }
            }

            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let underline = flags.intersects(Flags::ALL_UNDERLINES);
            let strike = flags.contains(Flags::STRIKEOUT);
            let blank = cell.c == ' ' || cell.c == '\0' || flags.contains(Flags::HIDDEN);
            if blank && !underline && !strike {
                gap += 1;
                continue;
            }
            let look = Look {
                color: fg,
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underline,
                strike,
            };
            let mut text = String::new();
            text.push(if blank { ' ' } else { cell.c });
            if let Some(marks) = cell.zerowidth() {
                text.extend(marks);
            }
            // Only plain ASCII is sure to be one cell wide in the font.
            let plain = cell.c.is_ascii() && text.len() == 1;
            match chunks.last_mut() {
                Some((r, chunk))
                    if *r == row
                        && plain
                        && !chunk.closed
                        && chunk.col + chunk.text.len() + gap == col =>
                {
                    if gap > 0 {
                        chunk.push(&" ".repeat(gap), look);
                    }
                    chunk.push(&text, look);
                }
                _ => {
                    let mut chunk = Chunk {
                        col,
                        text: String::new(),
                        looks: Vec::new(),
                        closed: !plain,
                    };
                    chunk.push(&text, look);
                    chunks.push((row, chunk));
                }
            }
            gap = 0;
        }
        flush_fill(&mut fill, &mut frame.fills);

        for (row, chunk) in chunks {
            let runs: Vec<TextRun> = chunk
                .looks
                .iter()
                .map(|(look, len)| {
                    let mut font = font(family.clone());
                    if look.bold {
                        font.weight = FontWeight::BOLD;
                    }
                    if look.italic {
                        font.style = FontStyle::Italic;
                    }
                    TextRun {
                        len: *len,
                        font,
                        color: look.color,
                        background_color: None,
                        underline: look.underline.then_some(UnderlineStyle {
                            thickness: px(1.),
                            color: Some(look.color),
                            wavy: false,
                        }),
                        strikethrough: look.strike.then_some(StrikethroughStyle {
                            thickness: px(1.),
                            color: Some(look.color),
                        }),
                    }
                })
                .collect();
            let shaped = text_system.shape_line(chunk.text.into(), font_size, &runs, None);
            frame.lines.push((at(chunk.col, row), shaped));
        }

        self.cursor_cell = cursor.map(|(col, row)| Bounds::new(at(col, row), size(cell_w, cell_h)));
        if let (Some(text), Some(cell)) = (self.marked.as_deref(), self.cursor_cell) {
            // What the input method is composing, underlined over the
            // screen at the cursor, as other terminals show it.
            let run = TextRun {
                len: text.len(),
                font: font(family.clone()),
                color: palette.foreground,
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(palette.foreground),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let shaped = text_system.shape_line(text.to_string().into(), font_size, &[run], None);
            frame.marks.push((
                Bounds::new(cell.origin, size(shaped.width, cell_h)),
                palette.background,
            ));
            frame.overlay.push((cell.origin, shaped));
        }
        if let Some((col, row)) = cursor
            && self.marked.is_none()
        {
            let cell_bounds = Bounds::new(at(col, row), size(cell_w, cell_h));
            let bar = |x: Pixels, y: Pixels, w: Pixels, h: Pixels| {
                (
                    Bounds::new(cell_bounds.origin + point(x, y), size(w, h)),
                    cursor_color,
                )
            };
            let thin = px(1.);
            match content.cursor.shape {
                CursorShape::Beam => frame.marks.push(bar(px(0.), px(0.), px(2.), cell_h)),
                CursorShape::Underline => {
                    frame
                        .marks
                        .push(bar(px(0.), cell_h - px(2.), cell_w, px(2.)));
                }
                // A block is a fill while focused, an outline otherwise.
                _ if !block_cursor => {
                    frame.marks.push(bar(px(0.), px(0.), cell_w, thin));
                    frame.marks.push(bar(px(0.), cell_h - thin, cell_w, thin));
                    frame.marks.push(bar(px(0.), px(0.), thin, cell_h));
                    frame.marks.push(bar(cell_w - thin, px(0.), thin, cell_h));
                }
                _ => {}
            }
        }
        frame
    }
}

/// The terminal as the window's text input: typed text, dead keys and
/// input methods arrive here. There is no editable text to report, only
/// what an input method is composing.
impl EntityInputHandler for Terminal {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let marked: Vec<u16> = self.marked.as_deref()?.encode_utf16().collect();
        let range = range.start.min(marked.len())..range.end.min(marked.len());
        *adjusted = Some(range.clone());
        Some(String::from_utf16_lossy(&marked[range]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|m| 0..utf16_len(m))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_marked = self.marked.take().is_some();
        if text.is_empty() {
            if had_marked {
                cx.notify();
            }
            return;
        }
        // A newline from the text input is Return to the shell.
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        self.type_bytes(text.into_bytes(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The input method's window opens by the cursor.
        let cell = self.cursor_cell?;
        let x = self.cell.width * range.start as f32;
        Some(Bounds::new(cell.origin + point(x, px(0.)), cell.size))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.tx.is_some()
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

impl Frame {
    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        window.paint_quad(fill(bounds, self.background));
        for (rect, color) in self.fills {
            window.paint_quad(fill(rect, color));
        }
        for (origin, line) in self.lines {
            let _ = line.paint(origin, self.line_height, TextAlign::Left, None, window, cx);
        }
        for (rect, color) in self.marks {
            window.paint_quad(fill(rect, color));
        }
        for (origin, line) in self.overlay {
            let _ = line.paint(origin, self.line_height, TextAlign::Left, None, window, cx);
        }
    }
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let input_view = view.clone();
        let focus = self.focus.clone();
        let search = self.render_search(cx);
        let grid = div()
            .id("terminal")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .key_context("Terminal")
            .cursor_text()
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(|this, _: &TermTab, _, cx| {
                this.type_bytes(b"\t".to_vec(), cx);
            }))
            .on_action(cx.listener(|this, _: &TermBackTab, _, cx| {
                this.type_bytes(b"\x1b[Z".to_vec(), cx);
            }))
            .on_action(cx.listener(|this, _: &TermEscape, _, cx| {
                this.type_bytes(b"\x1b".to_vec(), cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll_wheel(cx.listener(Self::scroll_wheel))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        view.update(cx, |this, cx| this.layout(bounds, window, cx))
                    },
                    move |bounds, frame, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input_view),
                            cx,
                        );
                        frame.paint(bounds, window, cx)
                    },
                )
                .size_full(),
            );
        // The find bar sits outside the grid: keys typed in it are not the
        // shell's.
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(search)
            .child(grid)
    }
}
