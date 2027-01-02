//! Draws the text of a box, with its selection and caret, and finds what is
//! under the pointer.

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, IntoElement,
    LayoutId, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollWheelEvent, SharedString, Size,
    Style, TextAlign, TextRun, TextStyle, UnderlineStyle, Window, WrappedLine, fill, point, px,
    relative, size,
};

use super::InputState;
use crate::ui::look::look;

const CARET: Pixels = px(1.5);

/// The text as it was last drawn.
#[derive(Default)]
pub(super) struct Drawn {
    lines: Vec<Line>,
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
    height: Pixels,
    align: TextAlign,
}

struct Line {
    /// Its first byte, in what is shown.
    start: usize,
    top: Pixels,
    text: WrappedLine,
}

impl Line {
    /// Where its byte `ix` is. Where a row was broken is the next one's start
    /// (GPUI says the end of the one before).
    fn place(&self, ix: usize, row: Pixels) -> Point<Pixels> {
        let at = |ix| self.text.position_for_index(ix, row).unwrap_or_default();
        let here = at(ix);
        let next = self.text.text[ix..].chars().next().map(char::len_utf8);
        match next.map(|len| at(ix + len)) {
            Some(next) if next.y > here.y => point(px(0.), next.y),
            _ => here,
        }
    }

    /// How far a line that isn't full is from the left edge.
    fn indent(&self, align: TextAlign, width: Pixels) -> Pixels {
        // (Wrapped text is only ever drawn from the left.)
        let free = (width - self.text.width()).max(px(0.));
        match align {
            TextAlign::Left => px(0.),
            TextAlign::Center => free / 2.,
            TextAlign::Right => free,
        }
    }
}

impl Drawn {
    fn new(
        shown: &SharedString,
        runs: &[TextRun],
        style: &TextStyle,
        line_height: Pixels,
        wrap: Option<Pixels>,
        window: &Window,
    ) -> Self {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let (mut lines, mut start, mut top) = (Vec::new(), 0, px(0.));
        for part in shown.split('\n') {
            let text: SharedString = part.trim_end_matches('\r').to_string().into();
            let runs = runs_in(runs, start..start + text.len());
            let shaped = window
                .text_system()
                .shape_text(text, font_size, &runs, wrap, None);
            if let Some(text) = shaped.ok().and_then(|l| l.into_iter().next()) {
                let height = text.size(line_height).height;
                lines.push(Line { start, top, text });
                top += height;
            }
            start += part.len() + 1;
        }
        Self {
            lines,
            bounds: Bounds::default(),
            line_height,
            height: top,
            align: style.text_align,
        }
    }

    pub fn height(&self) -> Pixels {
        self.height
    }

    /// Where `at` is, from the top left of the text.
    pub fn place(&self, at: usize) -> Point<Pixels> {
        let Some(line) = self.lines.iter().rev().find(|l| l.start <= at) else {
            return Point::default();
        };
        let ix = (at - line.start).min(line.text.len());
        let p = line.place(ix, self.line_height);
        let indent = line.indent(self.align, self.bounds.size.width);
        point(p.x + indent, p.y + line.top)
    }

    /// What is nearest to `p`, from the top left of the text.
    pub fn nearest(&self, p: Point<Pixels>) -> usize {
        if p.y < px(0.) {
            return 0;
        }
        let Some(line) = self.lines.iter().rev().find(|l| l.top <= p.y) else {
            return 0;
        };
        let last_row = line.text.size(self.line_height).height - self.line_height;
        let row = ((p.y - line.top) / self.line_height).floor() * self.line_height;
        // (Below everything is the last row: the end of the text when it is
        // far enough to the right, as elsewhere.)
        let y = row.min(last_row) + self.line_height / 2.;
        let x = (p.x - line.indent(self.align, self.bounds.size.width)).max(px(0.));
        let found = line
            .text
            .closest_index_for_position(point(x, y), self.line_height);
        let mut ix = found.unwrap_or_else(|ix| ix);
        // Where a row was broken is the start of the next one: stay on this.
        if ix > 0 && line.place(ix, self.line_height).y > y {
            ix = line.text.text[..ix]
                .char_indices()
                .next_back()
                .map_or(0, |c| c.0);
        }
        line.start + ix
    }

    /// The rectangles behind `range`, one a row.
    fn rows(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut rows = Vec::new();
        for line in &self.lines {
            let end = line.start + line.text.len();
            if range.end < line.start || range.start > end || range.is_empty() {
                continue;
            }
            let (from, to) = (range.start.max(line.start), range.end.min(end));
            let (a, b) = (self.place(from), self.place(to));
            let width = line.text.width() + line.indent(self.align, self.bounds.size.width);
            // The line's end is in it too: show that, also on an empty line.
            let past = if range.end > end { px(4.) } else { px(0.) };
            let mut y = a.y;
            while y <= b.y {
                let left = if y == a.y { a.x } else { px(0.) };
                let right = if y == b.y { b.x + past } else { width };
                rows.push(Bounds::new(
                    point(left, y),
                    size((right - left).max(px(0.)), self.line_height),
                ));
                y += self.line_height;
            }
        }
        rows
    }
}

/// The parts of `runs` over `range`, in order and as long as it.
fn runs_in(runs: &[TextRun], range: Range<usize>) -> Vec<TextRun> {
    let mut at = 0;
    let mut out = Vec::new();
    for run in runs {
        let over = at.max(range.start)..(at + run.len).min(range.end);
        at += run.len;
        if over.start < over.end {
            out.push(TextRun {
                len: over.end - over.start,
                ..run.clone()
            });
        }
    }
    out
}

pub(super) struct Area {
    pub state: Entity<InputState>,
    pub muted: Hsla,
}

impl Area {
    /// What is shown, and how: the text, dots for a secret, or the hint.
    fn shown(&self, style: &TextStyle, cx: &App) -> (SharedString, Vec<TextRun>) {
        let s = self.state.read(cx);
        let text = s.shown();
        let hint = text.is_empty();
        let text = if hint { s.placeholder.clone() } else { text };
        let color = if hint { self.muted } else { style.color };
        let run = |len: usize, composing: bool| TextRun {
            len,
            font: style.font(),
            color,
            background_color: None,
            underline: composing.then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: None,
        };
        let runs = match s.edit.marked().filter(|_| !hint) {
            Some(marked) => {
                let (a, b) = (s.to_shown(marked.start), s.to_shown(marked.end));
                vec![run(a, false), run(b - a, true), run(text.len() - b, false)]
            }
            None => vec![run(text.len(), false)],
        };
        (text, runs)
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
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let line_height = window.line_height();
        let Some((least, most)) = self.state.read(cx).rows else {
            style.size.height = line_height.into();
            return (window.request_layout(style, [], cx), ());
        };
        // As tall as its text, within limits. How tall that is depends on
        // how wide it turns out to be.
        let text_style = window.text_style();
        let (text, runs) = self.shown(&text_style, cx);
        let id = window.request_measured_layout(style, move |known, free, window, _| {
            let width = known.width.or(match free.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let drawn = Drawn::new(&text, &runs, &text_style, line_height, width, window);
            let height = drawn
                .height
                .clamp(line_height * least as f32, line_height * most as f32);
            Size {
                width: width.unwrap_or_default(),
                height,
            }
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let style = window.text_style();
        let (text, runs) = self.shown(&style, cx);
        let several = self.state.read(cx).rows.is_some();
        let wrap = several.then_some(bounds.size.width);
        let mut drawn = Drawn::new(&text, &runs, &style, window.line_height(), wrap, window);
        drawn.bounds = bounds;
        self.state.update(cx, |s, _| {
            let caret = drawn.place(s.to_shown(s.edit.head()));
            let widest = drawn.lines.iter().map(|l| l.text.width());
            let widest = widest.fold(px(0.), Pixels::max) + CARET;
            let room = size(
                if several {
                    px(0.)
                } else {
                    (widest - bounds.size.width).max(px(0.))
                },
                (drawn.height - bounds.size.height).max(px(0.)),
            );
            let mut at = s.scroll;
            if std::mem::take(&mut s.show_caret) {
                at.x = at.x.clamp(
                    (caret.x + CARET - bounds.size.width).min(caret.x),
                    caret.x.max(px(0.)),
                );
                at.y = at.y.clamp(
                    (caret.y + drawn.line_height - bounds.size.height).min(caret.y),
                    caret.y,
                );
            }
            s.scroll = point(
                at.x.clamp(px(0.), room.width),
                at.y.clamp(px(0.), room.height),
            );
            s.drawn = drawn;
        });
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let c = look(cx);
        let focus = self.state.read(cx).focus.clone();
        let focused = focus.is_focused(window);
        if focused && !self.state.read(cx).disabled {
            let handler = ElementInputHandler::new(bounds, self.state.clone());
            window.handle_input(&focus, handler, cx);
        }

        // (Taken out while it draws: drawing needs the context too.)
        let drawn = self.state.update(cx, |s, _| std::mem::take(&mut s.drawn));
        let s = self.state.read(cx);
        let origin = bounds.origin - s.scroll;
        let selection = s.edit.selection();
        let selection = s.to_shown(selection.start)..s.to_shown(selection.end);
        let caret = drawn.place(s.to_shown(s.edit.head()));
        let hint = s.edit.text().is_empty();
        let blinks = s.caret_on && focused && window.is_window_active() && !s.disabled;
        // The caret at the very end of a full line is still to be seen.
        let clip = Bounds::new(
            bounds.origin,
            size(bounds.size.width + CARET, bounds.size.height),
        );
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            if !hint {
                let color = if focused {
                    c.selection
                } else {
                    c.selection.opacity(0.5)
                };
                for row in drawn.rows(&selection) {
                    window.paint_quad(fill(Bounds::new(origin + row.origin, row.size), color));
                }
            }
            for line in &drawn.lines {
                let height = line.text.size(drawn.line_height).height;
                let top = origin.y + line.top;
                if top > bounds.bottom() || top + height < bounds.top() {
                    continue;
                }
                let left = origin.x + line.indent(drawn.align, bounds.size.width);
                let _ = line.text.paint(
                    point(left, top),
                    drawn.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            if blinks && selection.is_empty() {
                let at = if hint {
                    point(drawn.hint_caret(), px(0.))
                } else {
                    caret
                };
                // As tall as the letters, not as the space between lines.
                let trim = drawn.line_height * 0.1;
                window.paint_quad(fill(
                    Bounds::new(
                        origin + at + point(px(0.), trim),
                        size(CARET, drawn.line_height - trim * 2.),
                    ),
                    c.caret,
                ));
            }
        });
        self.state.update(cx, |s, _| s.drawn = drawn);

        let state = self.state.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && state.read(cx).dragging.is_some() {
                state.update(cx, |s, cx| s.drag_to(ev, cx));
            }
        });
        let state = self.state.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && state.read(cx).dragging.is_some() {
                state.update(cx, |s, _| s.dragging = None);
            }
        });
        let (state, hitbox) = (self.state.clone(), hitbox.clone());
        window.on_mouse_event(move |ev: &ScrollWheelEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                return;
            }
            let moved = state.update(cx, |s, cx| {
                let by = ev.delta.pixel_delta(s.drawn.line_height);
                let room = s.drawn.height - s.drawn.bounds.size.height;
                let y = (s.scroll.y - by.y).clamp(px(0.), room.max(px(0.)));
                let moved = s.rows.is_some() && y != s.scroll.y;
                if moved {
                    s.scroll.y = y;
                    cx.notify();
                }
                moved
            });
            // (At its end, the page it is on scrolls.)
            if moved {
                cx.stop_propagation();
            }
        });
    }
}

impl Drawn {
    /// Where the caret is before a hint: where typing will begin.
    fn hint_caret(&self) -> Pixels {
        match self.align {
            TextAlign::Left => px(0.),
            TextAlign::Center => self.bounds.size.width / 2.,
            TextAlign::Right => self.bounds.size.width - CARET,
        }
    }
}
