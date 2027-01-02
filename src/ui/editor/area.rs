//! Draws the text of an editor: the rows in view, and no others.

use std::ops::Range;

use gpui::{
    App, Bounds, ContentMask, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler,
    Entity, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    IntoElement, LayoutId, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollWheelEvent,
    SharedString, Style, TextAlign, TextRun, TransformationMatrix, UnderlineStyle, Window, fill,
    point, px, relative, size,
};

use super::rows::{self, Row, line_of};
use super::{EditorState, Metrics, PAD, PAD_LEFT, Shaped, severity_color};
use crate::ui::icon::IconName;
use crate::ui::look::look;
use crate::ui::scrollbar::Scrolls as _;
use crate::ui::theme::ActiveTheme as _;

const CARET: Pixels = px(1.5);
/// Between the numbers and the text: the fold marks.
const FOLDS: Pixels = px(28.);

pub(super) struct Area(pub Entity<EditorState>);

/// The rows in view, and the rest that is drawn.
pub(super) struct Drawn {
    hitbox: Hitbox,
    gutter: Hitbox,
    rows: Vec<(Range<usize>, Point<Pixels>, Shaped)>,
    numbers: Vec<(Shaped, Point<Pixels>)>,
    folds: Vec<(Point<Pixels>, bool)>,
    caret: Option<Point<Pixels>>,
}

impl EditorState {
    /// A row in its colors.
    fn dress(&self, row: &Row, window: &mut Window, cx: &App) -> Shaped {
        let theme = cx.theme();
        let m = self.metrics.as_ref().expect("laid out");
        let (text, tabs) = rows::expand(&self.text()[row.range.clone()], self.tab);
        let within = |r: &Range<usize>| r.start < row.range.end && r.end > row.range.start;
        let from = self
            .colors
            .partition_point(|(r, _)| r.end <= row.range.start);
        let colors = self.colors[from..].iter().take_while(|(r, _)| within(r));
        let marks = self.marks.iter().filter(|m| within(&m.range));
        let marked = self.edit.marked().filter(within);
        // Wherever one of them begins or ends, another run does.
        let mut cuts = vec![row.range.start, row.range.end];
        let ranges = colors.clone().map(|(r, _)| r.clone());
        let ranges = ranges.chain(marks.clone().map(|m| m.range.clone()));
        for r in ranges.chain(marked.clone()) {
            cuts.extend([r.start, r.end]);
        }
        cuts.retain(|at| (row.range.start..=row.range.end).contains(at));
        cuts.sort_unstable();
        cuts.dedup();
        let mut colors = colors.peekable();
        let mut runs = Vec::with_capacity(cuts.len());
        for cut in cuts.windows(2) {
            while colors.next_if(|(r, _)| r.end <= cut[0]).is_some() {}
            let kind = colors.peek().filter(|(r, _)| r.start <= cut[0]);
            let over = |r: &Range<usize>| r.start <= cut[0] && cut[1] <= r.end;
            let wrong = marks.clone().filter(|m| over(&m.range)).map(|m| m.severity);
            // (The worst is the least.)
            let wrong = wrong.min();
            let underline = match (wrong, marked.as_ref().filter(|r| over(r))) {
                (Some(severity), _) => Some((severity_color(severity, cx), true)),
                (None, Some(_)) => Some((theme.foreground, false)),
                (None, None) => None,
            };
            let drawn = |at: usize| rows::to_drawn(&tabs, at - row.range.start);
            runs.push(TextRun {
                len: drawn(cut[1]) - drawn(cut[0]),
                font: m.font.clone(),
                color: kind.map_or(theme.foreground, |(_, kind)| kind.color(theme)),
                background_color: None,
                underline: underline.map(|(color, wavy)| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy,
                }),
                strikethrough: None,
            });
        }
        let line = window
            .text_system()
            .shape_line(text.into(), m.size, &runs, None);
        Shaped {
            line,
            tabs,
            left: m.em * row.indent as f32,
        }
    }

    /// Words of its own, beside the text.
    fn note(&self, text: SharedString, color: Hsla, bold: bool, window: &mut Window) -> Shaped {
        let m = self.metrics.as_ref().expect("laid out");
        let mut font = m.font.clone();
        if bold {
            font.weight = FontWeight::BOLD;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        Shaped {
            line: (window.text_system()).shape_line(text, m.size, &[run], None),
            tabs: Vec::new(),
            left: px(0.),
        }
    }

    fn measure(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        let font = gpui::font(crate::settings::editor_font());
        let size = px(crate::settings::get().editor_font_size);
        let system = window.text_system();
        let id = system.resolve_font(&font);
        let em = system
            .advance(id, size, 'm')
            .map_or(size * 0.6, |a| a.width);
        let digits = self.lines.len().to_string().len().max(2);
        let metrics = Metrics {
            font,
            size,
            line_height: (size * 1.5).round(),
            em,
            gutter: match self.numbers {
                true => PAD_LEFT + em * digits as f32 + FOLDS,
                false => PAD_LEFT,
            },
            bounds,
        };
        if self.metrics.as_ref().is_none_or(|old| {
            let same = (old.size, old.gutter, &old.font) == (size, metrics.gutter, &metrics.font);
            !same || self.wrap && old.bounds.size.width != bounds.size.width
        }) {
            self.laid = false;
        }
        self.metrics = Some(metrics);
        self.lay_out(window);
    }

    /// Keep within what there is, and go to the caret when it moved.
    fn settle(&mut self, window: &mut Window) {
        let caret = self.place(self.cursor(), window);
        let m = self.metrics.as_ref().expect("laid out");
        let room = m.bounds.size;
        let text = room.width - m.gutter;
        let high = m.line_height * self.rows.len() as f32 + PAD * 2.;
        let most = point(
            match self.wrap {
                true => px(0.),
                false => (self.widest + m.em * 3. - text).max(px(0.)),
            },
            (high - room.height).max(px(0.)),
        );
        let mut at = self.scroll.scrolled();
        if std::mem::take(&mut self.show_caret) {
            let (left, right) = (caret.x - m.em * 2., caret.x + m.em * 3. - text);
            at.x = at.x.max(right).min(left.max(px(0.)));
            // (With the space around the text, at either end of it.)
            let low = caret.y + PAD * 2. + m.line_height - room.height;
            at.y = at.y.max(low).min(caret.y);
        }
        self.scroll.set(at, most);
    }
}

impl IntoElement for Area {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Area {
    type RequestLayoutState = ();
    type PrepaintState = Drawn;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Drawn {
        self.0.update(cx, |s, _| {
            s.measure(bounds, window);
            s.settle(window);
        });
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let s = self.0.read(cx);
        let m = s.metrics.as_ref().expect("laid out");
        let gutter = Bounds::new(bounds.origin, size(m.gutter, bounds.size.height));
        let gutter = window.insert_hitbox(gutter, HitboxBehavior::Normal);
        let (c, theme) = (look(cx), cx.theme());
        let scroll = s.scroll.scrolled();
        let (row_h, top) = (m.line_height, bounds.top() + PAD - scroll.y);
        let left = bounds.left() + m.gutter - scroll.x;
        let first = ((scroll.y - PAD) / row_h).max(0.) as usize;
        let last = first + (bounds.size.height / row_h) as usize + 2;
        let last = last.min(s.rows.len());
        let first = first.min(last);
        let current = line_of(&s.lines, s.cursor());
        let over = gutter.is_hovered(window);
        let hidden = s.hidden();
        let mut drawn = Drawn {
            hitbox,
            gutter,
            rows: Vec::with_capacity(last - first),
            numbers: Vec::new(),
            folds: Vec::new(),
            caret: None,
        };
        for (ix, row) in s.rows[first..last].iter().enumerate() {
            let y = top + row_h * (first + ix) as f32;
            let shaped = s.dress(row, window, cx);
            if s.numbers && row.first {
                let on = row.line == current;
                let color = if on {
                    theme.foreground
                } else {
                    theme.code_comment
                };
                let text = (row.line + 1).to_string().into();
                let number = s.note(text, color, on, window);
                let x = bounds.left() + m.gutter - FOLDS - number.line.width();
                drawn.numbers.push((number, point(x, y)));
                let folded = hidden.iter().any(|r| r.line == row.line);
                if folded || over && s.regions.iter().any(|r| r.line == row.line) {
                    let x = bounds.left() + m.gutter - FOLDS + px(5.);
                    drawn
                        .folds
                        .push((point(x, y + (row_h - px(12.)) / 2.), folded));
                }
            }
            drawn.rows.push((row.range.clone(), point(left, y), shaped));
            let ends = s.rows.get(first + ix + 1).is_none_or(|next| next.first);
            if ends && hidden.iter().any(|r| r.line == row.line) {
                let more = s.note(" ⋯".into(), c.muted, false, window);
                let x = left
                    + drawn
                        .rows
                        .last()
                        .map_or(px(0.), |(_, _, r)| r.left + r.line.width());
                drawn.numbers.push((more, point(x, y)));
            }
        }
        if s.text().is_empty() && !s.placeholder.is_empty() {
            let hint = s.note(s.placeholder.clone(), c.muted, false, window);
            drawn.numbers.push((hint, point(left, top)));
        }
        let caret = s.place(s.cursor(), window) + point(left, top);
        drawn.caret = Some(caret);
        // (Seen now to be wider than was thought: there is more to scroll.)
        let widest = drawn.rows.iter().map(|(_, _, r)| r.left + r.line.width());
        let widest = widest.fold(s.widest, Pixels::max);
        self.0.update(cx, |s, _| s.widest = widest);
        drawn
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        drawn: &mut Drawn,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (c, focus) = (look(cx), self.0.read(cx).focus.clone());
        let focused = focus.is_focused(window);
        if focused && !self.0.read(cx).readonly {
            let handler = ElementInputHandler::new(bounds, self.0.clone());
            window.handle_input(&focus, handler, cx);
        }
        window.set_cursor_style(CursorStyle::IBeam, &drawn.hitbox);
        window.set_cursor_style(CursorStyle::Arrow, &drawn.gutter);

        let s = self.0.read(cx);
        let m = s.metrics.clone().expect("laid out");
        let (row_h, em, tab, readonly) = (m.line_height, m.em, s.tab, s.readonly);
        let selection = s.selected_range();
        let blinks = s.caret_on && focused && window.is_window_active() && !readonly;
        let behind = match focused {
            true => c.selection,
            false => c.selection.opacity(c.selection.a * 0.5),
        };
        // What is behind the text: what was found, and what is selected.
        let mut quads = Vec::new();
        let hits = s.find.as_ref().map_or(&[][..], |f| &f.hits);
        let found = cx.theme().yellow;
        let current = s.current_hit();
        for (range, at, row) in &drawn.rows {
            let part = |r: &Range<usize>| {
                let from = r.start.clamp(range.start, range.end) - range.start;
                let to = r.end.clamp(range.start, range.end) - range.start;
                let (a, b) = (row.x(from), row.x(to));
                Bounds::new(*at + point(a, px(0.)), size((b - a).max(px(0.)), row_h))
            };
            let from = hits.partition_point(|h| h.end <= range.start);
            for (ix, hit) in hits.iter().enumerate().skip(from) {
                if hit.start >= range.end {
                    break;
                }
                let strong = if current == Some(ix) { 0.5 } else { 0.25 };
                quads.push(fill(part(hit), found.opacity(strong)));
            }
            if selection.start <= range.end && selection.end > range.start {
                let mut quad = part(&selection);
                // The line's end is in it too: show that, also on an empty line.
                if selection.end > range.end {
                    quad.size.width += px(4.);
                }
                quads.push(fill(quad, behind));
            }
            // Where the steps in are.
            let text = row.line.text.as_ref();
            let indent = text.len() - text.trim_start_matches(' ').len();
            let blank = indent == text.len();
            for step in (tab..indent + usize::from(blank)).step_by(tab) {
                let x = row.left + em * step as f32;
                let line = Bounds::new(*at + point(x, px(0.)), size(px(1.), row_h));
                quads.push(fill(line, c.border));
            }
        }
        let text_bounds = Bounds::from_corners(
            bounds.origin + point(m.gutter - px(2.), px(0.)),
            bounds.bottom_right(),
        );
        let clip = |bounds| Some(ContentMask { bounds });
        window.with_content_mask(clip(text_bounds), |window| {
            for quad in quads {
                window.paint_quad(quad);
            }
            for (_, at, row) in &drawn.rows {
                let at = *at + point(row.left, px(0.));
                let _ = (row.line).paint(at, row_h, TextAlign::Left, None, window, cx);
            }
            if let Some(at) = drawn.caret.filter(|_| blinks && selection.is_empty()) {
                // As tall as the letters, not as the space between lines.
                let trim = row_h * 0.1;
                window.paint_quad(fill(
                    Bounds::new(at + point(px(0.), trim), size(CARET, row_h - trim * 2.)),
                    c.caret,
                ));
            }
        });
        window.with_content_mask(clip(bounds), |window| {
            for (words, at) in &drawn.numbers {
                let _ = (words.line).paint(*at, row_h, TextAlign::Left, None, window, cx);
            }
            for (at, folded) in &drawn.folds {
                let icon = match folded {
                    true => IconName::ChevronRight,
                    false => IconName::ChevronDown,
                };
                let bounds = Bounds::new(*at, size(px(12.), px(12.)));
                let still = TransformationMatrix::unit();
                let _ = window.paint_svg(bounds, icon.path(), None, still, c.muted, cx);
            }
        });

        let (state, hitbox) = (self.0.clone(), drawn.hitbox.clone());
        let (gutter, was_over) = (drawn.gutter.clone(), drawn.gutter.is_hovered(window));
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            // (The fold marks come and go.)
            if gutter.is_hovered(window) != was_over {
                window.refresh();
            }
            state.update(cx, |s, cx| {
                if s.dragging.is_some() {
                    return s.drag_to(ev, window, cx);
                }
                let over = hitbox.is_hovered(window).then_some(ev.position);
                s.hover(over, window, cx);
            });
        });
        let state = self.0.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && state.read(cx).dragging.is_some() {
                state.update(cx, |s, _| s.dragging = None);
            }
        });
        let (state, hitbox) = (self.0.clone(), drawn.hitbox.clone());
        window.on_mouse_event(move |ev: &ScrollWheelEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                return;
            }
            let scroll = state.read(cx).scroll.clone();
            let was = scroll.scrolled();
            scroll.set(was - ev.delta.pixel_delta(row_h), scroll.most());
            // (At its end, the page it is on scrolls.)
            if scroll.scrolled() != was {
                state.update(cx, |_, cx| cx.notify());
                cx.stop_propagation();
            }
        });
    }
}
