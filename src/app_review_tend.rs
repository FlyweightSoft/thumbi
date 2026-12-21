//! Looking after a pull request from its page (child module of the review
//! page): why a check failed, with its log, and running failed jobs again;
//! who is asked for a review, its labels, making a draft ready, and
//! closing or opening it again.

use super::super::board_view::tag;
use super::*;
use crate::github::Label;
use crate::github::pull::{Asked, Check};
use crate::github::tend;

/// What is being looked after.
#[derive(Default)]
pub(super) struct Tending {
    /// Logs read, by job.
    logs: HashMap<u64, Result<String, String>>,
    /// The jobs whose logs show.
    open: HashSet<u64>,
    reading: HashSet<u64>,
    /// Failed jobs are being run again.
    rerunning: bool,
    /// What is being picked from, and what there is to pick.
    picker: Option<Pick>,
    choices: Option<Result<Choices, String>>,
    /// A change is on its way to GitHub.
    changing: bool,
    /// Closing it is being asked about.
    closing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    Reviewers,
    Labels,
}

pub(super) enum Choices {
    People(Vec<String>),
    Labels(Vec<Label>),
}

/// The workflow runs with a failed job, each once.
fn failed_runs(pull: &Pull) -> Vec<u64> {
    let mut runs: Vec<u64> = Vec::new();
    for check in pull.checks.iter().filter(|c| c.went == Went::Failed) {
        if let Some(run) = check.run
            && !runs.contains(&run)
        {
            runs.push(run);
        }
    }
    runs
}

impl ThumbiApp {
    /// What a call to GitHub needs: where from, which page, and the pull
    /// request as shown.
    fn tend_with(&self) -> Option<(Source, String, Arc<Pull>)> {
        let workspace = self.review_workspace()?.clone();
        let page = self.review.as_ref()?;
        let source = Source {
            workspace,
            profile: page.profile.clone()?,
        };
        Some((source, page.id.clone(), page.pull.clone()?))
    }

    fn toggle_log(&mut self, job: u64, cx: &mut Context<Self>) {
        let Some((source, id, pull)) = self.tend_with() else {
            return;
        };
        let Some(page) = self.review.as_mut() else {
            return;
        };
        let tending = &mut page.tending;
        if !tending.open.remove(&job) {
            tending.open.insert(job);
        }
        // (Read once; a log that couldn't be read is tried again.)
        let read = matches!(tending.logs.get(&job), Some(Ok(_)));
        if !tending.open.contains(&job) || read || !tending.reading.insert(job) {
            cx.notify();
            return;
        }
        cx.notify();
        let place = pull.place.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let log = cx
                .background_executor()
                .spawn(async move { tend::log(&source, &place, job) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.tending.reading.remove(&job);
                let log = log.map_err(|p| format!("Its log couldn't be read. {}", p.explain()));
                page.tending.logs.insert(job, log);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_failed_again(&mut self, cx: &mut Context<Self>) {
        let Some((source, id, pull)) = self.tend_with() else {
            return;
        };
        let runs = failed_runs(&pull);
        let Some(page) = self.review.as_mut().filter(|p| !p.tending.rerunning) else {
            return;
        };
        if runs.is_empty() {
            return;
        }
        page.tending.rerunning = true;
        cx.notify();
        let place = pull.place.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { tend::run_again(&source, &place, &runs) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.tending.rerunning = false;
                page.show_next = done.is_ok();
                match done {
                    Ok(said) => this.toast(true, said),
                    Err(p) => this.toast(false, format!("They didn't start. {}", p.explain())),
                }
                this.load_review(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_picker(&mut self, pick: Pick, cx: &mut Context<Self>) {
        let Some((source, id, pull)) = self.tend_with() else {
            return;
        };
        let Some(page) = self.review.as_mut() else {
            return;
        };
        if page.tending.picker == Some(pick) {
            page.tending.picker = None;
            cx.notify();
            return;
        }
        page.tending.picker = Some(pick);
        page.tending.choices = None;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    match pick {
                        Pick::Reviewers => tend::reviewers(&source, &pull).map(Choices::People),
                        Pick::Labels => tend::labels(&source, &pull.place).map(Choices::Labels),
                    }
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                if page.tending.picker == Some(pick) {
                    page.tending.choices = Some(found.map_err(|p| p.explain()));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Send one change, then read it again to show it.
    fn tend(
        &mut self,
        change: impl FnOnce(&Source, &Pull) -> Result<String, Problem> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some((source, id, pull)) = self.tend_with() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.tending.changing) else {
            return;
        };
        page.tending.changing = true;
        page.tending.closing = false;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { change(&source, &pull) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.tending.changing = false;
                page.show_next = done.is_ok();
                match done {
                    Ok(said) => this.toast(true, said),
                    Err(p) => this.toast(false, format!("It wasn't changed. {}", p.explain())),
                }
                this.load_review(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn ask_review(&mut self, who: Asked, ask: bool, cx: &mut Context<Self>) {
        self.tend(
            move |source, pull| tend::ask_review(source, &pull.place, &who, ask),
            cx,
        );
    }

    fn put_label(&mut self, name: String, on: bool, cx: &mut Context<Self>) {
        self.tend(
            move |source, pull| tend::set_label(source, &pull.place, &name, on),
            cx,
        );
    }

    /// Who is asked for a review and what they said, its labels, and what
    /// may be done with it besides merging.
    pub(super) fn tend_line(&self, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (muted, fg) = (t.muted_foreground, t.foreground);
        let tending = &page.tending;
        let busy = tending.changing;
        let open = pull.state.is_open();
        let heading = |text: &'static str| {
            div()
                .flex_none()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(text)
        };
        let mut people = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(heading("Reviewers"));
        let mut any = false;
        for (who, color, icon, said) in pull
            .approved
            .iter()
            .map(|w| (w, t.green, IconName::CircleCheck, "approved"))
            .chain(
                pull.against
                    .iter()
                    .map(|w| (w, t.red, IconName::CircleX, "asked for changes")),
            )
        {
            any = true;
            people = people.child(
                div()
                    .id(SharedString::from(format!("review-said-{who}")))
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(icon).size(px(13.)).text_color(color))
                    .child(pill(who.clone(), color, fg))
                    .tooltip(tip_of(format!("{who} {said}"))),
            );
        }
        for (ix, asked) in pull.asked.iter().enumerate() {
            any = true;
            let name = match asked.team {
                true => format!("{} team", asked.who),
                false => asked.who.clone(),
            };
            let take_back = asked.clone();
            people = people.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Icon::new(IconName::CircleDot)
                            .size(px(13.))
                            .text_color(t.yellow),
                    )
                    .child(pill(name.clone(), t.yellow, fg))
                    .when(pull.can_change && open, |d| {
                        d.child(
                            Button::new(("review-unask", ix))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::Close).size(px(11.)))
                                .tooltip(format!("Don't ask {name} for a review any more"))
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ask_review(take_back.clone(), false, cx)
                                })),
                        )
                    }),
            );
        }
        // (Teams that hid their names show only as "waiting".)
        if pull.asked.is_empty() && !pull.waiting.is_empty() {
            any = true;
            people = people.child(
                div()
                    .text_size(zrem(12.))
                    .child(format!("asked of {}", pull.waiting.join(", "))),
            );
        }
        if !any {
            people = people.child(div().text_size(zrem(12.)).text_color(muted).child("none"));
        }
        if pull.can_change && open {
            people = people.child(
                Button::new("review-ask")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Plus).size(px(12.)))
                    .label("Ask…")
                    .tooltip("Ask someone for a review, or ask again")
                    .selected(tending.picker == Some(Pick::Reviewers))
                    .on_click(cx.listener(|this, _, _, cx| this.open_picker(Pick::Reviewers, cx))),
            );
        }
        let mut labels = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(heading("Labels"));
        for label in &pull.labels {
            labels = labels.child(tag(label.name.clone(), rgb(label.color).into(), t));
        }
        if pull.labels.is_empty() {
            labels = labels.child(div().text_size(zrem(12.)).text_color(muted).child("none"));
        }
        if pull.can_label {
            labels = labels.child(
                Button::new("review-labels")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Tag).size(px(12.)))
                    .label("Labels…")
                    .tooltip("Put labels on it or take them off")
                    .selected(tending.picker == Some(Pick::Labels))
                    .on_click(cx.listener(|this, _, _, cx| this.open_picker(Pick::Labels, cx))),
            );
        }
        let mut doing = div().flex().items_center().gap_2().ml_auto();
        if pull.state == State::Draft && pull.can_change {
            doing = doing.child(
                Button::new("review-ready")
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Eye).size(px(13.)))
                    .label("Ready for Review")
                    .tooltip("It stops being a draft, and those asked for a review hear of it")
                    .loading(busy)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tend(|s, p| tend::set_ready(s, p, true), cx)
                    })),
            );
        }
        if pull.state == State::Open && pull.can_change {
            doing = doing.child(
                Button::new("review-draft")
                    .small()
                    .ghost()
                    .label("Back to Draft")
                    .tooltip("It isn't ready after all: it can't be merged until it is again")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tend(|s, p| tend::set_ready(s, p, false), cx)
                    })),
            );
        }
        if open && pull.can_close && !tending.closing {
            doing = doing.child(
                Button::new("review-close")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::CircleX).size(px(13.)))
                    .label("Close…")
                    .tooltip("Close it without merging (it can be opened again)")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = &mut this.review {
                            page.tending.closing = true;
                        }
                        cx.notify();
                    })),
            );
        }
        if pull.state == State::Closed && pull.can_reopen {
            doing = doing.child(
                Button::new("review-reopen")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                    .label("Reopen")
                    .tooltip("Open it again, to review and merge")
                    .loading(busy)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tend(|s, p| tend::set_open(s, p, true), cx)
                    })),
            );
        }
        let mut line = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_1()
                .child(people)
                .child(labels)
                .child(doing),
        );
        if tending.closing && open {
            line = line.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(t.red.opacity(0.10))
                    .text_size(zrem(12.))
                    .child(div().flex_1().min_w_0().child(
                        "Close it without merging? Its branch is kept, and it can be opened again.",
                    ))
                    .child(
                        Button::new("review-close-yes")
                            .small()
                            .danger()
                            .label("Close Pull Request")
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tend(|s, p| tend::set_open(s, p, false), cx)
                            })),
                    )
                    .child(
                        Button::new("review-close-no")
                            .small()
                            .ghost()
                            .label("Keep Open")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = &mut this.review {
                                    page.tending.closing = false;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        if let Some(pick) = tending.picker {
            line = line.child(self.picker(pick, page, pull, cx));
        }
        line
    }

    /// The reviewers or labels to pick from: a click asks or takes back.
    fn picker(&self, pick: Pick, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let busy = page.tending.changing;
        let hint = match pick {
            Pick::Reviewers => {
                "Click someone to ask them for a review; click again to take it back."
            }
            Pick::Labels => "Click a label to put it on; click again to take it off.",
        };
        let mut chips = div().flex().flex_wrap().gap_1();
        match &page.tending.choices {
            None => {
                chips = chips.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(Spinner::new().small())
                        .child("Reading…"),
                )
            }
            Some(Err(why)) => {
                chips = chips.child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(t.red)
                        .child(why.clone()),
                )
            }
            Some(Ok(Choices::People(people))) if people.is_empty() => {
                chips = chips.child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child("Nobody else may review it, as far as this login can see."),
                )
            }
            Some(Ok(Choices::Labels(labels))) if labels.is_empty() => {
                chips = chips.child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child("The repository has no labels."),
                )
            }
            Some(Ok(Choices::People(people))) => {
                for (ix, login) in people.iter().enumerate() {
                    let on = pull.asked.iter().any(|a| !a.team && a.who == *login);
                    let reviewed = pull.approved.contains(login) || pull.against.contains(login);
                    let who = Asked {
                        who: login.clone(),
                        team: false,
                    };
                    let tip = match (on, reviewed) {
                        (true, _) => format!("{login} is asked: click to take it back"),
                        (false, true) => format!("{login} reviewed it: click to ask again"),
                        (false, false) => format!("Ask {login} for a review"),
                    };
                    chips =
                        chips.child(
                            choice(
                                ("review-pick-person", ix),
                                login.clone(),
                                on,
                                None,
                                busy,
                                cx,
                            )
                            .tooltip(tip_of(tip))
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.ask_review(who.clone(), !on, cx),
                            )),
                        );
                }
            }
            Some(Ok(Choices::Labels(labels))) => {
                for (ix, label) in labels.iter().enumerate() {
                    let on = pull.labels.iter().any(|l| l.name == label.name);
                    let name = label.name.clone();
                    chips =
                        chips.child(
                            choice(
                                ("review-pick-label", ix),
                                label.name.clone(),
                                on,
                                Some(rgb(label.color).into()),
                                busy,
                                cx,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.put_label(name.clone(), !on, cx),
                            )),
                        );
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(div().flex_1().min_w_0().child(hint))
                    .when(busy, |d| d.child(Spinner::new().small()))
                    .child(
                        Button::new("review-pick-done")
                            .xsmall()
                            .outline()
                            .label("Done")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = &mut this.review {
                                    page.tending.picker = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("review-pick-list")
                    .max_h(zrem(160.))
                    .overflow_y_scroll()
                    .text_color(fg)
                    .child(chips),
            )
    }

    /// The checks of its newest commit; a failed one's log opens under it.
    pub(super) fn review_checks(
        &self,
        page: &ReviewPage,
        pull: &Pull,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let tending = &page.tending;
        let mut list = div().flex().flex_col();
        if pull.checks.is_empty() {
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(20.))
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child("No checks ran for the newest commit, as far as this login can see."),
            );
        }
        let runs = failed_runs(pull);
        if !runs.is_empty() && pull.state.is_open() {
            let failed = pull.went(Went::Failed);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px(px(16.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(border)
                    .bg(t.red.opacity(0.06))
                    .text_size(zrem(12.))
                    .child(div().flex_1().min_w_0().child(match failed {
                        1 => "1 check failed. Show Log tells why.".to_string(),
                        n => format!("{n} checks failed. Show Log tells why."),
                    }))
                    .child(
                        Button::new("review-rerun")
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                            .label("Re-run Failed Jobs")
                            .tooltip(match runs.len() {
                                1 => "Run the failed jobs again, on the same commit".to_string(),
                                n => format!(
                                    "Run the failed jobs of {n} workflows again, on the same commit"
                                ),
                            })
                            .loading(tending.rerunning)
                            .disabled(tending.rerunning)
                            .on_click(cx.listener(|this, _, _, cx| this.run_failed_again(cx))),
                    ),
            );
        }
        for (ix, check) in pull.checks.iter().enumerate() {
            list = list.child(check_row(ix, check, tending, cx));
            if let Some(job) = check.job.filter(|j| tending.open.contains(j)) {
                let shown = match tending.logs.get(&job) {
                    _ if tending.reading.contains(&job) => div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(muted)
                        .child(Spinner::new().small())
                        .child("Reading its log…"),
                    Some(Ok(log)) => div()
                        .font_family(crate::settings::editor_font())
                        .text_size(zrem(12.))
                        .text_color(fg)
                        .children(log.lines().map(|l| {
                            let red = l.starts_with("Error: ");
                            div()
                                .whitespace_nowrap()
                                .when(red, |d| d.text_color(t.red))
                                .child(SharedString::from(l.to_string()))
                        })),
                    Some(Err(why)) => div().text_color(t.red).child(why.clone()),
                    None => div(),
                };
                list = list.child(
                    div()
                        .id(("review-log", ix))
                        .mx(px(16.))
                        .my(px(6.))
                        .p(px(10.))
                        .max_h(zrem(320.))
                        .overflow_scroll()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(border)
                        .bg(muted.opacity(0.06))
                        .text_size(zrem(12.))
                        .child(shown),
                );
            }
        }
        div()
            .id("review-checks")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }
}

/// One check: how it went, what it is, and what can be done with it.
fn check_row(ix: usize, check: &Check, tending: &Tending, cx: &Context<ThumbiApp>) -> Div {
    let t = cx.theme();
    let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
    let (icon, color) = match check.went {
        Went::Failed => (IconName::CircleX, t.red),
        Went::Missing => (IconName::CircleDashed, t.yellow),
        Went::Running => (IconName::CircleDot, t.yellow),
        Went::Passed => (IconName::CircleCheck, t.green),
        Went::Skipped => (IconName::CircleSlash, muted),
    };
    let name = match check.group.is_empty() {
        true => check.name.clone(),
        false => format!("{} / {}", check.group, check.name),
    };
    let log = check.job.filter(|_| check.went == Went::Failed);
    div()
        .flex()
        .items_center()
        .gap_3()
        .px(px(16.))
        .h(zrem(36.))
        .border_b_1()
        .border_color(border.opacity(0.5))
        .text_size(zrem(13.))
        .child(Icon::new(icon).size(px(15.)).text_color(color))
        .child(div().flex_none().w(zrem(130.)).truncate().child(check.said))
        .child(div().min_w_0().truncate().child(name))
        .when(check.required, |d| d.child(pill("Must pass", t.blue, fg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(check.about.clone()),
        )
        .when_some(log, |d, job| {
            let open = tending.open.contains(&job);
            d.child(
                Button::new(("review-log-button", ix))
                    .xsmall()
                    .outline()
                    .icon(Icon::new(IconName::FileText).size(px(12.)))
                    .label(if open { "Hide Log" } else { "Show Log" })
                    .tooltip("The end of its log, where it failed")
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_log(job, cx))),
            )
        })
        .when_some(check.url.clone(), |d, url| {
            d.child(
                Button::new(("review-check-open", ix))
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::ExternalLink).size(px(12.)))
                    .tooltip("Open it on GitHub")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
        })
}

/// A reviewer or a label to pick, ticked when it is on.
fn choice(
    id: impl Into<ElementId>,
    text: String,
    on: bool,
    color: Option<Hsla>,
    busy: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = cx.theme();
    let color = color.unwrap_or(t.blue);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .px(px(8.))
        .h(zrem(24.))
        .rounded_full()
        .border_1()
        .border_color(if on { color } else { t.border })
        .bg(if on {
            color.opacity(0.18)
        } else {
            t.background
        })
        .text_size(zrem(12.))
        .when(!busy, |d| {
            d.cursor_pointer().hover(|d| d.bg(color.opacity(0.10)))
        })
        .when(busy, |d| d.opacity(0.6))
        .child(
            Icon::new(if on { IconName::Check } else { IconName::Plus })
                .size(px(11.))
                .text_color(if on { color } else { t.muted_foreground }),
        )
        .child(text)
}

/// A tooltip for something that isn't a button.
fn tip_of(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}
