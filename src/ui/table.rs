//! Rows and columns: one cell, or its whole row, is selected; the keyboard
//! moves it. Columns can be made wider, and sorted and moved where the
//! delegate allows it. Only what is in view is drawn.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, EntityId, EventEmitter,
    FocusHandle, FontWeight, Hsla, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Role, ScrollHandle, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, actions, canvas, div, fill, point, px, size, uniform_list,
};

use super::icon::{Icon, IconName};
use super::scrollbar::ScrollBar;
use super::spinner::Spinner;
use super::theme::ActiveTheme as _;

/// A row, and the header, with the line under it.
const ROW: Pixels = px(32.);
/// How narrow a column can be made.
const NARROWEST: Pixels = px(20.);
/// How near its right edge a header is taken hold of to change its width.
const GRIP: Pixels = px(6.);

/// Where a key takes the selection.
#[derive(Clone, Copy, PartialEq)]
enum To {
    Up,
    Down,
    Left,
    Right,
    First,
    Last,
    PageUp,
    PageDown,
}

/// Select the cell that is there; or all from the one selected to there.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = table, no_json)]
struct Go(To, bool);

actions!(table, [SelectAll, Clear]);

pub(super) fn bind_keys(cx: &mut App) {
    let here = Some("DataTable");
    for (key, to) in [
        ("up", To::Up),
        ("down", To::Down),
        ("left", To::Left),
        ("right", To::Right),
        ("home", To::First),
        ("end", To::Last),
        ("pageup", To::PageUp),
        ("pagedown", To::PageDown),
    ] {
        cx.bind_keys([
            KeyBinding::new(key, Go(to, false), here),
            KeyBinding::new(&format!("shift-{key}"), Go(to, true), here),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("tab", Go(To::Right, false), here),
        KeyBinding::new("shift-tab", Go(To::Left, false), here),
        KeyBinding::new("secondary-a", SelectAll, here),
        KeyBinding::new("escape", Clear, here),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnSort {
    Ascending,
    Descending,
    /// It can be sorted, and is not.
    Default,
}

/// One column, as its delegate describes it.
pub struct Column {
    name: SharedString,
    width: Pixels,
    right: bool,
    movable: bool,
    sort: Option<ColumnSort>,
}

impl Column {
    /// The width it starts with.
    pub fn new(name: impl Into<SharedString>, width: Pixels) -> Self {
        Self {
            name: name.into(),
            width,
            right: false,
            movable: false,
            sort: None,
        }
    }

    /// Its name is on the right, like the numbers under it.
    pub fn right(mut self, right: bool) -> Self {
        self.right = right;
        self
    }

    /// Its header can be dragged to another place.
    pub fn movable(mut self) -> Self {
        self.movable = true;
        self
    }

    /// A click on its header sorts by it.
    pub fn sort(mut self, sort: ColumnSort) -> Self {
        self.sort = Some(sort);
        self
    }
}

/// What a table shows.
pub trait TableDelegate: Sized + 'static {
    fn columns_count(&self, cx: &App) -> usize;
    fn rows_count(&self, cx: &App) -> usize;
    fn column(&self, col: usize, cx: &App) -> Column;

    /// What is in a cell. It fills the cell, and has its own padding.
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement;

    /// Instead of rows, when there are none.
    fn render_empty(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
    }

    /// The color of a row that is not like the others.
    fn row_tint(&self, _row: usize, _selected: bool, _cx: &App) -> Option<Hsla> {
        None
    }

    /// What a cell says, for those who have it read to them.
    fn cell_text(&self, _row: usize, _col: usize, _cx: &App) -> String {
        String::new()
    }

    /// Nothing is known yet, not even the columns.
    fn loading(&self, _cx: &App) -> bool {
        false
    }

    /// Double-clicked below the rows. A row it returns is selected.
    fn filler_double_clicked(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> Option<usize> {
        None
    }

    /// A column was dragged to where another is.
    fn move_column(
        &mut self,
        _from: usize,
        _to: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) {
    }

    fn perform_sort(
        &mut self,
        _col: usize,
        _sort: ColumnSort,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) {
    }

    /// Other rows than before are in view.
    fn visible_rows_changed(
        &mut self,
        _rows: Range<usize>,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) {
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TableEvent {
    DoubleClickedCell(usize, usize),
    /// A column was made wider or narrower: how wide all of them are now.
    ColumnWidthsChanged(Vec<Pixels>),
}

/// A header on its way to another place.
struct Dragged {
    table: EntityId,
    from: usize,
    name: SharedString,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .px_2()
            .py_1()
            .rounded(crate::theme::RADIUS_SM)
            .border_1()
            .border_color(t.border)
            .bg(t.popover)
            .shadow_md()
            .text_size(px(crate::settings::table_text()))
            .font_family(crate::settings::table_font())
            .text_color(t.popover_foreground)
            .child(self.name.clone())
    }
}

/// A table. It is also its own element: show the entity.
pub struct TableState<D> {
    delegate: D,
    focus: FocusHandle,
    widths: Vec<Pixels>,
    selected: Option<(usize, usize)>,
    /// The other corner, when more than one cell is.
    from: Option<(usize, usize)>,
    /// The cell a button went down on, and whether others were selected from
    /// there since.
    pressed: Option<((usize, usize), bool)>,
    /// All of the selected cell's row is.
    whole: bool,
    /// While a column's width is changed: which, and where its left edge is.
    resizing: Option<(usize, Pixels)>,
    down: UniformListScrollHandle,
    across: ScrollHandle,
    in_view: Range<usize>,
}

impl<D: TableDelegate> EventEmitter<TableEvent> for TableState<D> {}

impl<D: TableDelegate> TableState<D> {
    pub fn new(delegate: D, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = Self {
            delegate,
            focus: cx.focus_handle(),
            widths: Vec::new(),
            selected: None,
            from: None,
            pressed: None,
            whole: false,
            resizing: None,
            down: UniformListScrollHandle::new(),
            across: ScrollHandle::new(),
            in_view: 0..0,
        };
        state.refresh(cx);
        state
    }

    pub fn delegate(&self) -> &D {
        &self.delegate
    }

    pub fn delegate_mut(&mut self) -> &mut D {
        &mut self.delegate
    }

    /// Take the widths from the delegate again: it has other columns.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.widths = (0..self.delegate.columns_count(cx))
            .map(|c| self.delegate.column(c, cx).width)
            .collect();
        self.resizing = None;
        cx.notify();
    }

    pub fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }

    /// The selected cell, whether or not all of its row is selected.
    pub fn selected_cell(&self) -> Option<(usize, usize)> {
        self.selected
    }

    /// The selected row, when all of it is.
    pub fn selected_row(&self) -> Option<usize> {
        self.selected.filter(|_| self.whole).map(|(row, _)| row)
    }

    /// The first and last of the selected cells, when there is more than one.
    pub fn selected_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let ((a, b), (c, d)) = self.from.zip(self.selected)?;
        Some(((a.min(c), b.min(d)), (a.max(c), b.max(d))))
    }

    /// Select a cell, and show it.
    pub fn set_selected_cell(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        self.selected = Some((row, col));
        (self.from, self.whole) = (None, false);
        self.show_selected();
        cx.notify();
    }

    /// Select all from one cell to another, which is the one that moves.
    fn select_range(&mut self, from: (usize, usize), to: (usize, usize), cx: &mut Context<Self>) {
        self.set_selected_cell(to.0, to.1, cx);
        self.from = Some(from).filter(|from| *from != to);
    }

    pub fn scroll_to_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.down.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn show_selected(&self) {
        let Some((row, col)) = self.selected else {
            return;
        };
        self.down.scroll_to_item(row, ScrollStrategy::Nearest);
        let room = self.across.bounds().size.width;
        let Some(width) = self.widths.get(col).filter(|_| room > px(0.)) else {
            return;
        };
        let left = self.left_of(col);
        let at = -self.across.offset().x;
        // (Of a column wider than the table, its start.)
        let to = at.max(left + *width - room).min(left);
        if to != at {
            self.across.set_offset(point(-to, px(0.)));
        }
    }

    /// Where a column starts; for one after the last, where that ends.
    fn left_of(&self, col: usize) -> Pixels {
        self.widths.iter().take(col).fold(px(0.), |x, w| x + *w)
    }

    /// The columns in view.
    fn columns_in_view(&self, window: &Window) -> Range<usize> {
        let (from, room) = (-self.across.offset().x, self.across.bounds().size.width);
        // (Not drawn before: the table is not wider than the window.)
        let room = if room > px(0.) {
            room
        } else {
            window.viewport_size().width
        };
        let (mut x, mut seen) = (px(0.), 0..0);
        for (col, width) in self.widths.iter().enumerate() {
            if x + *width <= from {
                seen.start = col + 1;
            }
            if x < from + room {
                seen.end = col + 1;
            }
            x += *width;
        }
        seen.start.min(seen.end)..seen.end
    }

    /// Whether an editor in one of the cells has the keyboard.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        !self.focus.is_focused(window) && self.focus.contains_focused(window, cx)
    }

    /// How many rows are in view at once.
    fn page(&self) -> usize {
        let high = self.down.0.borrow().base_handle.bounds().size.height;
        ((high / ROW) as usize).max(1)
    }

    fn go(&mut self, Go(to, range): &Go, window: &mut Window, cx: &mut Context<Self>) {
        // (Typed into an editor in one of the cells.)
        if !self.focus.is_focused(window) {
            return cx.propagate();
        }
        let (rows, cols) = (self.delegate.rows_count(cx), self.widths.len());
        if rows == 0 || cols == 0 {
            return;
        }
        let Some(from) = self.selected else {
            return self.set_selected_cell(0, 0, cx);
        };
        let (mut row, mut col) = (from.0.min(rows - 1), from.1.min(cols - 1));
        match to {
            To::Up => row = row.saturating_sub(1),
            To::Down => row = (row + 1).min(rows - 1),
            To::PageUp => row = row.saturating_sub(self.page()),
            To::PageDown => row = (row + self.page()).min(rows - 1),
            // Past either end it comes in again at the other; a range stops.
            To::Left if *range => col = col.saturating_sub(1),
            To::Right if *range => col = (col + 1).min(cols - 1),
            To::Left => col = (col + cols - 1) % cols,
            To::Right => col = (col + 1) % cols,
            To::First => col = 0,
            To::Last => col = cols - 1,
        }
        if *range {
            return self.select_range(self.from.unwrap_or(from), (row, col), cx);
        }
        // A whole row moves up and down as one.
        let whole = self.whole && col == from.1;
        self.set_selected_cell(row, col, cx);
        self.whole = whole;
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        let (rows, cols) = (self.delegate.rows_count(cx), self.widths.len());
        if !self.focus.is_focused(window) || rows == 0 || cols == 0 {
            return cx.propagate();
        }
        // (Without going there.)
        let last = (rows - 1, cols - 1);
        self.selected = Some(last);
        (self.from, self.whole) = (Some((0, 0)).filter(|from| *from != last), false);
        cx.notify();
    }

    /// Escape: first the range goes, then the selection.
    fn clear(&mut self, _: &Clear, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() || !self.focus.is_focused(window) {
            return cx.propagate();
        }
        if self.from.take().is_none() {
            self.selected = None;
            self.whole = false;
        }
        cx.notify();
    }

    fn click_cell(
        &mut self,
        cell: (usize, usize),
        ev: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dragged = self.pressed.take().is_some_and(|(_, dragged)| dragged);
        // (In the editor that is in this cell.)
        if dragged || self.typing(window, cx) {
            return;
        }
        // (A screen reader clicks without a button going down first.)
        self.focus.focus(window, cx);
        if ev.modifiers().shift
            && let Some(from) = self.from.or(self.selected)
        {
            return self.select_range(from, cell, cx);
        }
        let again = self.selected == Some(cell) && self.from.is_none();
        self.set_selected_cell(cell.0, cell.1, cx);
        if ev.click_count() == 2 {
            cx.emit(TableEvent::DoubleClickedCell(cell.0, cell.1));
        } else {
            self.whole = again;
        }
    }

    /// With the button held from one cell to another: all between them.
    fn drag_over(
        &mut self,
        cell: (usize, usize),
        ev: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.pressed = None;
        }
        let Some((from, dragged)) = self.pressed else {
            return;
        };
        if (!dragged && from == cell)
            || self.selected == Some(cell) && dragged
            || self.typing(window, cx)
        {
            return;
        }
        self.pressed = Some((from, true));
        self.select_range(from, cell, cx);
    }

    /// The menu of a cell is about that cell, or the range it is in.
    fn right_click(&mut self, (row, col): (usize, usize), cx: &mut Context<Self>) {
        let inside = match self.selected_range() {
            Some((a, b)) => (a.0..=b.0).contains(&row) && (a.1..=b.1).contains(&col),
            None => self.selected == Some((row, col)),
        };
        if !inside {
            self.set_selected_cell(row, col, cx);
        }
    }

    fn click_sort(&mut self, col: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sort) = self.delegate.column(col, cx).sort else {
            return;
        };
        let next = match sort {
            ColumnSort::Default => ColumnSort::Ascending,
            ColumnSort::Ascending => ColumnSort::Descending,
            ColumnSort::Descending => ColumnSort::Default,
        };
        self.delegate.perform_sort(col, next, window, cx);
        cx.notify();
    }

    fn drop_column(
        &mut self,
        dragged: &Dragged,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = dragged.from;
        if from == to || from >= self.widths.len() || to >= self.widths.len() {
            return;
        }
        self.delegate.move_column(from, to, window, cx);
        let width = self.widths.remove(from);
        self.widths.insert(to, width);
        // The selection stays with its column.
        self.from = None;
        if let Some((_, col)) = &mut self.selected {
            if *col == from {
                *col = to;
            } else if from < *col && *col <= to {
                *col -= 1;
            } else if to <= *col && *col < from {
                *col += 1;
            }
        }
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<D> {
        let t = cx.theme();
        let (line, foreground, held) = (t.table_row_border, t.foreground, t.drag_border);
        let (background, target) = (t.table_head, t.drop_target);
        let table = cx.entity_id();
        let cells = self.widths.iter().enumerate().map(|(c, width)| {
            let column = self.delegate.column(c, cx);
            let icon = match column.sort {
                Some(ColumnSort::Ascending) => Some(IconName::ChevronUp),
                Some(ColumnSort::Descending) => Some(IconName::ChevronDown),
                _ => None,
            };
            let grip = div()
                .id("grip")
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(GRIP)
                .occlude()
                .cursor_col_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        let left = this.across.bounds().left() + this.across.offset().x;
                        this.resizing = Some((c, left + this.left_of(c)));
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
            div()
                .id(("th", c))
                .debug_selector(move || format!("th{c}"))
                .role(Role::ColumnHeader)
                .aria_label(column.name.clone())
                .aria_column_index(c)
                .relative()
                .flex_none()
                .w(*width)
                .h_full()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .overflow_hidden()
                .border_r_1()
                .border_color(line)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(column.right, |d| d.text_right())
                        .child(column.name.clone()),
                )
                .children(icon.map(|i| Icon::new(i).flex_none().size(px(12.))))
                .when(column.sort.is_some(), |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.click_sort(c, window, cx);
                    }))
                })
                .when(column.movable, |d| {
                    let name = column.name.clone();
                    let dragged = Dragged {
                        table,
                        from: c,
                        name: name.clone(),
                    };
                    d.on_drag(dragged, move |d, _, _, cx| {
                        let (table, from, name) = (d.table, d.from, d.name.clone());
                        cx.new(|_| Dragged { table, from, name })
                    })
                    .can_drop(move |d, _, _| {
                        d.downcast_ref::<Dragged>()
                            .is_some_and(|d| d.table == table && d.from != c)
                    })
                    // The line is on the side it will be put.
                    .drag_over::<Dragged>(move |style, d, _, _| {
                        let style = style.bg(target).border_color(held);
                        match d.from < c {
                            true => style.border_r_2(),
                            false => style.border_l_2(),
                        }
                    })
                    .on_drop(cx.listener(
                        move |this, d: &Dragged, window, cx| {
                            this.drop_column(d, c, window, cx);
                        },
                    ))
                })
                .child(grip)
        });
        div()
            .flex_none()
            .h(ROW)
            .w_full()
            .flex()
            .border_b_1()
            .border_color(line)
            .bg(background)
            .text_size(px(crate::settings::table_text()))
            .font_family(crate::settings::table_font())
            .font_weight(FontWeight::MEDIUM)
            .text_color(foreground)
            .children(cells.collect::<Vec<_>>())
    }

    fn rows(
        &mut self,
        rows: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // (GPUI asks for one row by itself to see how high it is.)
        if rows != self.in_view && (rows.len() > 1 || self.delegate.rows_count(cx) == 1) {
            self.in_view = rows.clone();
            self.delegate.visible_rows_changed(rows.clone(), window, cx);
        }
        let cols = self.columns_in_view(window);
        rows.map(|row| self.row(row, cols.clone(), window, cx))
            .collect()
    }

    fn row(
        &mut self,
        row: usize,
        cols: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (line, frame, hover) = (t.table_row_border, t.table_active_border, t.table_hover);
        let range = self.selected_range();
        let here = self.selected.filter(|(r, _)| *r == row && range.is_none());
        // Its columns that have the frame around them.
        let framed = match range {
            Some((a, b)) if (a.0..=b.0).contains(&row) => Some(a.1..b.1 + 1),
            Some(_) => None,
            None => here.filter(|_| !self.whole).map(|(_, col)| col..col + 1),
        };
        let (top, bottom) = match range {
            Some((a, b)) => (row == a.0, row == b.0),
            None => (true, true),
        };
        let in_range = t.table_active;
        let tint = self.delegate.row_tint(row, here.is_some(), cx);
        let color = match tint {
            Some(tint) => Some(tint),
            None if here.is_some() => Some(t.table_active),
            None => stripe(row, t.table_even),
        };
        let plain = tint.is_none() && here.is_none();

        let mut cells = Vec::with_capacity(cols.len());
        for col in cols.clone() {
            let inner = self
                .delegate
                .render_td(row, col, window, cx)
                .into_any_element();
            let cell = div()
                .id(("td", col))
                .debug_selector(move || format!("td{row}:{col}"))
                .role(Role::Cell)
                .aria_label(self.delegate.cell_text(row, col, cx))
                .aria_column_index(col)
                .aria_selected(framed.as_ref().is_some_and(|cols| cols.contains(&col)))
                .flex_none()
                .w(self.widths[col])
                .h_full()
                .overflow_hidden()
                .border_r_1()
                .border_color(line)
                .when(
                    range.is_some() && framed.as_ref().is_some_and(|cols| cols.contains(&col)),
                    |d| d.bg(in_range),
                )
                // (Before the menu of what is in it, which stops the event.)
                .capture_any_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    match ev.button {
                        MouseButton::Left => this.pressed = Some(((row, col), false)),
                        MouseButton::Right => this.right_click((row, col), cx),
                        _ => {}
                    }
                }))
                .on_mouse_move(cx.listener(move |this, ev, window, cx| {
                    this.drag_over((row, col), ev, window, cx);
                }))
                .on_click(cx.listener(move |this, ev, window, cx| {
                    this.click_cell((row, col), ev, window, cx);
                }))
                .child(inner);
            cells.push(cell);
        }

        // (Over the cells: in one, its own color would hide it.)
        let framed = framed.map(|cols| {
            let left = self.left_of(cols.start);
            let dot = || div().absolute().size(px(8.)).rounded_full().bg(frame);
            div()
                .debug_selector(move || format!("frame{row}"))
                .absolute()
                .top_0()
                .bottom_0()
                .left(left)
                .w(self.left_of(cols.end) - left)
                .border_color(frame)
                .border_x_2()
                .when(top, |d| {
                    d.border_t_2().child(dot().top(px(-4.)).left(px(-4.)))
                })
                .when(bottom, |d| {
                    d.border_b_2().child(dot().bottom(px(-4.)).right(px(-4.)))
                })
        });

        div()
            .id(("tr", row))
            .debug_selector(move || format!("tr{row}"))
            .role(Role::Row)
            .aria_row_index(row)
            .aria_selected(here.is_some())
            .relative()
            .h(ROW)
            .w_full()
            .flex()
            .border_b_1()
            .border_color(line)
            .when_some(color, |d, color| d.bg(color))
            .when(plain, |d| d.hover(move |d| d.bg(hover)))
            .child(div().flex_none().w(self.left_of(cols.start)))
            .children(cells)
            .children(framed)
            .into_any_element()
    }

    /// The stripes and lines go on below the last row.
    fn filler(&self, rows: usize, cx: &App) -> impl IntoElement + use<D> {
        let t = cx.theme();
        let (line, even) = (t.table_row_border, t.table_even);
        let down = self.down.clone();
        let edges: Vec<_> = (1..=self.widths.len()).map(|c| self.left_of(c)).collect();
        canvas(
            |_, _, _| (),
            move |area, _, window, _| {
                let scrolled = down.0.borrow().base_handle.offset().y;
                let (mut row, mut y) = (rows, area.top() + scrolled + ROW * rows as f32);
                let below = Bounds::from_corners(
                    point(area.left(), y.max(area.top())),
                    area.bottom_right(),
                );
                while y < area.bottom() {
                    let whole = Bounds::new(point(area.left(), y), size(area.size.width, ROW));
                    if let Some(color) = stripe(row, even) {
                        window.paint_quad(fill(whole, color));
                    }
                    let rule = Bounds::new(
                        point(area.left(), whole.bottom() - px(1.)),
                        size(area.size.width, px(1.)),
                    );
                    window.paint_quad(fill(rule, line));
                    (row, y) = (row + 1, y + ROW);
                }
                if below.size.height > px(0.) {
                    for edge in edges {
                        let at = point(area.left() + edge - px(1.), below.top());
                        let rule = Bounds::new(at, size(px(1.), below.size.height));
                        window.paint_quad(fill(rule, line));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    }

    /// Follows the pointer while a column's width is changed.
    fn resizer(&self, cx: &Context<Self>) -> impl IntoElement + use<D> {
        let table = cx.entity();
        let held = self.resizing.is_some();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if held {
                    window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                }
                let done = table.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let Some((col, left)) = table.read(cx).resizing else {
                        return;
                    };
                    // (Let go outside the window.)
                    let gone = ev.pressed_button != Some(MouseButton::Left);
                    table.update(cx, |t, cx| {
                        if gone {
                            return t.resized(cx);
                        }
                        if let Some(width) = t.widths.get_mut(col) {
                            *width = (ev.position.x - left).max(NARROWEST);
                        }
                        cx.notify();
                    });
                    cx.stop_propagation();
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && done.read(cx).resizing.is_some() {
                        done.update(cx, |t, cx| t.resized(cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn resized(&mut self, cx: &mut Context<Self>) {
        self.resizing = None;
        cx.emit(TableEvent::ColumnWidthsChanged(self.widths.clone()));
        cx.notify();
    }

    fn body(&self, rows: usize, cx: &mut Context<Self>) -> impl IntoElement + use<D> {
        let body = div().id("rows").relative().flex_1().min_h_0().w_full();
        if rows == 0 {
            return body;
        }
        body.child(self.filler(rows, cx))
            .child(
                uniform_list("list", rows, cx.processor(Self::rows))
                    .size_full()
                    // (Sideways is for what this is in.)
                    .map(|mut list| {
                        list.style().restrict_scroll_to_axis = Some(true);
                        list
                    })
                    .track_scroll(&self.down),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                let first = {
                    let handle = &this.down.0.borrow().base_handle;
                    handle.bounds().top() + handle.offset().y
                };
                let below = ev.position().y >= first + ROW * rows as f32;
                if below
                    && ev.click_count() == 2
                    && let Some(row) = this.delegate.filler_double_clicked(window, cx)
                {
                    this.set_selected_cell(row, 0, cx);
                }
            }))
    }
}

/// Every second row has another color, where the settings say so.
fn stripe(row: usize, color: Hsla) -> Option<Hsla> {
    (row % 2 == 1 && crate::settings::get().grid_stripes).then_some(color)
}

impl<D: TableDelegate> Render for TableState<D> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.widths.len() != self.delegate.columns_count(cx) {
            self.refresh(cx);
        }
        let rows = self.delegate.rows_count(cx);
        let root = div()
            .id("table")
            .key_context("DataTable")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().table);
        if self.delegate.loading(cx) {
            return root
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new());
        }
        let wide = self.left_of(self.widths.len());
        let all = div()
            .id("across")
            .size_full()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.across)
            .child(
                div()
                    .h_full()
                    .w(wide)
                    .min_w_full()
                    .flex()
                    .flex_col()
                    .child(self.header(cx))
                    .child(self.body(rows, cx)),
            );
        root.role(Role::Table)
            .aria_row_count(rows)
            .aria_column_count(self.widths.len())
            .on_action(cx.listener(Self::go))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::clear))
            .child(all)
            // (In the middle of the table, which can be narrower than its
            // columns.)
            .when(rows == 0, |root| {
                let empty = self.delegate.render_empty(window, cx).into_any_element();
                root.child(
                    div()
                        .absolute()
                        .top(ROW)
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(empty),
                )
            })
            .child(self.resizer(cx))
            .child(
                div()
                    .absolute()
                    .top(ROW)
                    .bottom_0()
                    .right_0()
                    .w(px(10.))
                    .child(ScrollBar::new("bar-down", &self.down)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(10.))
                    .child(ScrollBar::new("bar-across", &self.across).horizontal()),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use gpui::prelude::*;
    use gpui::{
        App, Context, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Subscription,
        TestAppContext, VisualTestContext, Window, div, point, px,
    };

    use super::{Column, ColumnSort, TableDelegate, TableEvent, TableState};
    use crate::ui::testing::press;

    /// Eight columns of 100 in a table 600 wide and 400 high.
    struct Numbers {
        rows: usize,
        cols: Vec<usize>,
        sort: ColumnSort,
        /// What it was told.
        log: Vec<String>,
        seen: Range<usize>,
    }

    impl TableDelegate for Numbers {
        fn columns_count(&self, _: &App) -> usize {
            self.cols.len()
        }
        fn rows_count(&self, _: &App) -> usize {
            self.rows
        }
        fn column(&self, col: usize, _: &App) -> Column {
            let column = Column::new(format!("c{}", self.cols[col]), px(100.)).movable();
            match self.cols[col] {
                1 => column.sort(self.sort),
                _ => column,
            }
        }
        fn render_td(
            &mut self,
            _: usize,
            _: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div()
        }
        fn render_empty(
            &mut self,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> impl IntoElement {
            div().size_full().debug_selector(|| "empty".into())
        }
        fn filler_double_clicked(
            &mut self,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) -> Option<usize> {
            self.rows += 1;
            Some(self.rows - 1)
        }
        fn move_column(
            &mut self,
            from: usize,
            to: usize,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) {
            let col = self.cols.remove(from);
            self.cols.insert(to, col);
        }
        fn perform_sort(
            &mut self,
            col: usize,
            sort: ColumnSort,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) {
            self.log.push(format!("{col} {sort:?}"));
            self.sort = sort;
        }
        fn visible_rows_changed(
            &mut self,
            rows: Range<usize>,
            _: &mut Window,
            _: &mut Context<TableState<Self>>,
        ) {
            self.seen = rows;
        }
    }

    struct Page {
        table: Entity<TableState<Numbers>>,
        events: Vec<TableEvent>,
        _heard: Subscription,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(600.)).h(px(400.)).child(self.table.clone())
        }
    }

    fn table(rows: usize, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
        cx.update(crate::ui::bind_keys);
        let (page, cx) = cx.add_window_view(|window, cx| {
            let numbers = Numbers {
                rows,
                cols: (0..8).collect(),
                sort: ColumnSort::Default,
                log: Vec::new(),
                seen: 0..0,
            };
            let table = cx.new(|cx| TableState::new(numbers, window, cx));
            let heard = cx.subscribe(&table, |p: &mut Page, _, ev: &TableEvent, _| {
                p.events.push(ev.clone())
            });
            Page {
                table,
                events: Vec::new(),
                _heard: heard,
            }
        });
        cx.run_until_parked();
        (page, cx)
    }

    /// The middle of a cell, as long as nothing is scrolled.
    fn at(row: usize, col: usize) -> gpui::Point<gpui::Pixels> {
        point(px(100. * col as f32 + 50.), px(32. * row as f32 + 48.))
    }

    fn click(row: usize, col: usize, held: Modifiers, cx: &mut VisualTestContext) {
        cx.simulate_click(at(row, col), held);
    }

    fn double_click(row: usize, col: usize, cx: &mut VisualTestContext) {
        for click_count in [1, 2] {
            let (position, button) = (at(row, col), MouseButton::Left);
            cx.simulate_event(MouseDownEvent {
                position,
                button,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(MouseUpEvent {
                position,
                button,
                click_count,
                ..Default::default()
            });
        }
    }

    fn drag(from: (f32, f32), to: (f32, f32), cx: &mut VisualTestContext) {
        let at = |(x, y): (f32, f32)| point(px(x), px(y));
        let (left, none) = (MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(from), None, none);
        cx.simulate_mouse_down(at(from), left, none);
        // (A drag begins some way from where the button went down.)
        for part in [0.5, 1.] {
            let on_way = |a: f32, b: f32| a + (b - a) * part;
            let to = (on_way(from.0, to.0), on_way(from.1, to.1));
            cx.simulate_mouse_move(at(to), left, none);
        }
        cx.simulate_mouse_up(at(to), left, none);
    }

    type Selected = (
        Option<(usize, usize)>,
        Option<usize>,
        Option<((usize, usize), (usize, usize))>,
    );

    fn selected(page: &Entity<Page>, cx: &mut VisualTestContext) -> Selected {
        page.read_with(cx, |p, cx| {
            let t = p.table.read(cx);
            (t.selected_cell(), t.selected_row(), t.selected_range())
        })
    }

    #[gpui::test]
    fn keys_move_the_selection(cx: &mut TestAppContext) {
        let (page, cx) = table(100, cx);
        press("down", cx);
        assert_eq!(selected(&page, cx), (None, None, None), "has no keyboard");
        click(2, 1, Modifiers::none(), cx);
        for (key, cell) in [
            ("down", (3, 1)),
            ("up", (2, 1)),
            ("right", (2, 2)),
            ("left", (2, 1)),
            ("end", (2, 7)),
            ("right", (2, 0)),
            ("left", (2, 7)),
            ("home", (2, 0)),
            ("up", (1, 0)),
            ("up", (0, 0)),
            ("up", (0, 0)),
            ("pagedown", (11, 0)),
            ("pagedown", (22, 0)),
            ("pageup", (11, 0)),
            ("tab", (11, 1)),
            ("shift-tab", (11, 0)),
        ] {
            press(key, cx);
            assert_eq!(selected(&page, cx), (Some(cell), None, None), "{key}");
            // What is selected is in view.
            let frame: &'static str = format!("frame{}", cell.0).leak();
            let frame = cx.debug_bounds(frame).expect(key);
            assert!(frame.left() >= px(0.) && frame.right() <= px(600.), "{key}");
            assert!(
                frame.top() >= px(32.) && frame.bottom() <= px(400.),
                "{key}"
            );
        }
        press("escape", cx);
        assert_eq!(selected(&page, cx), (None, None, None));
        press("right", cx);
        assert_eq!(selected(&page, cx), (Some((0, 0)), None, None));
    }

    #[gpui::test]
    fn a_second_click_selects_the_row(cx: &mut TestAppContext) {
        let (page, cx) = table(100, cx);
        let none = Modifiers::none();
        click(2, 1, none, cx);
        click(2, 1, none, cx);
        assert_eq!(selected(&page, cx), (Some((2, 1)), Some(2), None));
        assert!(cx.debug_bounds("frame2").is_none());
        press("down", cx);
        assert_eq!(selected(&page, cx), (Some((3, 1)), Some(3), None));
        press("right", cx);
        assert_eq!(selected(&page, cx), (Some((3, 2)), None, None));
        click(3, 2, none, cx);
        // Another cell: the row is not selected any more.
        click(5, 0, none, cx);
        assert_eq!(selected(&page, cx), (Some((5, 0)), None, None));
        double_click(6, 3, cx);
        assert_eq!(selected(&page, cx), (Some((6, 3)), None, None));
        let events = page.read_with(cx, |p, _| p.events.clone());
        assert_eq!(events, [TableEvent::DoubleClickedCell(6, 3)]);
    }

    #[gpui::test]
    fn ranges(cx: &mut TestAppContext) {
        let (page, cx) = table(100, cx);
        let (none, shift) = (Modifiers::none(), Modifiers::shift());
        click(2, 1, none, cx);
        click(4, 3, shift, cx);
        let range = |cell, from, to| (Some(cell), None, Some((from, to)));
        assert_eq!(selected(&page, cx), range((4, 3), (2, 1), (4, 3)));
        click(1, 0, shift, cx);
        assert_eq!(selected(&page, cx), range((1, 0), (1, 0), (2, 1)));
        press("shift-right", cx);
        assert_eq!(selected(&page, cx), range((1, 1), (1, 1), (2, 1)));
        press("shift-down", cx);
        assert_eq!(selected(&page, cx), (Some((2, 1)), None, None));
        press("shift-end", cx);
        press("shift-right", cx);
        assert_eq!(selected(&page, cx), range((2, 7), (2, 1), (2, 7)));
        press("home", cx);
        assert_eq!(selected(&page, cx), (Some((2, 0)), None, None));

        drag((150., 80.), (350., 150.), cx);
        assert_eq!(selected(&page, cx), range((3, 3), (1, 1), (3, 3)));
        let right_click = |row, col, cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(at(row, col), MouseButton::Right, none);
            cx.simulate_mouse_up(at(row, col), MouseButton::Right, none);
        };
        right_click(2, 2, cx);
        assert_eq!(selected(&page, cx), range((3, 3), (1, 1), (3, 3)));
        right_click(6, 2, cx);
        assert_eq!(selected(&page, cx), (Some((6, 2)), None, None));

        press("secondary-a", cx);
        assert_eq!(selected(&page, cx), range((99, 7), (0, 0), (99, 7)));
        press("escape", cx);
        assert_eq!(selected(&page, cx), (Some((99, 7)), None, None));
        press("escape", cx);
        assert_eq!(selected(&page, cx), (None, None, None));
    }

    #[gpui::test]
    fn headers_sort_and_move(cx: &mut TestAppContext) {
        let (page, cx) = table(100, cx);
        let none = Modifiers::none();
        for x in [150., 150., 110., 50.] {
            cx.simulate_click(point(px(x), px(10.)), none);
        }
        let state = page.read_with(cx, |p, _| p.table.clone());
        let log = state.read_with(cx, |t, _| t.delegate().log.clone());
        assert_eq!(log, ["1 Ascending", "1 Descending", "1 Default"]);

        click(2, 1, none, cx);
        let cols = |cx: &mut VisualTestContext| {
            state.read_with(cx, |t, _| (t.delegate().cols.clone(), t.selected_cell()))
        };
        drag((150., 10.), (360., 10.), cx);
        assert_eq!(cols(cx), (vec![0, 2, 3, 1, 4, 5, 6, 7], Some((2, 3))));
        drag((50., 10.), (120., 10.), cx);
        assert_eq!(cols(cx), (vec![2, 0, 3, 1, 4, 5, 6, 7], Some((2, 3))));
        drag((450., 10.), (20., 10.), cx);
        assert_eq!(cols(cx), (vec![4, 2, 0, 3, 1, 5, 6, 7], Some((2, 4))));
        let log = state.read_with(cx, |t, _| t.delegate().log.len());
        assert_eq!(log, 3, "moving does not sort");
    }

    #[gpui::test]
    fn columns_can_be_made_wider(cx: &mut TestAppContext) {
        let (page, cx) = table(100, cx);
        let mut width = |from: f32, to: f32, col: usize| {
            drag((from, 10.), (to, 10.), cx);
            let events = page.update(cx, |p, _| std::mem::take(&mut p.events));
            let [TableEvent::ColumnWidthsChanged(widths)] = events.as_slice() else {
                panic!("{events:?}");
            };
            assert_eq!(widths.len(), 8);
            f32::from(widths[col])
        };
        assert_eq!(width(197., 260., 1), 160.);
        assert_eq!(width(97., 5., 0), 20.);
        // The next one begins where that ends now.
        assert_eq!(width(177., 120., 1), 100.);
    }

    #[gpui::test]
    fn only_what_is_in_view_is_drawn(cx: &mut TestAppContext) {
        let (page, cx) = table(100, cx);
        let state = page.read_with(cx, |p, _| p.table.clone());
        assert_eq!(state.read_with(cx, |t, _| t.delegate().seen.clone()), 0..12);
        assert!(cx.debug_bounds("td0:5").is_some());
        assert!(cx.debug_bounds("td0:6").is_none());
        state.update(cx, |t, cx| t.set_selected_cell(50, 7, cx));
        cx.run_until_parked();
        let seen = state.read_with(cx, |t, _| t.delegate().seen.clone());
        assert!(seen.contains(&50) && seen.len() < 15, "{seen:?}");
        assert!(cx.debug_bounds("td50:7").is_some());
        assert!(cx.debug_bounds("td50:1").is_none());
        // Its header is over it.
        let (head, cell) = (cx.debug_bounds("th7"), cx.debug_bounds("td50:7"));
        assert_eq!(head.unwrap().left(), cell.unwrap().left());
    }

    #[gpui::test]
    fn below_the_rows(cx: &mut TestAppContext) {
        let (page, cx) = table(3, cx);
        let state = page.read_with(cx, |p, _| p.table.clone());
        double_click(1, 1, cx);
        assert_eq!(state.read_with(cx, |t, _| t.delegate().rows), 3);
        double_click(6, 1, cx);
        assert_eq!(state.read_with(cx, |t, _| t.delegate().rows), 4);
        assert_eq!(selected(&page, cx), (Some((3, 0)), None, None));
        assert!(cx.debug_bounds("empty").is_none());
        state.update(cx, |t, cx| {
            t.delegate_mut().rows = 0;
            cx.notify();
        });
        cx.run_until_parked();
        // In the middle of the table, not of its columns.
        let empty = cx.debug_bounds("empty").unwrap();
        assert_eq!((empty.top(), empty.size.width), (px(32.), px(600.)));
    }
}
