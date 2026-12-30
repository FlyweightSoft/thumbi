//! The diagram tab: a schema's tables as cards on a canvas that pans and
//! zooms, tables of one name prefix gathered in a circle of their own
//! colour, and the links between them. ([`crate::erd`] reads the schema and
//! says where things go.)

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Icon, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::drivers::Db;
use crate::erd::{self, Circle, Curve, Group, Model, Rect};
use crate::tool_window::SubscribeHere as _;
use crate::ui::zrem;

const CARD_W: f32 = 236.;
const HEAD_H: f32 = 34.;
const ROW_H: f32 = 22.;
const FOOT: f32 = 10.;
const ZOOM: (f32, f32) = (0.06, 2.5);
/// Below this a card is only its name.
const NAMES_BELOW: f32 = 0.42;
/// Schemas up to this many tables open with every column shown.
const SMALL: usize = 14;

/// One per group, in order, so that neighbours never share one by chance.
const COLORS: [u32; 10] = [
    0x4F7CF7, 0xF97316, 0x10B981, 0xEC4899, 0x8B5CF6, 0xEAB308, 0x06B6D4, 0xEF4444, 0x84CC16,
    0xA16207,
];
const NO_GROUP: u32 = 0x7C8798;

/// How much of a table its card shows.
#[derive(Clone, Copy, PartialEq)]
enum Detail {
    Names,
    Keys,
    All,
}

/// What the app does for the diagram.
pub enum ErdEvent {
    Open {
        schema: String,
        table: String,
        structure: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Held {
    Canvas,
    Card(usize),
    Group(usize),
    Map,
}

struct Drag {
    held: Held,
    last: Point<Pixels>,
    moved: bool,
}

/// The view on its way from one place to another.
struct Flight {
    from: (f32, f32, f32),
    to: (f32, f32, f32),
    since: Instant,
}

pub struct ErdView {
    db: Db,
    pub schema: String,
    model: Model,
    loading: bool,
    error: Option<String>,
    groups: Vec<Group>,
    group_of: Vec<Option<usize>>,
    at: Vec<Rect>,
    circles: Vec<Circle>,
    detail: Detail,
    grouped: bool,
    /// Links nothing but a column's name says.
    guessed: bool,
    /// The diagram's origin on the canvas, and how large it is drawn.
    pan: (f32, f32),
    zoom: f32,
    area: Rc<Cell<Bounds<Pixels>>>,
    /// Show all of it once it is laid out and the canvas has a size.
    fit: bool,
    flight: Option<Flight>,
    drag: Option<Drag>,
    hover: Option<usize>,
    selected: Option<usize>,
    /// When the selected table's links lit up.
    lit: Instant,
    find: Entity<InputState>,
    focus: FocusHandle,
    /// Tells a load or layout that something newer took its place.
    epoch: usize,
    _sub: Subscription,
}

impl EventEmitter<ErdEvent> for ErdView {}

impl Focusable for ErdView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A link as it is painted, in canvas points.
struct Line {
    curve: Curve,
    color: Hsla,
    width: f32,
    dashed: bool,
    lit: bool,
    many: bool,
    optional: bool,
    marks: bool,
}

impl ErdView {
    pub fn new(db: Db, schema: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find a table or column…"));
        let sub = cx.subscribe_here(
            &find,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { .. } => this.next_match(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let mut this = Self {
            db,
            schema,
            model: Model::default(),
            loading: false,
            error: None,
            groups: Vec::new(),
            group_of: Vec::new(),
            at: Vec::new(),
            circles: Vec::new(),
            detail: Detail::Keys,
            grouped: true,
            guessed: true,
            pan: (0., 0.),
            zoom: 1.,
            area: Rc::default(),
            fit: true,
            flight: None,
            drag: None,
            hover: None,
            selected: None,
            lit: Instant::now(),
            find,
            focus: cx.focus_handle(),
            epoch: 0,
            _sub: sub,
        };
        this.load(true, cx);
        this
    }

    /// The connection was opened anew.
    pub fn set_db(&mut self, db: Db) {
        self.db = db;
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(false, cx);
    }

    fn load(&mut self, first: bool, cx: &mut Context<Self>) {
        let Some((columns, keys)) = erd::catalog_sql(self.db.dialect(), &self.schema) else {
            self.error = Some("This database has no tables to draw.".into());
            return;
        };
        self.epoch += 1;
        let (epoch, schema) = (self.epoch, self.schema.clone());
        self.loading = true;
        self.error = None;
        cx.notify();
        let columns = self.db.driver().query_rows(columns, 500_000);
        let keys = self.db.driver().query_rows(keys, 500_000);
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = futures::future::try_join(columns, keys).await;
            let read = match read {
                Ok((columns, keys)) => Ok(cx
                    .background_executor()
                    .spawn(async move { erd::model(&schema, &columns, &keys) })
                    .await),
                Err(e) => Err(e),
            };
            let _ = weak.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.loading = false;
                match read {
                    Ok(model) => {
                        if first && model.tables.len() <= SMALL {
                            this.detail = Detail::All;
                        }
                        let kept = this.selected.and_then(|i| this.model.tables.get(i));
                        this.selected = kept.and_then(|k| {
                            let same = |t: &erd::Table| t.name == k.name && t.schema == k.schema;
                            model.tables.iter().position(same)
                        });
                        this.hover = None;
                        this.model = model;
                        this.arrange(cx);
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Work out the groups and where everything goes.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        self.epoch += 1;
        let epoch = self.epoch;
        let groups = if self.grouped {
            // (Grouping turned off for the sidebar is about the sidebar.)
            let prefixes = crate::settings::group_prefixes().unwrap_or_default();
            erd::groups(&self.model.tables, &prefixes)
        } else {
            Vec::new()
        };
        let size: Vec<(f32, f32)> = (0..self.model.tables.len())
            .map(|i| (CARD_W, self.card_h(i)))
            .collect();
        let links: Vec<(usize, usize)> = self
            .model
            .links
            .iter()
            .filter(|l| self.guessed || !l.guessed)
            .map(|l| (l.from, l.to))
            .collect();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (at, groups) = cx
                .background_executor()
                .spawn(async move { (erd::layout(&size, &links, &groups), groups) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.group_of = vec![None; at.len()];
                for (g, group) in groups.iter().enumerate() {
                    for &i in &group.members {
                        this.group_of[i] = Some(g);
                    }
                }
                this.circles = groups
                    .iter()
                    .map(|g| erd::enclose(g.members.iter().map(|&i| at[i])))
                    .collect();
                this.groups = groups;
                this.at = at;
                this.drag = None;
                this.fit = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// The columns a table's card lists, as indexes.
    fn rows(&self, i: usize) -> Vec<usize> {
        let t = &self.model.tables[i];
        let linked = |name: &String| {
            self.model.links.iter().any(|l| {
                (l.from == i && l.from_cols.contains(name))
                    || (l.to == i && l.to_cols.contains(name))
            })
        };
        t.columns
            .iter()
            .enumerate()
            .filter(|(_, c)| match self.detail {
                Detail::Names => false,
                Detail::Keys => c.pk || linked(&c.name),
                Detail::All => true,
            })
            .map(|(k, _)| k)
            .collect()
    }

    fn card_h(&self, i: usize) -> f32 {
        match self.rows(i).len() {
            0 => HEAD_H,
            n => HEAD_H + n as f32 * ROW_H + FOOT,
        }
    }

    fn color(&self, i: usize) -> u32 {
        match self.group_of.get(i).copied().flatten() {
            Some(g) => COLORS[g % COLORS.len()],
            None => NO_GROUP,
        }
    }

    /// Where a link meets a table: the middle of its first column's row, or
    /// of the head when that isn't shown.
    fn anchor(&self, i: usize, rows: &[usize], cols: &[String]) -> f32 {
        let columns = &self.model.tables[i].columns;
        let row = rows
            .iter()
            .position(|&k| cols.first().is_some_and(|c| *c == columns[k].name));
        let within = match row {
            Some(r) if self.zoom >= NAMES_BELOW => HEAD_H + FOOT * 0.4 + (r as f32 + 0.5) * ROW_H,
            _ if self.zoom >= NAMES_BELOW => HEAD_H / 2.,
            _ => self.at[i].h / 2.,
        };
        self.at[i].y + within
    }

    // ---- moving about ----

    fn canvas(&self) -> (f32, f32) {
        let s = self.area.get().size;
        (f32::from(s.width), f32::from(s.height))
    }

    /// A place in the window, on the canvas.
    fn local(&self, p: Point<Pixels>) -> (f32, f32) {
        let o = self.area.get().origin;
        (f32::from(p.x - o.x), f32::from(p.y - o.y))
    }

    fn world(&self) -> Option<Rect> {
        let circles = self.circles.iter().map(Circle::rect);
        self.at
            .iter()
            .copied()
            .chain(circles)
            .reduce(|a, b| a.union(&b))
    }

    /// The pan and zoom that show `r` whole, in the middle.
    fn framing(&self, r: Rect, most: f32) -> (f32, f32, f32) {
        let (w, h) = self.canvas();
        let zoom = ((w - 72.) / r.w.max(1.))
            .min((h - 88.) / r.h.max(1.))
            .clamp(ZOOM.0, most);
        let (cx, cy) = r.center();
        (w / 2. - cx * zoom, h / 2. - cy * zoom, zoom)
    }

    fn fly(&mut self, r: Rect, most: f32, cx: &mut Context<Self>) {
        let to = self.framing(r, most);
        if cx.reduce_motion() {
            self.pan = (to.0, to.1);
            self.zoom = to.2;
        } else {
            self.flight = Some(Flight {
                from: (self.pan.0, self.pan.1, self.zoom),
                to,
                since: Instant::now(),
            });
        }
        cx.notify();
    }

    fn fit_all(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.world() {
            self.fly(r, 1., cx);
        }
    }

    fn step_flight(&mut self, window: &mut Window) {
        let Some(f) = &self.flight else { return };
        let t = (f.since.elapsed().as_secs_f32() / 0.38).min(1.);
        let e = 1. - (1. - t).powi(3);
        // The zoom by ratio and the middle of the view evenly: a pan that
        // was mixed as it is would swing past.
        let (w, h) = self.canvas();
        let mid = |p: (f32, f32, f32)| ((w / 2. - p.0) / p.2, (h / 2. - p.1) / p.2);
        let (a, b) = (mid(f.from), mid(f.to));
        let zoom = f.from.2 * (f.to.2 / f.from.2).powf(e);
        let (x, y) = (a.0 + (b.0 - a.0) * e, a.1 + (b.1 - a.1) * e);
        self.zoom = zoom;
        self.pan = (w / 2. - x * zoom, h / 2. - y * zoom);
        if t >= 1. {
            self.flight = None;
        } else {
            window.request_animation_frame();
        }
    }

    fn zoom_by(&mut self, factor: f32, about: (f32, f32), cx: &mut Context<Self>) {
        self.flight = None;
        let zoom = (self.zoom * factor).clamp(ZOOM.0, ZOOM.1);
        let k = zoom / self.zoom;
        self.pan = (
            about.0 - (about.0 - self.pan.0) * k,
            about.1 - (about.1 - self.pan.1) * k,
        );
        self.zoom = zoom;
        cx.notify();
    }

    fn zoom_step(&mut self, factor: f32, cx: &mut Context<Self>) {
        let (w, h) = self.canvas();
        self.zoom_by(factor, (w / 2., h / 2.), cx);
    }

    fn wheel(&mut self, ev: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let about = self.local(ev.position);
        match ev.delta {
            ScrollDelta::Pixels(d) if !ev.modifiers.secondary() => {
                self.flight = None;
                self.pan.0 += f32::from(d.x);
                self.pan.1 += f32::from(d.y);
                cx.notify();
            }
            ScrollDelta::Pixels(d) => self.zoom_by((f32::from(d.y) * 0.006).exp(), about, cx),
            // A mouse's wheel zooms, as on a map.
            ScrollDelta::Lines(d) => self.zoom_by((d.y * 0.12).exp(), about, cx),
        }
    }

    fn hold(
        &mut self,
        held: Held,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.focus.focus(window, cx);
        self.flight = None;
        self.drag = Some(Drag {
            held,
            last: ev.position,
            moved: false,
        });
        if held == Held::Map {
            self.map_to(ev.position, cx);
        }
    }

    fn drag_to(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let zoom = self.zoom;
        let Some(drag) = &mut self.drag else { return };
        if !ev.dragging() {
            self.drag = None;
            return;
        }
        let d = ev.position - drag.last;
        let (dx, dy) = (f32::from(d.x), f32::from(d.y));
        // (A click's tremble is no drag.)
        if !drag.moved && dx.hypot(dy) < 3. {
            return;
        }
        drag.moved = true;
        drag.last = ev.position;
        let held = drag.held;
        let shift = |r: &mut Rect| {
            r.x += dx / zoom;
            r.y += dy / zoom;
        };
        match held {
            Held::Canvas => {
                self.pan.0 += dx;
                self.pan.1 += dy;
            }
            Held::Card(i) => {
                if let Some(r) = self.at.get_mut(i) {
                    shift(r);
                }
                if let Some(g) = self.group_of.get(i).copied().flatten() {
                    let at = &self.at;
                    self.circles[g] = erd::enclose(self.groups[g].members.iter().map(|&i| at[i]));
                }
            }
            Held::Group(g) => {
                for &i in &self.groups[g].members {
                    shift(&mut self.at[i]);
                }
                self.circles[g].x += dx / zoom;
                self.circles[g].y += dy / zoom;
            }
            Held::Map => self.map_to(ev.position, cx),
        }
        cx.notify();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if !drag.moved {
            match drag.held {
                Held::Canvas => self.selected = None,
                Held::Card(i) => self.select(Some(i)),
                Held::Group(g) => self.fly(self.circles[g].rect(), 1.2, cx),
                Held::Map => {}
            }
        }
        cx.notify();
    }

    fn select(&mut self, i: Option<usize>) {
        if self.selected != i {
            self.lit = Instant::now();
        }
        self.selected = i;
    }

    fn open(&self, i: usize, structure: bool, cx: &mut Context<Self>) {
        if let Some(t) = self.model.tables.get(i) {
            cx.emit(ErdEvent::Open {
                schema: t.schema.clone(),
                table: t.name.clone(),
                structure,
            });
        }
    }

    /// The tables the search box finds (None: nothing is searched for).
    fn matches(&self, cx: &App) -> Option<Vec<bool>> {
        let words = self.find.read(cx).value().trim().to_lowercase();
        if words.is_empty() {
            return None;
        }
        let has = |s: &str| s.to_lowercase().contains(&words);
        let by_name: Vec<bool> = self.model.tables.iter().map(|t| has(&t.name)).collect();
        if by_name.contains(&true) {
            return Some(by_name);
        }
        let by_column = |t: &erd::Table| t.columns.iter().any(|c| has(&c.name));
        Some(self.model.tables.iter().map(by_column).collect())
    }

    /// Return in the search box: go to the next table found.
    fn next_match(&mut self, cx: &mut Context<Self>) {
        let Some(found) = self.matches(cx) else {
            return;
        };
        let n = found.len();
        let start = self.selected.map_or(0, |i| i + 1);
        let next = (0..n).map(|k| (start + k) % n).find(|&i| found[i]);
        if let Some(i) = next {
            self.select(Some(i));
            if let Some(r) = self.at.get(i).copied() {
                self.fly(r, 1., cx);
            }
        }
    }

    // ---- the overview in the corner ----

    /// The overview's size, and the scale and shift from the diagram to it.
    fn map_scale(&self) -> Option<(f32, f32, f32, f32, f32)> {
        let r = self.world()?;
        let k = (176. / r.w.max(1.)).min(120. / r.h.max(1.));
        let (w, h) = (r.w * k + 16., r.h * k + 16.);
        Some((w, h, k, 8. - r.x * k, 8. - r.y * k))
    }

    fn map_to(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((mw, mh, k, ox, oy)) = self.map_scale() else {
            return;
        };
        let (w, h) = self.canvas();
        let (x, y) = self.local(p);
        let (mx, my) = (x - (w - mw - 12.), y - (h - mh - 12.));
        let (x, y) = ((mx - ox) / k, (my - oy) / k);
        self.pan = (w / 2. - x * self.zoom, h / 2. - y * self.zoom);
        cx.notify();
    }

    fn render_map(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // (All of it in view already: the overview would only cover some.)
        let all = self.place(&self.world()?);
        let (w, h) = self.canvas();
        if all.x >= 0. && all.y >= 0. && all.x + all.w <= w && all.y + all.h <= h {
            return None;
        }
        let (mw, mh, k, ox, oy) = self.map_scale()?;
        let t = cx.theme();
        let place = |r: &Rect| Rect {
            x: r.x * k + ox,
            y: r.y * k + oy,
            w: r.w * k,
            h: r.h * k,
        };
        let mut boxes: Vec<(Rect, f32, Hsla)> = Vec::new();
        for (g, c) in self.circles.iter().enumerate() {
            let color: Hsla = rgb(COLORS[g % COLORS.len()]).into();
            boxes.push((place(&c.rect()), c.r * k, color.opacity(0.22)));
        }
        for (i, r) in self.at.iter().enumerate() {
            let color: Hsla = rgb(self.color(i)).into();
            boxes.push((place(r), 1., color.opacity(0.85)));
        }
        let seen = place(&Rect {
            x: -self.pan.0 / self.zoom,
            y: -self.pan.1 / self.zoom,
            w: w / self.zoom,
            h: h / self.zoom,
        });
        let (ring, wash) = (t.foreground.opacity(0.7), t.foreground.opacity(0.06));
        Some(
            div()
                .id("erd-map")
                .absolute()
                .right(px(12.))
                .bottom(px(12.))
                .w(px(mw))
                .h(px(mh))
                .overflow_hidden()
                .rounded(crate::theme::RADIUS_MD)
                .border_1()
                .border_color(t.border)
                .bg(t.popover.opacity(0.92))
                .shadow_md()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev, window, cx| this.hold(Held::Map, ev, window, cx)),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| {
                            let put = |r: Rect| {
                                let at = b.origin + point(px(r.x), px(r.y));
                                Bounds::new(at, size(px(r.w.max(1.5)), px(r.h.max(1.5))))
                            };
                            for (r, round, color) in boxes {
                                window.paint_quad(fill(put(r), color).corner_radii(px(round)));
                            }
                            window.paint_quad(quad(
                                put(seen),
                                px(3.),
                                wash,
                                px(1.),
                                ring,
                                BorderStyle::Solid,
                            ));
                        },
                    )
                    .size_full(),
                )
                .into_any_element(),
        )
    }

    // ---- the bar ----

    fn render_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let m = &self.model;
        let tables = m.tables.iter().filter(|t| !t.outside).count();
        let links = m.links.iter().filter(|l| !l.guessed).count();
        let guessed = m.links.len() - links;
        let count = |n: usize, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        let mut lead = format!(
            "{}  ·  {}",
            count(tables, "table"),
            count(links, "foreign key")
        );
        if !self.groups.is_empty() {
            lead.push_str(&format!("  ·  {}", count(self.groups.len(), "group")));
        }
        if self.loading {
            lead = format!("Reading {}…", self.schema);
        }
        let mut shows = crate::ui::segmented(cx);
        for (id, label, d) in [
            ("erd-names", "Names", Detail::Names),
            ("erd-keys", "Keys", Detail::Keys),
            ("erd-all", "Columns", Detail::All),
        ] {
            shows = shows.child(
                crate::ui::segment(id, label, self.detail == d, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if this.detail != d {
                            this.detail = d;
                            this.arrange(cx);
                        }
                    },
                )),
            );
        }
        crate::ui::window_toolbar(lead, cx)
            .child(
                div()
                    .w(px(200.))
                    .flex_none()
                    .child(crate::ui::search_input(&self.find, cx)),
            )
            .child(shows)
            .child(
                Button::new("erd-group")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::CircleDashed).size(px(14.)))
                    .label("Group")
                    .tooltip("Gather tables that share a name prefix in a circle")
                    .selected(self.grouped)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.grouped = !this.grouped;
                        this.arrange(cx);
                    })),
            )
            .when(guessed > 0, |bar| {
                bar.child(
                    Button::new("erd-guessed")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Spline).size(px(14.)))
                        .label(format!("Guessed ({guessed})"))
                        .tooltip(
                            "Dashed links: no foreign key, but a column named like customer_id",
                        )
                        .selected(self.guessed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.guessed = !this.guessed;
                            this.arrange(cx);
                        })),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(
                        crate::ui::icon_button("erd-out", IconName::Minus, "Zoom out")
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_step(1. / 1.25, cx))),
                    )
                    .child(
                        div()
                            .w(px(40.))
                            .text_center()
                            .text_size(zrem(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{:.0}%", self.zoom * 100.)),
                    )
                    .child(
                        crate::ui::icon_button("erd-in", IconName::Plus, "Zoom in")
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_step(1.25, cx))),
                    )
                    .child(
                        crate::ui::icon_button("erd-fit", IconName::Maximize, "Show all of it")
                            .on_click(cx.listener(|this, _, _, cx| this.fit_all(cx))),
                    )
                    .child(
                        crate::ui::icon_button("erd-tidy", IconName::WandSparkles, "Arrange again")
                            .on_click(cx.listener(|this, _, _, cx| this.arrange(cx))),
                    )
                    .child(
                        crate::ui::icon_button("erd-reload", IconName::RefreshCw, "Read again")
                            .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    ),
            )
            .into_any_element()
    }

    // ---- the diagram ----

    /// On the canvas: where `r` is drawn.
    fn place(&self, r: &Rect) -> Rect {
        Rect {
            x: r.x * self.zoom + self.pan.0,
            y: r.y * self.zoom + self.pan.1,
            w: r.w * self.zoom,
            h: r.h * self.zoom,
        }
    }

    fn render_circle(&self, g: usize, faded: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let color: Hsla = rgb(COLORS[g % COLORS.len()]).into();
        let r = self.place(&self.circles[g].rect());
        let dark = cx.theme().is_dark();
        let k = if faded { 0.35 } else { 1. };
        let disc = |grow: f32| {
            div()
                .absolute()
                .left(px(r.x - grow))
                .top(px(r.y - grow))
                .size(px(r.w + grow * 2.))
                .rounded_full()
        };
        vec![
            // A halo, then the circle itself.
            disc(9. * self.zoom.min(1.))
                .bg(color.opacity(if dark { 0.05 } else { 0.06 } * k))
                .into_any_element(),
            disc(0.)
                .bg(color.opacity(if dark { 0.09 } else { 0.08 } * k))
                .border(px(1.5))
                .border_color(color.opacity(0.55 * k))
                .into_any_element(),
        ]
    }

    /// The group's name, on the top of its circle: hold it to move the
    /// group, click it to go there.
    fn render_label(&self, g: usize, faded: bool, cx: &mut Context<Self>) -> AnyElement {
        let color = COLORS[g % COLORS.len()];
        let r = self.place(&self.circles[g].rect());
        let text = (14. * self.zoom).clamp(11., 20.);
        let h = text * 1.9;
        let group = &self.groups[g];
        div()
            .absolute()
            .left(px(r.x))
            .top(px(r.y - h / 2.))
            .w(px(r.w))
            .h(px(h))
            .flex()
            .justify_center()
            .child(
                div()
                    .id(("erd-group-label", g))
                    .flex_none()
                    .h_full()
                    .px(px(text * 0.85))
                    .flex()
                    .items_center()
                    .gap(px(text * 0.5))
                    .rounded_full()
                    .bg(rgb(color))
                    .shadow_md()
                    .when(faded, |d| d.opacity(0.4))
                    .text_size(px(text))
                    .line_height(px(text * 1.3))
                    .whitespace_nowrap()
                    .text_color(gpui_kit::white())
                    .cursor_pointer()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(group.label.clone()),
                    )
                    .child(
                        div()
                            .opacity(0.8)
                            .text_size(px(text * 0.85))
                            .child(group.members.len().to_string()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev, window, cx| {
                            this.hold(Held::Group(g), ev, window, cx)
                        }),
                    ),
            )
            .into_any_element()
    }

    /// `marked`: the columns the lit links use.
    fn render_card(
        &self,
        i: usize,
        rows: &[usize],
        marked: &[&String],
        faded: bool,
        found: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let z = self.zoom;
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let card = if t.is_dark() { t.popover } else { t.background };
        let yellow = t.yellow;
        let table = &self.model.tables[i];
        let color: Hsla = rgb(self.color(i)).into();
        let r = self.place(&self.at[i]);
        let chosen = self.selected == Some(i);
        let hovered = self.hover == Some(i);
        let small = z < NAMES_BELOW;
        let icon =
            |name: IconName, c: Hsla| Icon::new(name).size(px(12. * z)).flex_none().text_color(c);
        let title = if table.outside {
            format!("{}.{}", table.schema, table.name)
        } else {
            table.name.clone()
        };
        let full = SharedString::from(title.clone());
        // Little room: the circle's label already says the prefix.
        let title = match self.group_of.get(i).copied().flatten() {
            Some(g) if small => crate::erd::inner_name(&title, &self.groups[g].label).to_string(),
            _ => title,
        };
        let head = div()
            .flex_none()
            .w_full()
            .when(small, |d| d.h_full().justify_center().px(px(3.)))
            .when(!small, |d| {
                d.h(px(HEAD_H * z)).px(px(10. * z)).gap(px(7. * z))
            })
            .flex()
            .items_center()
            .bg(color.opacity(if small { 0.3 } else { 0.17 }))
            .when(!small && !rows.is_empty(), |d| {
                d.border_b_1().border_color(color.opacity(0.35))
            })
            .when(!small, |d| {
                let what = if table.outside {
                    IconName::ArrowUpRight
                } else {
                    IconName::Table
                };
                d.child(icon(what, color))
            })
            .child(
                div()
                    .min_w_0()
                    .when(!small, |d| d.flex_1())
                    .truncate()
                    .text_size(px(if small { (13. * z).max(7.5) } else { 13. * z }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when(!small && !table.outside, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(10.5 * z))
                        .text_color(muted)
                        .child(table.columns.len().to_string()),
                )
            });
        let list = (!small).then(|| {
            div().pt(px(FOOT * 0.4 * z)).children(rows.iter().map(|&k| {
                let c = &table.columns[k];
                let points = self.model.links.iter().any(|l| {
                    l.from == i && (self.guessed || !l.guessed) && l.from_cols.contains(&c.name)
                });
                let on = marked.contains(&&c.name);
                div()
                    .h(px(ROW_H * z))
                    .px(px(10. * z))
                    .flex()
                    .items_center()
                    .gap(px(7. * z))
                    .text_size(px(12. * z))
                    .when(on, |d| d.bg(color.opacity(0.22)))
                    .child(if c.pk {
                        icon(IconName::KeyRound, yellow).into_any_element()
                    } else if points {
                        icon(IconName::Link2, color).into_any_element()
                    } else {
                        div()
                            .w(px(12. * z))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(3.5 * z))
                                    .rounded_full()
                                    .bg(muted.opacity(0.5)),
                            )
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(70. * z))
                            .truncate()
                            .when(c.pk, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(c.name.clone()),
                    )
                    .child(
                        div()
                            .max_w(px(98. * z))
                            .truncate()
                            .text_size(px(10.5 * z))
                            .text_color(muted)
                            .child(match c.nullable {
                                true => format!("{}?", c.ty),
                                false => c.ty.clone(),
                            }),
                    )
            }))
        });
        let view = cx.entity().downgrade();
        div()
            .id(("erd-card", i))
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px((9. * z).max(2.)))
            .border(px(if chosen || found { 2. } else { 1. }))
            .border_color(if found {
                yellow
            } else if chosen {
                color
            } else if hovered {
                color.opacity(0.8)
            } else {
                border.blend(color.opacity(0.3))
            })
            .when(table.outside, |d| d.border_dashed())
            .bg(card)
            .when(!small, |d| d.shadow_sm())
            .when(chosen, |d| d.shadow_lg())
            .when(faded, |d| d.opacity(0.28))
            .text_color(fg)
            .font_family(crate::settings::ui_font())
            .cursor_pointer()
            .child(head)
            .children(list)
            // (Too small to read: the name in full.)
            .when(small, |d| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
            })
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                let now = match (*over, this.hover == Some(i)) {
                    (true, _) => Some(i),
                    (false, true) => None,
                    (false, false) => return,
                };
                if this.hover != now {
                    this.hover = now;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    if ev.click_count == 2 {
                        cx.stop_propagation();
                        this.drag = None;
                        this.open(i, false, cx);
                    } else {
                        this.hold(Held::Card(i), ev, window, cx)
                    }
                }),
            )
            .context_menu(move |menu, _, _| {
                let item = |label: &'static str, f: fn(&mut Self, usize, &mut Context<Self>)| {
                    let view = view.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            // (Read again since the menu opened?)
                            if i < this.at.len() {
                                f(this, i, cx)
                            }
                        });
                    })
                };
                menu.item(item("Open", |this, i, cx| this.open(i, false, cx)))
                    .item(item("Open Structure", |this, i, cx| this.open(i, true, cx)))
                    .separator()
                    .item(item("Show Its Links", |this, i, cx| {
                        this.select(Some(i));
                        let near = this.near(i);
                        let all = (0..this.at.len())
                            .filter(|&k| near[k])
                            .map(|k| this.at[k])
                            .reduce(|a, b| a.union(&b));
                        if let Some(r) = all {
                            this.fly(r, 1., cx);
                        }
                    }))
                    .item(item("Copy Name", |this, i, cx| {
                        let name = this.model.tables[i].name.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(name));
                    }))
            })
            .into_any_element()
    }

    /// `i` and the tables a link away from it.
    fn near(&self, i: usize) -> Vec<bool> {
        let mut near = vec![false; self.model.tables.len()];
        near[i] = true;
        for l in self
            .model
            .links
            .iter()
            .filter(|l| self.guessed || !l.guessed)
        {
            if l.from == i {
                near[l.to] = true;
            }
            if l.to == i {
                near[l.from] = true;
            }
        }
        near
    }

    fn render_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (w, h) = self.canvas();
        let screen = Rect { x: 0., y: 0., w, h };
        let n = self.model.tables.len();
        let rows: Vec<Vec<usize>> = (0..n).map(|i| self.rows(i)).collect();
        let found = self.matches(cx);
        // What the rest steps back for: the search, else the chosen table.
        let kept = match (&found, self.selected) {
            (Some(found), _) => Some(found.clone()),
            (None, Some(i)) => Some(self.near(i)),
            _ => None,
        };
        let faded = |i: usize| kept.as_ref().is_some_and(|k| !k[i]);
        let group_faded = |g: &Group| g.members.iter().all(|&i| faded(i));
        let lit_of = |l: &erd::Link| {
            [self.selected, self.hover]
                .into_iter()
                .flatten()
                .any(|i| l.from == i || l.to == i)
        };

        let mut lines = Vec::new();
        let mut marked: Vec<Vec<&String>> = vec![Vec::new(); n];
        for l in self
            .model
            .links
            .iter()
            .filter(|l| self.guessed || !l.guessed)
        {
            let lit = lit_of(l);
            if lit {
                marked[l.from].extend(&l.from_cols);
                marked[l.to].extend(&l.to_cols);
            }
            let curve = Curve::between(
                &self.at[l.from],
                self.anchor(l.from, &rows[l.from], &l.from_cols),
                &self.at[l.to],
                self.anchor(l.to, &rows[l.to], &l.to_cols),
            );
            if !self.place(&curve.bounds()).hits(&screen, 20.) {
                continue;
            }
            let (z, pan) = (self.zoom, self.pan);
            let on = |p: (f32, f32)| (p.0 * z + pan.0, p.1 * z + pan.1);
            let color: Hsla = rgb(self.color(l.to)).into();
            let quiet = kept.is_some() && (faded(l.from) || faded(l.to));
            lines.push(Line {
                curve: Curve {
                    a: on(curve.a),
                    c1: on(curve.c1),
                    c2: on(curve.c2),
                    b: on(curve.b),
                    ..curve
                },
                color: color.opacity(match (lit, quiet) {
                    (true, _) => 1.,
                    (_, true) => 0.1,
                    _ => 0.6,
                }),
                width: (1.5 * z).clamp(0.8, 2.2) * if lit { 1.5 } else { 1. },
                dashed: l.guessed,
                lit,
                many: !l.one_to_one,
                optional: l.optional,
                marks: z >= NAMES_BELOW,
            });
        }
        lines.sort_by_key(|l| l.lit);
        // A few beads run along the chosen table's links, then rest.
        const RUN: f32 = 2.6;
        let since = self.lit.elapsed().as_secs_f32();
        let beads =
            (self.selected.is_some() && since < RUN && !cx.reduce_motion()).then_some(since);
        if beads.is_some() {
            window.request_animation_frame();
        }

        let mut out: Vec<AnyElement> = Vec::new();
        out.push(self.render_dots(cx));
        let shown = |r: &Rect| self.place(r).hits(&screen, 30.);
        for (g, c) in self.circles.iter().enumerate() {
            if shown(&c.rect()) {
                out.extend(self.render_circle(g, group_faded(&self.groups[g]), cx));
            }
        }
        out.push(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    for l in &lines {
                        paint_line(l, b.origin, beads, window);
                    }
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        );
        for i in 0..n {
            if shown(&self.at[i]) {
                let hit = found.as_ref().is_some_and(|f| f[i]);
                out.push(self.render_card(i, &rows[i], &marked[i], faded(i), hit, cx));
            }
        }
        for (g, c) in self.circles.iter().enumerate() {
            if shown(&c.rect()) {
                out.push(self.render_label(g, group_faded(&self.groups[g]), cx));
            }
        }
        out
    }

    /// The dotted paper underneath, that moves with the diagram.
    fn render_dots(&self, cx: &App) -> AnyElement {
        let mut step = 28. * self.zoom;
        while step < 20. {
            step *= 2.;
        }
        let pan = self.pan;
        let color = cx.theme().muted_foreground.opacity(0.2);
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                let mut y = pan.1.rem_euclid(step);
                while y < h {
                    let mut x = pan.0.rem_euclid(step);
                    while x < w {
                        let at = b.origin + point(px(x), px(y));
                        window.paint_quad(fill(Bounds::new(at, size(px(1.5), px(1.5))), color));
                        x += step;
                    }
                    y += step;
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }
}

fn paint_line(l: &Line, origin: Point<Pixels>, beads: Option<f32>, window: &mut Window) {
    let on = |p: (f32, f32)| origin + point(px(p.0), px(p.1));
    let c = &l.curve;
    let stroke = |width: f32, dashed: bool| {
        let mut p = PathBuilder::stroke(px(width));
        if dashed {
            p = p.dash_array(&[px(6.), px(5.)]);
        }
        p.move_to(on(c.a));
        p.cubic_bezier_to(on(c.b), on(c.c1), on(c.c2));
        p.build()
    };
    if l.lit
        && let Ok(glow) = stroke(l.width * 4., false)
    {
        window.paint_path(glow, l.color.opacity(0.18));
    }
    if let Ok(line) = stroke(l.width, l.dashed) {
        window.paint_path(line, l.color);
    }
    if l.marks {
        // Crow's feet: three toes for many, a bar for one, a ring for
        // "or none".
        let mut p = PathBuilder::stroke(px(l.width));
        let mut seg = |a: (f32, f32), b: (f32, f32)| {
            p.move_to(on(a));
            p.line_to(on(b));
        };
        let k = (l.width / 1.5).max(0.6) * 1.1;
        let ((ax, ay), (bx, by)) = (c.a, c.b);
        if l.many {
            let tip = (ax + c.a_side * 11. * k, ay);
            seg(tip, (ax, ay - 5.5 * k));
            seg(tip, (ax, ay + 5.5 * k));
        } else {
            let x = ax + c.a_side * 8. * k;
            seg((x, ay - 5. * k), (x, ay + 5. * k));
        }
        let x = bx + c.b_side * 7. * k;
        seg((x, by - 5. * k), (x, by + 5. * k));
        if let Ok(marks) = p.build() {
            window.paint_path(marks, l.color);
        }
        if l.optional {
            let r = 3.6 * k;
            let at = on((bx + c.b_side * 13. * k - r, by - r));
            window.paint_quad(quad(
                Bounds::new(at, size(px(r * 2.), px(r * 2.))),
                px(r),
                gpui_kit::transparent_black(),
                px(l.width),
                l.color,
                BorderStyle::Solid,
            ));
        }
    }
    if let Some(t) = beads.filter(|_| l.lit) {
        for k in 0..3 {
            let t = (t - k as f32 * 0.55) / 1.3;
            if (0. ..=1.).contains(&t) {
                let r = l.width * 1.7 + 0.8;
                let (x, y) = c.at(t);
                let b = Bounds::new(on((x - r, y - r)), size(px(r * 2.), px(r * 2.)));
                let fade = (t * (1. - t) * 8.).min(1.);
                window.paint_quad(fill(b, l.color.opacity(fade)).corner_radii(px(r)));
            }
        }
    }
}

impl Render for ErdView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.at.len() == self.model.tables.len() && !self.at.is_empty();
        if ready && self.fit && self.canvas().0 > 0. {
            self.fit = false;
            if let Some(r) = self.world() {
                let to = self.framing(r, 1.);
                self.pan = (to.0, to.1);
                self.zoom = to.2;
                self.flight = None;
            }
        }
        self.step_flight(window);
        let bar = self.render_bar(cx);
        let (bg, muted) = (cx.theme().background, cx.theme().muted_foreground);
        let area = self.area.clone();
        let view = cx.entity().downgrade();
        let body = div()
            .id("erd-canvas")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(bg)
            .child(
                canvas(
                    move |b, _, cx| {
                        if area.replace(b).size != b.size {
                            let view = view.clone();
                            cx.defer(move |cx| {
                                let _ = view.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let body = if let Some(e) = &self.error {
            body.child(crate::theme::empty_hero(
                IconName::TriangleAlert,
                "Couldn’t read the tables",
                e,
                cx,
            ))
        } else if self.model.tables.is_empty() && !self.loading {
            body.child(crate::theme::empty_hero(
                IconName::Workflow,
                format!("No tables in {}", self.schema),
                "The diagram draws a schema’s tables and how they are linked.",
                cx,
            ))
        } else if !ready || self.fit {
            body.child(crate::theme::empty_state("Drawing the diagram…", cx))
        } else {
            let drawn = self.render_canvas(window, cx);
            let fade = Animation::new(Duration::from_millis(260)).with_easing(ease_out_quint());
            body.child(
                div()
                    .id("erd-drawing")
                    .absolute()
                    .size_full()
                    .font_family(crate::settings::ui_font())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev, window, cx| this.hold(Held::Canvas, ev, window, cx)),
                    )
                    .on_scroll_wheel(cx.listener(|this, ev, _, cx| this.wheel(ev, cx)))
                    .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                        let about = this.local(ev.position);
                        this.zoom_by(1. + ev.delta, about, cx)
                    }))
                    .children(drawn)
                    .with_animation(("erd-in", self.epoch), fade, |d, t| d.opacity(t)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(12.))
                    .bottom(px(10.))
                    .text_size(zrem(11.))
                    .text_color(muted)
                    .child(
                        "Click a table for its links, double-click to open it. Drag to move, \
                         pinch to zoom.",
                    ),
            )
            .children(self.render_map(cx))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|this, ev, _, cx| this.drag_to(ev, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.let_go(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            )
            .child(bar)
            .child(body)
    }
}
