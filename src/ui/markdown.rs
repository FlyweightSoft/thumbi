//! Formatted text: Markdown, as agents and GitHub write it. It can be
//! selected and copied, and text that grows at its end can fade in.

mod parse;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, Entity, FocusHandle,
    FontStyle, FontWeight, HighlightStyle, Hitbox, HitboxBehavior, Hsla, KeyBinding, ListAlignment,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    SharedString, StrikethroughStyle, StyledText, Task, TextLayout, UnderlineStyle, Window, canvas,
    div, fill, list, point, px, relative, size, svg,
};
use unicode_segmentation::UnicodeSegmentation as _;

use self::parse::{Align, Block, Doc, Leaf};
use super::code;
use super::look::{Copy, Look, SelectAll, check_icon, look};
use super::theme::ActiveTheme as _;

const CONTEXT: &str = "ThumbiText";
/// How long new text takes to fade in.
const FADE: Duration = Duration::from_millis(350);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-c", Copy, Some(CONTEXT)),
        KeyBinding::new("secondary-a", SelectAll, Some(CONTEXT)),
    ]);
}

/// Which text of the document, and where in it.
type Spot = (usize, usize);

/// A text and what is selected in it.
pub struct Markdown {
    doc: Doc,
    /// It grew since it was read.
    grew: Option<Instant>,
    /// For each block: how many texts, and how many bytes, come before.
    starts: Vec<Spot>,
    /// How long it is as shown, in bytes.
    len: usize,
    /// What came last: from where on, and when.
    fresh: Vec<(usize, Instant)>,
    /// Where the selection was started and where it is now.
    selected: Option<(Spot, Spot)>,
    dragging: bool,
    focus: FocusHandle,
    /// Its blocks, when it scrolls by itself.
    list: ListState,
    _reading: Option<Task<()>>,
}

impl Markdown {
    pub fn new(text: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            doc: Doc::default(),
            grew: None,
            starts: Vec::new(),
            len: 0,
            fresh: Vec::new(),
            selected: None,
            dragging: false,
            focus: cx.focus_handle(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            _reading: None,
        };
        this.push_str(&text.into(), cx);
        this
    }

    /// A file, which may be long: it shows once it is read.
    pub fn open(text: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let text = text.into();
        let read = cx.background_spawn(async move { Doc::of(text) });
        let mut this = Self::new("", cx);
        this._reading = Some(cx.spawn(async move |this, cx| {
            let doc = read.await;
            let _ = this.update(cx, |this, cx| {
                this.doc = doc;
                this.measure(None);
                cx.notify();
            });
        }));
        this
    }

    /// More of it came.
    pub fn push_str(&mut self, more: &str, cx: &mut Context<Self>) {
        if !more.is_empty() {
            self.doc.push(more);
            self.grew = Some(cx.background_executor().now());
            cx.notify();
        }
    }

    /// Show another text, if it is another.
    fn set(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.doc.source() != text {
            self.doc = Doc::default();
            self.selected = None;
            self.push_str(text, cx);
        }
    }

    /// Read what came since. (As late as this: once for many pieces.)
    fn read(&mut self) {
        if let Some(when) = self.grew.take() {
            self.doc.read();
            self.measure(Some(when));
        }
    }

    fn measure(&mut self, when: Option<Instant>) {
        let (mut texts, mut len) = (0, 0);
        self.starts.clear();
        for block in &self.doc.blocks {
            self.starts.push((texts, len));
            block.leaves("", &mut |_, leaf| {
                texts += 1;
                len += leaf.text.len();
            });
        }
        if let Some(when) = when.filter(|_| len > self.len) {
            self.fresh.push((self.len, when));
        }
        self.len = len;
        self.list.reset(self.doc.blocks.len());
    }

    /// Every text, with what goes before it when copied.
    fn leaves(&self) -> Vec<(String, &Leaf)> {
        let mut leaves = Vec::new();
        for block in &self.doc.blocks {
            block.leaves("\n\n", &mut |between, leaf| leaves.push((between, leaf)));
        }
        leaves
    }

    /// From the first to the last, if anything is selected.
    fn selection(&self) -> Option<(Spot, Spot)> {
        let (a, b) = self.selected?;
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    fn selected_text(&self) -> Option<String> {
        let (from, to) = self.selection()?;
        let mut text = String::new();
        for (ix, (between, leaf)) in self.leaves().into_iter().enumerate() {
            let Some(range) = selected_in(ix, &leaf.text, (from, to)) else {
                continue;
            };
            // (Of the first, its list mark only if it is all there.)
            match ix == from.0 {
                true if range.start == 0 => text.push_str(between.trim_start_matches('\n')),
                true => {}
                false => text.push_str(&between),
            }
            text.push_str(&leaf.text[range]);
        }
        Some(text)
    }

    fn select_all(&mut self) {
        let end = self.leaves().last().map(|(_, leaf)| leaf.text.len());
        let texts = self.leaves().len();
        self.selected = end.map(|end| ((0, 0), (texts - 1, end)));
    }

    fn press(&mut self, at: Spot, ev: &MouseDownEvent) {
        let text = self.leaves().get(at.0).map(|(_, leaf)| leaf.text.clone());
        let text = text.unwrap_or_default();
        self.selected = Some(match ev.click_count {
            1 if ev.modifiers.shift && self.selected.is_some() => {
                (self.selected.map_or(at, |(from, _)| from), at)
            }
            1 => (at, at),
            2 => {
                let word = word(&text, at.1);
                ((at.0, word.start), (at.0, word.end))
            }
            _ => ((at.0, 0), (at.0, text.len())),
        });
        self.dragging = true;
    }

    fn link(&self, at: Spot) -> Option<Arc<str>> {
        let leaves = self.leaves();
        let mut spans = leaves.get(at.0)?.1.spans.iter();
        spans
            .find(|(range, _)| range.contains(&at.1))?
            .1
            .link
            .clone()
    }
}

/// What of text `ix` is selected.
fn selected_in(ix: usize, text: &str, (from, to): (Spot, Spot)) -> Option<Range<usize>> {
    if ix < from.0 || ix > to.0 {
        return None;
    }
    // (The text may have changed since.)
    let fit = |at: usize| text.floor_char_boundary(at);
    let start = if ix == from.0 { fit(from.1) } else { 0 };
    let end = if ix == to.0 { fit(to.1) } else { text.len() };
    Some(start..end.max(start))
}

fn word(text: &str, at: usize) -> Range<usize> {
    text.split_word_bound_indices()
        .map(|(ix, part)| ix..ix + part.len())
        .rfind(|part| part.start <= at)
        .unwrap_or(0..0)
}

/// Where this part of the text is, one for each line it is on: a little
/// lower than the line, so that two never touch.
fn stretches(layout: &TextLayout, text: &str, part: Range<usize>) -> Vec<Bounds<Pixels>> {
    let (from, high) = (part.start, layout.line_height());
    let (inset, mut letter) = (high * 0.1, high * 0.4);
    let mut found: Vec<Bounds<Pixels>> = Vec::new();
    for (ix, c) in text[part].char_indices() {
        let at = from + ix;
        let Some(start) = layout.position_for_index(at) else {
            continue;
        };
        let end = layout.position_for_index(at + c.len_utf8());
        let end = end.filter(|end| end.y == start.y && end.x >= start.x);
        // (The last one of a line: code is as wide everywhere.)
        let wide = end.map_or(letter, |end| end.x - start.x);
        letter = wide;
        let top = start.y + inset;
        match found.last_mut().filter(|last| last.top() == top) {
            Some(last) => last.size.width = start.x + wide - last.left(),
            None => found.push(Bounds {
                origin: point(start.x, top),
                size: size(wide, high - inset * 2.),
            }),
        }
    }
    found
}

type CodeAction = Rc<dyn Fn(Option<&str>, &str) -> Option<AnyElement>>;

/// Draws a [`Markdown`].
#[derive(IntoElement)]
pub struct MarkdownText {
    state: Entity<Markdown>,
    fade: bool,
    scroll: Option<(Pixels, Pixels)>,
    code_action: Option<CodeAction>,
}

/// Formatted text that is known where it is drawn.
#[derive(IntoElement)]
pub struct Formatted {
    id: ElementId,
    text: String,
}

pub fn markdown(id: impl Into<ElementId>, text: impl Into<String>) -> Formatted {
    Formatted {
        id: id.into(),
        text: text.into(),
    }
}

impl RenderOnce for Formatted {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id, cx, |_, cx| Markdown::new("", cx));
        state.update(cx, |state, cx| state.set(&self.text, cx));
        MarkdownText::new(&state)
    }
}

impl MarkdownText {
    pub fn new(state: &Entity<Markdown>) -> Self {
        Self {
            state: state.clone(),
            fade: false,
            scroll: None,
            code_action: None,
        }
    }

    /// What comes last fades in.
    pub fn fade(mut self) -> Self {
        self.fade = true;
        self
    }

    /// Fill what it is in and scroll there, with this much room at the
    /// sides and at both ends. Only what is in sight is laid out.
    pub fn scroll(mut self, x: Pixels, y: Pixels) -> Self {
        self.scroll = Some((x, y));
        self
    }

    /// A button in the corner of code, given its language and the code.
    pub fn code_action(
        mut self,
        button: impl Fn(Option<&str>, &str) -> Option<AnyElement> + 'static,
    ) -> Self {
        self.code_action = Some(Rc::new(button));
        self
    }
}

impl RenderOnce for MarkdownText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let fade = self.fade;
        let fresh = self.state.update(cx, |state, _| {
            state.read();
            let age = |when: Instant| now.saturating_duration_since(when);
            state.fresh.retain(|(_, when)| fade && age(*when) < FADE);
            let part = |when| age(when).as_secs_f32() / FADE.as_secs_f32();
            let fresh = state.fresh.iter().map(|(from, when)| (*from, part(*when)));
            fresh.collect::<Vec<_>>()
        });
        if !fresh.is_empty() {
            window.request_animation_frame();
        }
        let state = self.state.read(cx);
        let focus = state.focus.clone();
        let blocks = state.doc.blocks.clone();
        let starts = state.starts.clone();
        let list_state = state.list.clone();
        let draw = Draw {
            size: window.text_style().font_size.to_pixels(window.rem_size()),
            look: look(cx),
            link: cx.theme().link,
            theme: cx.theme().clone(),
            mono: crate::settings::editor_font(),
            selected: state.selection().filter(|_| focus.is_focused(window)),
            fresh,
            places: Places::default(),
            code_action: self.code_action,
        };
        let gap = draw.size * 0.7;
        let places = draw.places.clone();
        let (copied, all) = (self.state.clone(), self.state.clone());
        let body = div()
            .relative()
            .w_full()
            .key_context(CONTEXT)
            .track_focus(&focus)
            .on_action(
                move |_: &Copy, _, cx| match copied.read(cx).selected_text() {
                    Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                    None => cx.propagate(),
                },
            )
            .on_action(move |_: &SelectAll, window, cx| {
                all.update(cx, |state, _| state.select_all());
                window.refresh();
            })
            // (First, so that buttons on it come before it.)
            .child(mouse(self.state, places));
        match self.scroll {
            None => body
                .flex()
                .flex_col()
                .gap(gap)
                .children((blocks.iter().zip(starts)).map(|(block, at)| draw.block(block, at))),
            Some((x, y)) => {
                let row = move |ix: usize, _: &mut Window, _: &mut App| {
                    let Some((block, at)) = blocks.get(ix).zip(starts.get(ix)) else {
                        return div().into_any_element();
                    };
                    let row = div().w_full().px(x).pb(gap);
                    row.child(draw.block(block, *at)).into_any_element()
                };
                body.size_full()
                    .child(list(list_state, row).size_full().py(y))
            }
        }
    }
}

/// Where the texts that were drawn are.
#[derive(Clone, Default)]
struct Places(Rc<RefCell<Vec<(usize, TextLayout)>>>);

impl Places {
    /// Of the nearest text, the place the pointer is at; and whether it is
    /// right on a letter.
    fn at(&self, mouse: Point<Pixels>) -> Option<(Spot, bool)> {
        let away = |from: Pixels, to: Pixels, at: Pixels| (from - at).max(at - to).max(px(0.));
        let places = self.0.borrow();
        let (ix, layout) = places.iter().min_by_key(|(_, layout)| {
            let b = layout.bounds();
            let y = away(b.top(), b.bottom(), mouse.y);
            (y, away(b.left(), b.right(), mouse.x))
        })?;
        Some(match layout.index_for_position(mouse) {
            Ok(at) => ((*ix, at), layout.bounds().contains(&mouse)),
            Err(at) => ((*ix, at), false),
        })
    }
}

/// Selecting with the mouse, and the links.
fn mouse(state: Entity<Markdown>, places: Places) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox: Hitbox, window, cx| {
            let link = {
                let places = places.clone();
                move |mouse, state: &Markdown| {
                    let (at, on) = places.at(mouse)?;
                    state.link(at).filter(|_| on)
                }
            };
            let over = hitbox.is_hovered(window);
            let on_link = over && link(window.mouse_position(), state.read(cx)).is_some();
            window.set_cursor_style(
                match on_link {
                    true => CursorStyle::PointingHand,
                    false => CursorStyle::IBeam,
                },
                &hitbox,
            );
            window.on_mouse_event({
                let (state, places, hitbox) = (state.clone(), places.clone(), hitbox.clone());
                move |ev: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble()
                        || ev.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    if let Some((at, _)) = places.at(ev.position) {
                        state.update(cx, |state, _| state.press(at, ev));
                        let focus = state.read(cx).focus.clone();
                        window.focus(&focus, cx);
                        // (Or what it is in would take the focus.)
                        window.prevent_default();
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event({
                let (state, places, link) = (state.clone(), places.clone(), link.clone());
                let hitbox = hitbox.clone();
                move |ev: &MouseMoveEvent, phase, window, cx| {
                    if !phase.bubble() {
                        return;
                    }
                    if state.read(cx).dragging {
                        let to = places.at(ev.position).map(|(at, _)| at);
                        state.update(cx, |state, _| {
                            if let Some(((_, head), to)) = state.selected.as_mut().zip(to) {
                                *head = to;
                            }
                        });
                        window.refresh();
                    } else if hitbox.is_hovered(window)
                        && link(ev.position, state.read(cx)).is_some() != on_link
                    {
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if !phase.capture() || !state.read(cx).dragging {
                    return;
                }
                state.update(cx, |state, _| state.dragging = false);
                let state = state.read(cx);
                let url = link(ev.position, state).filter(|_| state.selection().is_none());
                // Anyone may have written it: only what a browser or a mail
                // program opens.
                if let Some(url) = url
                    && ["https://", "http://", "mailto:"]
                        .iter()
                        .any(|scheme| url.starts_with(scheme))
                {
                    cx.open_url(&url);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

struct Draw {
    size: Pixels,
    look: Look,
    link: Hsla,
    theme: super::theme::Theme,
    mono: SharedString,
    selected: Option<(Spot, Spot)>,
    /// From where on, and how much of the fading is done.
    fresh: Vec<(usize, f32)>,
    places: Places,
    code_action: Option<CodeAction>,
}

impl Draw {
    /// `at`: how many texts, and how many bytes, come before it.
    fn block(&self, block: &Block, at: Spot) -> AnyElement {
        let mut at = at;
        self.next(block, &mut at)
    }

    fn many(&self, blocks: &[Block], at: &mut Spot, gap: Pixels) -> AnyElement {
        let blocks: Vec<_> = blocks.iter().map(|block| self.next(block, at)).collect();
        let column = div().flex_1().min_w_0().flex().flex_col().gap(gap);
        column.children(blocks).into_any_element()
    }

    fn next(&self, block: &Block, at: &mut Spot) -> AnyElement {
        let c = self.look;
        match block {
            Block::Text(leaf) => self.leaf(leaf, None, at),
            Block::Heading(depth, leaf) => {
                let scale = match depth {
                    1 => 2.,
                    2 => 1.5,
                    3 => 1.25,
                    4 => 1.1,
                    _ => 1.,
                };
                div()
                    .text_size(self.size * scale)
                    .line_height(relative(1.3))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.leaf(leaf, None, at))
                    .into_any_element()
            }
            Block::Code { lang, code } => {
                let action = self.code_action.as_ref();
                let action = action.and_then(|button| button(lang.as_deref(), &code.text));
                div()
                    .id(("code", at.0))
                    .relative()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(crate::theme::RADIUS_MD)
                    .bg(c.muted.opacity(0.08))
                    .font_family(self.mono.clone())
                    .child(self.leaf(code, Some(lang.as_deref().unwrap_or_default()), at))
                    .children(action.map(|button| {
                        let corner = div().absolute().top(px(4.)).right(px(4.));
                        corner.occlude().child(button)
                    }))
                    .into_any_element()
            }
            Block::Quote(blocks) => div()
                .pl(px(12.))
                .border_l_2()
                .border_color(c.border)
                .text_color(c.muted)
                .flex()
                .child(self.many(blocks, at, self.size * 0.5))
                .into_any_element(),
            Block::Rule => div()
                .my(px(4.))
                .h(px(1.))
                .w_full()
                .bg(c.border)
                .into_any_element(),
            Block::List { from, items } => {
                let rows = items.iter().enumerate().map(|(ix, item)| {
                    let mark = match (item.done, from) {
                        (Some(done), _) => self.box_to_tick(done),
                        (None, Some(from)) => {
                            format!("{}.", *from as usize + ix).into_any_element()
                        }
                        (None, None) => "•".into_any_element(),
                    };
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(div().flex_none().min_w(px(8.)).child(mark))
                        .child(self.many(&item.blocks, at, px(2.)))
                });
                let rows: Vec<_> = rows.collect();
                let list = div().flex().flex_col().gap(px(2.));
                list.children(rows).into_any_element()
            }
            Block::Table { align, rows } => self.table(align, rows, at),
        }
    }

    /// As high as a line.
    fn box_to_tick(&self, done: bool) -> AnyElement {
        let c = self.look;
        let square = div()
            .size(px(13.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .border_1()
            .border_color(if done { c.accent } else { c.muted })
            .when(done, |d| {
                let check = svg().path(check_icon()).size(px(10.));
                d.bg(c.accent).child(check.text_color(c.on_accent))
            });
        // (The space gives it the height.)
        div()
            .flex()
            .items_center()
            .child(square)
            .child("\u{200b}")
            .into_any_element()
    }

    fn table(&self, align: &[Align], rows: &[Vec<Leaf>], at: &mut Spot) -> AnyElement {
        let c = self.look;
        // As wide as what is in them asks for, within reason.
        let wide = |column: usize| {
            let cells = rows.iter().filter_map(|row| row.get(column));
            let letters = cells.map(|leaf| leaf.text.chars().count()).max();
            letters.unwrap_or(0).clamp(3, 40) as f32 + 3.
        };
        let widths: Vec<f32> = (0..align.len()).map(wide).collect();
        let total: f32 = widths.iter().sum();
        let least: f32 = widths.iter().map(|w| w.min(16.)).sum();
        let id = ("table", at.0);
        let drawn: Vec<_> = (rows.iter().enumerate())
            .map(|(ix, row)| {
                let cells: Vec<_> = (row.iter().zip(align).zip(&widths).enumerate())
                    .map(|(column, ((leaf, align), width))| {
                        div()
                            .w(relative(width / total))
                            .px(px(8.))
                            .py(px(4.))
                            .when(column > 0, |d| d.border_l_1().border_color(c.border))
                            .map(|d| match align {
                                Align::Left => d,
                                // (Not as the text's own alignment: GPUI
                                // draws no backgrounds then.)
                                Align::Center => d.flex().justify_center(),
                                Align::Right => d.flex().justify_end(),
                            })
                            .child(self.leaf(leaf, None, at))
                    })
                    .collect();
                div()
                    .flex()
                    .when(ix > 0, |d| d.border_t_1().border_color(c.border))
                    .when(ix == 0, |d| {
                        d.bg(c.muted.opacity(0.08)).font_weight(FontWeight::MEDIUM)
                    })
                    .children(cells)
            })
            .collect();
        div()
            .id(id)
            .w_full()
            .overflow_x_scroll()
            .rounded(crate::theme::RADIUS_MD)
            .border_1()
            .border_color(c.border)
            .child(
                div()
                    .w_full()
                    .min_w(self.size * 0.55 * least)
                    .flex()
                    .flex_col()
                    .children(drawn),
            )
            .into_any_element()
    }

    /// `lang`: it is code.
    fn leaf(&self, leaf: &Leaf, lang: Option<&str>, at: &mut Spot) -> AnyElement {
        let (ix, from) = *at;
        *at = (ix + 1, from + leaf.text.len());
        let kinds = lang.map(|lang| code::kinds(lang, &leaf.text));
        let parts = self.parts(leaf, &kinds.unwrap_or_default(), ix, from);
        let mono = leaf.spans.iter().filter(|(_, style)| style.code);
        let mono = mono.map(|(range, _)| (range.clone(), self.mono.clone()));
        let text = StyledText::new(leaf.text.clone())
            .with_highlights(parts)
            .with_font_family_overrides(mono.collect::<Vec<_>>());
        let (layout, places) = (text.layout().clone(), self.places.clone());
        let codes: Vec<_> = (leaf.spans.iter())
            .filter(|(_, style)| style.code)
            .map(|(range, _)| range.clone())
            .collect();
        let (shown, chip) = (leaf.text.clone(), self.look.muted.opacity(0.14));
        div()
            .min_w_0()
            // (Comes first, to draw under the text. Only what is drawn has
            // a place; being laid out is not enough.)
            .child(
                canvas(
                    move |_, _, _| {
                        places.0.borrow_mut().push((ix, layout.clone()));
                        layout
                    },
                    move |_, layout, window, _| {
                        for range in codes {
                            for bounds in stretches(&layout, &shown, range) {
                                window.paint_quad(fill(bounds, chip).corner_radii(px(4.)));
                            }
                        }
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(text)
            .into_any_element()
    }

    /// The text cut where its look changes.
    fn parts(
        &self,
        leaf: &Leaf,
        kinds: &[(Range<usize>, code::Kind)],
        ix: usize,
        from: usize,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let text = &leaf.text;
        let selected = self.selected.and_then(|s| selected_in(ix, text, s));
        let mut cuts = vec![0, text.len()];
        cuts.extend(leaf.spans.iter().flat_map(|(r, _)| [r.start, r.end]));
        cuts.extend(kinds.iter().flat_map(|(r, _)| [r.start, r.end]));
        cuts.extend(selected.iter().flat_map(|r| [r.start, r.end]));
        cuts.extend(self.fresh.iter().filter_map(|(at, _)| {
            let at = at.checked_sub(from).filter(|at| *at < text.len())?;
            Some(text.floor_char_boundary(at))
        }));
        cuts.sort_unstable();
        cuts.dedup();
        let (mut spans, mut kinds) = (leaf.spans.iter().peekable(), kinds.iter().peekable());
        let mut parts = Vec::new();
        for cut in cuts.windows(2) {
            let part = cut[0]..cut[1];
            while spans.next_if(|(r, _)| r.end <= part.start).is_some() {}
            while kinds.next_if(|(r, _)| r.end <= part.start).is_some() {}
            let mut look = HighlightStyle::default();
            if let Some((_, style)) = spans.peek().filter(|(r, _)| r.start <= part.start) {
                let line = UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                };
                look.font_weight = style.bold.then_some(FontWeight::BOLD);
                look.font_style = style.italic.then_some(FontStyle::Italic);
                look.strikethrough = style.struck.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    ..Default::default()
                });
                look.color = style.link.is_some().then_some(self.link);
                look.underline = style.link.is_some().then_some(line);
            }
            if let Some((_, kind)) = kinds.peek().filter(|(r, _)| r.start <= part.start) {
                look.color = Some(kind.color(&self.theme));
            }
            if selected.as_ref().is_some_and(|r| r.contains(&part.start)) {
                look.background_color = Some(self.look.selection);
            }
            let fresh = self.fresh.iter().rfind(|(at, _)| *at <= from + part.start);
            look.fade_out = fresh.map(|(_, done)| 0.8 * (1. - done));
            // (The plain ones too: another font needs a part of its own.)
            parts.push((part, look));
        }
        parts
    }
}

#[cfg(test)]
mod tests;
