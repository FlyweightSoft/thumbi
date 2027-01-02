//! A month to pick a day from. Its heading leads to the months of the year
//! and to the years.
//!
//! By the keyboard: the arrows go by days and weeks, Page Up and Down by
//! months, Return picks.

use chrono::{Datelike as _, Days, Months, NaiveDate};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, EventEmitter, FocusHandle, KeyDownEvent, MouseButton, Pixels, Role,
    SharedString, Window, div, px, transparent_black,
};

use super::button::Button;
use super::icon::{Icon, IconName};
use super::look::look;

const DAY: Pixels = px(28.);
/// Always as many weeks, so it stays the same size from month to month.
const WEEKS: u64 = 6;
/// On a page of years.
const YEARS: i32 = 12;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Told when a day is picked, also when it is the one it already was.
pub struct Picked(pub NaiveDate);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Days,
    Months,
    Years,
}

pub struct Calendar {
    picked: Option<NaiveDate>,
    today: NaiveDate,
    /// What the keyboard is on. Its month is the one that shows.
    at: NaiveDate,
    page: Page,
    focus: FocusHandle,
}

impl EventEmitter<Picked> for Calendar {}

/// The Sunday the page of this month starts with.
fn first_shown(at: NaiveDate) -> NaiveDate {
    let first = at.with_day(1).unwrap_or(at);
    let before = first.weekday().num_days_from_sunday();
    first
        .checked_sub_days(Days::new(before.into()))
        .unwrap_or(first)
}

/// Months later, or earlier. Past the last year there is, where it was.
fn months_on(at: NaiveDate, months: i32) -> NaiveDate {
    let by = Months::new(months.unsigned_abs());
    match months < 0 {
        true => at.checked_sub_months(by),
        false => at.checked_add_months(by),
    }
    .unwrap_or(at)
}

impl Calendar {
    pub fn new(picked: Option<NaiveDate>, cx: &mut Context<Self>) -> Self {
        let today = chrono::Local::now().date_naive();
        Self {
            picked,
            today,
            at: picked.unwrap_or(today),
            page: Page::Days,
            focus: cx.focus_handle(),
        }
    }

    fn go(&mut self, to: NaiveDate, cx: &mut Context<Self>) {
        self.at = to;
        cx.notify();
    }

    /// Put up another page, or the days again.
    fn turn_to(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = if self.page == page { Page::Days } else { page };
        cx.notify();
    }

    fn pick(&mut self, day: NaiveDate, cx: &mut Context<Self>) {
        self.picked = Some(day);
        cx.emit(Picked(day));
        self.go(day, cx);
    }

    /// By the arrows beside the heading.
    fn leaf(&mut self, forward: bool, cx: &mut Context<Self>) {
        let months = match self.page {
            Page::Days => 1,
            Page::Months => 12,
            Page::Years => 12 * YEARS,
        };
        self.go(
            months_on(self.at, if forward { months } else { -months }),
            cx,
        );
    }

    fn key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.modifiers.modified() {
            return;
        }
        // How far along, in what the page shows, and how long its rows are.
        let (one, row) = match self.page {
            Page::Days => (None, 7),
            Page::Months => (Some(1), 3),
            Page::Years => (Some(12), 3),
        };
        let along = |by: i32| match one {
            Some(months) => months_on(self.at, by * months),
            None => {
                let days = Days::new(by.unsigned_abs().into());
                match by < 0 {
                    true => self.at.checked_sub_days(days),
                    false => self.at.checked_add_days(days),
                }
                .unwrap_or(self.at)
            }
        };
        match ev.keystroke.key.as_str() {
            "left" => self.go(along(-1), cx),
            "right" => self.go(along(1), cx),
            "up" => self.go(along(-row), cx),
            "down" => self.go(along(row), cx),
            "pageup" => self.leaf(false, cx),
            "pagedown" => self.leaf(true, cx),
            "enter" | "space" => match self.page {
                Page::Days => self.pick(self.at, cx),
                _ => self.turn_to(Page::Days, cx),
            },
            _ => return,
        }
        cx.stop_propagation();
    }

    /// One thing to pick: a day, a month or a year.
    fn cell(
        &self,
        name: impl Into<SharedString>,
        spoken: SharedString,
        to: NaiveDate,
        mark: Mark,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = look(cx);
        let on = mark.at && self.focus.is_focused(window) && window.last_input_was_keyboard();
        let days = self.page == Page::Days;
        div()
            .id(spoken.clone())
            .debug_selector({
                let spoken = spoken.to_string();
                move || spoken.clone()
            })
            .role(Role::Button)
            .aria_label(spoken)
            .aria_selected(mark.picked)
            .map(|d| match days {
                true => d.size(DAY),
                false => d.w(px(65.)).h(px(38.)),
            })
            .flex()
            .items_center()
            .justify_center()
            .rounded(c.radius)
            .border_1()
            .border_color(match (on, mark.today) {
                (true, _) => c.ring,
                (_, true) => c.accent.opacity(0.7),
                _ => transparent_black(),
            })
            .text_color(if mark.other { c.muted } else { c.text })
            .when(mark.picked, |d| d.bg(c.accent).text_color(c.on_accent))
            .when(!mark.picked, |d| d.hover(|d| d.bg(c.button_hover)))
            .child(name.into())
            .on_click(cx.listener(move |this, _, _, cx| match this.page {
                Page::Days => this.pick(to, cx),
                _ => {
                    this.go(to, cx);
                    this.turn_to(Page::Days, cx);
                }
            }))
            .into_any_element()
    }

    fn cells(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let at = self.at;
        match self.page {
            Page::Days => first_shown(at)
                .iter_days()
                .take(WEEKS as usize * 7)
                .map(|day| {
                    let mark = Mark {
                        picked: self.picked == Some(day),
                        today: self.today == day,
                        at: at == day,
                        other: day.month() != at.month(),
                    };
                    let spoken = day.format("%-d %B %Y").to_string().into();
                    self.cell(day.day().to_string(), spoken, day, mark, window, cx)
                })
                .collect(),
            Page::Months => (0..12)
                .map(|month| {
                    let to = months_on(at, month - at.month0() as i32);
                    let same = |d: NaiveDate| (d.year(), d.month()) == (to.year(), to.month());
                    let mark = Mark {
                        picked: self.picked.is_some_and(same),
                        today: same(self.today),
                        at: same(at),
                        other: false,
                    };
                    let name = MONTHS[month as usize];
                    self.cell(&name[..3], name.into(), to, mark, window, cx)
                })
                .collect(),
            Page::Years => (0..YEARS)
                .map(|year| {
                    let to = months_on(at, 12 * (year - at.year().rem_euclid(YEARS)));
                    let same = |d: NaiveDate| d.year() == to.year();
                    let mark = Mark {
                        picked: self.picked.is_some_and(same),
                        today: same(self.today),
                        at: same(at),
                        other: false,
                    };
                    let name: SharedString = to.year().to_string().into();
                    self.cell(name.clone(), name, to, mark, window, cx)
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy)]
struct Mark {
    picked: bool,
    today: bool,
    /// The keyboard is on it.
    at: bool,
    /// Of the month before or after.
    other: bool,
}

impl Render for Calendar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = look(cx);
        let arrow = |id: &'static str, icon, tip: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(icon).size(px(14.)))
                .tooltip(tip)
        };
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                arrow("earlier", IconName::ChevronLeft, "Earlier")
                    .on_click(cx.listener(|this, _, _, cx| this.leaf(false, cx))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .child(
                        Button::new("months")
                            .ghost()
                            .small()
                            .label(MONTHS[self.at.month0() as usize])
                            .selected(self.page == Page::Months)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.turn_to(Page::Months, cx);
                            })),
                    )
                    .child(
                        Button::new("years")
                            .ghost()
                            .small()
                            .label(self.at.year().to_string())
                            .selected(self.page == Page::Years)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.turn_to(Page::Years, cx);
                            })),
                    ),
            )
            .child(
                arrow("later", IconName::ChevronRight, "Later")
                    .on_click(cx.listener(|this, _, _, cx| this.leaf(true, cx))),
            );
        let week = (self.page == Page::Days).then(|| {
            div()
                .flex()
                .text_color(c.muted)
                .text_size(px(11.))
                .children(["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"].map(|d| {
                    div()
                        .w(DAY)
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(d)
                }))
        });
        let cells = self.cells(window, cx);
        div()
            .id("calendar")
            .track_focus(&self.focus.clone().tab_stop(true).tab_index(0))
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .w(DAY * 7.)
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_sm()
            .child(heading)
            .children(week)
            .child(
                // (As tall for the months and the years as for the days.)
                div()
                    .h(match self.page {
                        Page::Days => DAY * WEEKS as f32,
                        _ => DAY * WEEKS as f32 + px(26.),
                    })
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .when(self.page != Page::Days, |d| d.content_evenly())
                    .children(cells),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Calendar, Picked, first_shown, months_on};
    use crate::ui::testing::{click, press};
    use chrono::NaiveDate;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn a_page_starts_on_the_sunday_before() {
        assert_eq!(first_shown(day(2026, 12, 15)), day(2026, 11, 29));
        assert_eq!(first_shown(day(2026, 2, 28)), day(2026, 2, 1));
        assert_eq!(first_shown(NaiveDate::MIN), NaiveDate::MIN);
    }

    #[test]
    fn a_month_on_is_a_day_there_is() {
        assert_eq!(months_on(day(2027, 1, 31), 1), day(2027, 2, 28));
        assert_eq!(months_on(day(2027, 1, 31), -2), day(2026, 11, 30));
        assert_eq!(months_on(NaiveDate::MAX, 1), NaiveDate::MAX);
    }

    type Heard = Rc<RefCell<Vec<NaiveDate>>>;

    fn calendar(cx: &mut TestAppContext) -> (Entity<Calendar>, Heard, &mut VisualTestContext) {
        let (cal, cx) = cx.add_window_view(|_, cx| Calendar::new(Some(day(2026, 12, 15)), cx));
        let heard = Heard::default();
        let tell = heard.clone();
        cx.update(|_, cx| {
            cx.subscribe(&cal, move |_, ev: &Picked, _| tell.borrow_mut().push(ev.0))
                .detach()
        });
        cx.run_until_parked();
        (cal, heard, cx)
    }

    #[gpui::test]
    fn a_day_is_picked_by_the_mouse(cx: &mut TestAppContext) {
        let (cal, heard, cx) = calendar(cx);
        click("3 December 2026", cx);
        // One of the month after leads there.
        click("2 January 2027", cx);
        assert_eq!(heard.take(), [day(2026, 12, 3), day(2027, 1, 2)]);
        cx.run_until_parked();
        assert!(cx.debug_bounds("31 January 2027").is_some());

        cal.update(cx, |c, cx| c.turn_to(super::Page::Years, cx));
        cx.run_until_parked();
        click("2024", cx);
        cal.update(cx, |c, cx| c.turn_to(super::Page::Months, cx));
        cx.run_until_parked();
        click("February", cx);
        cx.run_until_parked();
        assert!(heard.borrow().is_empty(), "looking is not picking");
        click("29 February 2024", cx);
        assert_eq!(heard.take(), [day(2024, 2, 29)]);
    }

    #[gpui::test]
    fn a_day_is_picked_by_the_keyboard(cx: &mut TestAppContext) {
        let (cal, heard, cx) = calendar(cx);
        cal.update_in(cx, |c, window, cx| c.focus.focus(window, cx));
        cx.run_until_parked();
        for key in ["right", "down", "down", "pagedown", "left", "enter"] {
            press(key, cx);
            cx.run_until_parked();
        }
        assert_eq!(heard.take(), [day(2027, 1, 29)]);
    }
}
