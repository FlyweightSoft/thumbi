//! Working on an issue from its card (child module of `app_board`):
//! commenting, its title and description, labels, who it is assigned to,
//! closing it, and starting on it: a branch in the linked folder, with the
//! issue assigned and moved along. See [`crate::github::issue`] and
//! [`crate::github::checkout::start`].

use gpui_kit::component::input::{Textarea, TextareaState};

use super::*;
use crate::github::checkout;
use crate::github::issue::{self, Now, Setting};
use crate::github::{Label, review, tend};

/// What the page knows for changing its cards.
#[derive(Default)]
pub(super) struct Tending {
    /// What each repository offers: its labels, and who can be assigned.
    offers: HashMap<String, Result<Setting, String>>,
    reading: HashSet<String>,
}

/// What is being written on a card. (Kept by the app, by the issue's id:
/// opening another card or leaving the board doesn't lose it.)
#[derive(Default)]
pub(in crate::app) struct Draft {
    comment: Option<Entity<TextareaState>>,
    edit: Option<Edit>,
}

struct Edit {
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    /// What they were when the editing began.
    was: (String, String),
}

/// The status that says someone is on it, when the card isn't that far
/// along yet.
fn under_way(options: &[(String, String)], current: Option<&str>) -> Option<String> {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let names = ["inprogress", "doing", "indevelopment", "started", "wip"];
    let at = names
        .iter()
        .find_map(|n| options.iter().position(|(o, _)| plain(o) == *n))?;
    let now = current.and_then(|c| options.iter().position(|(o, _)| o == c));
    now.is_none_or(|now| now < at)
        .then(|| options[at].0.clone())
}

/// Whether what a card says can be changed on GitHub.
fn place_of(card: &Card) -> Option<github::pull::Place> {
    issue::place(&card.repo, card.number?)
        .filter(|_| matches!(card.kind, Kind::Issue | Kind::Pull) && !card.content.is_empty())
}

impl ThumbiApp {
    fn board_source(&self) -> Option<Source> {
        let workspace = self.board_workspace()?.clone();
        Some(Source {
            profile: workspace.board.clone().unwrap_or_default().profile,
            workspace,
        })
    }

    fn change_card(&mut self, id: &str, change: impl FnOnce(&mut Card)) {
        if let Some(page) = &mut self.board
            && let Some(project) = &mut page.project
            && let Some(card) = Arc::make_mut(project).cards.iter_mut().find(|c| c.id == id)
        {
            change(card);
        }
    }

    /// Read what the open card's repository offers, once.
    pub(super) fn load_offers(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.board_source() else {
            return;
        };
        let Some(page) = &mut self.board else {
            return;
        };
        let Some(repo) = page
            .card()
            .filter(|c| place_of(c).is_some())
            .map(|c| c.repo.clone())
        else {
            return;
        };
        let known = matches!(page.tending.offers.get(&repo), Some(Ok(_)));
        if known || !page.tending.reading.insert(repo.clone()) {
            return;
        }
        let opening = page.id.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let of = repo.clone();
            let read = cx
                .background_executor()
                .spawn(async move { issue::offers(&source, &of) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(page) = this.board.as_mut().filter(|p| p.id == opening) {
                    page.tending.reading.remove(&repo);
                    page.tending
                        .offers
                        .insert(repo, read.map_err(|p| p.explain()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Change something of a card on GitHub, one thing at a time; `done`
    /// shows it here, and the board is read again.
    fn tend_card<T: Send + 'static>(
        &mut self,
        card: &Card,
        run: impl FnOnce(&Source) -> Result<T, Problem> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.board_source() else {
            return;
        };
        let content = card.content.clone();
        if !self.card_busy.insert(content.clone()) {
            return;
        }
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let did = cx
                .background_executor()
                .spawn(async move { run(&source) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.card_busy.remove(&content);
                match did {
                    Ok(t) => {
                        done(this, t, cx);
                        this.cards_changed(cx);
                    }
                    Err(problem) => this.toast(false, problem.explain()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Show what was changed here, and read what GitHub has now. (Cards
    /// asked for before the change are dropped: see `load_board`.)
    fn cards_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.board {
            page.changes += 1;
        }
        self.regroup_board(cx);
        self.reload_board(cx);
    }

    /// The open card, when it can be changed.
    fn open_card_now(&self) -> Option<Card> {
        self.board.as_ref()?.card().cloned()
    }

    fn set_card_label(&mut self, label: Label, on: bool, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let Some(place) = place_of(&card) else {
            return;
        };
        let (id, name) = (card.id.clone(), label.name.clone());
        self.tend_card(
            &card,
            move |source| tend::set_label(source, &place, &name, on),
            move |this, _, _| {
                this.change_card(&id, |c| {
                    c.labels.retain(|l| l.name != label.name);
                    if on {
                        c.labels.push(label);
                    }
                })
            },
            cx,
        );
    }

    fn assign_card(&mut self, who: String, on: bool, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let Some(place) = place_of(&card) else {
            return;
        };
        let (id, login) = (card.id.clone(), who.clone());
        self.tend_card(
            &card,
            move |source| issue::assign(source, &place, &login, on),
            move |this, _, _| {
                this.change_card(&id, |c| {
                    c.people.retain(|p| *p != who);
                    if on {
                        c.people.push(who);
                    }
                })
            },
            cx,
        );
    }

    fn set_card_now(&mut self, now: Now, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let Some(place) = place_of(&card) else {
            return;
        };
        let (id, n) = (card.id.clone(), place.number);
        self.tend_card(
            &card,
            move |source| issue::set_now(source, &place, now),
            move |this, _, _| {
                let (state, said) = match now {
                    Now::Open => (State::Open, "open again"),
                    Now::Done => (State::Closed, "closed as completed"),
                    Now::NotPlanned => (State::NotPlanned, "closed as not planned"),
                };
                this.change_card(&id, |c| c.state = state);
                this.toast(true, format!("#{n} is {said}."));
            },
            cx,
        );
    }

    // ---- a comment ----

    fn write_card_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let words = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder("Markdown works.")
        });
        words.update(cx, |s, cx| s.focus(window, cx));
        self.card_drafts.entry(card.content).or_default().comment = Some(words);
        cx.notify();
    }

    fn send_card_comment(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let Some(words) = self
            .card_drafts
            .get(&card.content)
            .and_then(|d| d.comment.as_ref())
        else {
            return;
        };
        let body = words.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        let content = card.content.clone();
        let on = content.clone();
        self.tend_card(
            &card,
            move |source| review::say(source, &on, &body),
            move |this, _, _| {
                if let Some(draft) = this.card_drafts.get_mut(&content) {
                    draft.comment = None;
                }
            },
            cx,
        );
    }

    // ---- its title and description ----

    fn edit_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let was = (card.title.clone(), card.body.clone());
        let title = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Title");
            s.set_value(was.0.clone(), window, cx);
            s
        });
        let body = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx)
                .auto_grow(8, 24)
                .placeholder("What it is about, why, and what counts as done. Markdown works.");
            s.set_value(was.1.clone(), window, cx);
            s
        });
        title.update(cx, |s, cx| s.focus(window, cx));
        self.card_drafts.entry(card.content).or_default().edit = Some(Edit { title, body, was });
        cx.notify();
    }

    fn save_card(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let Some(place) = place_of(&card) else {
            return;
        };
        let Some(edit) = self
            .card_drafts
            .get(&card.content)
            .and_then(|d| d.edit.as_ref())
        else {
            return;
        };
        let was = edit.was.clone();
        let to = (
            edit.title.read(cx).value().trim().to_string(),
            edit.body.read(cx).value().to_string(),
        );
        if to.0.is_empty() {
            self.toast(false, "It needs a title.");
            cx.notify();
            return;
        }
        let (id, content, n) = (card.id.clone(), card.content.clone(), place.number);
        let sent = to.clone();
        self.tend_card(
            &card,
            move |source| issue::edit(source, &place, &was, &sent),
            move |this, other, _| {
                let Some(draft) = this.card_drafts.get_mut(&content) else {
                    return;
                };
                match other {
                    None => {
                        draft.edit = None;
                        this.change_card(&id, |c| (c.title, c.body) = to);
                    }
                    // Someone else was faster: nothing of theirs is lost
                    // without it being said.
                    Some(now) => {
                        if let Some(edit) = &mut draft.edit {
                            edit.was = now;
                        }
                        this.toast(
                            false,
                            format!(
                                "#{n} was changed on GitHub since you began, so yours isn't \
                                 saved. Look at it with Open on GitHub. Save again replaces it \
                                 with yours."
                            ),
                        );
                    }
                }
            },
            cx,
        );
    }

    // ---- starting on it ----

    /// A branch for the issue in the linked folder, the issue assigned and
    /// moved along, and the folder in its editor.
    fn start_work(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.open_card_now() else {
            return;
        };
        let (Some(place), Some(source)) = (place_of(&card), self.board_source()) else {
            return;
        };
        let w = &source.workspace;
        let Some((folder, remote)) = checkout::folder_for(&w.code, &card.repo) else {
            let said = format!(
                "No linked folder of {} is a clone of {}. Link one with Link Code on the \
                 workspace's page, then start again.",
                w.name, card.repo
            );
            self.toast(false, said);
            cx.notify();
            return;
        };
        let link = w
            .code
            .iter()
            .find(|l| l.folders().contains(&folder))
            .cloned();
        let Some(page) = &self.board else {
            return;
        };
        let Some(project) = page.project.clone() else {
            return;
        };
        let me = Some(project.login.clone())
            .filter(|me| !me.is_empty() && !card.people.iter().any(|p| p == me));
        let to = project
            .changeable()
            .filter(|_| !page.saving.contains(&card.id))
            .and_then(|f| under_way(&f.ids, card.value(&f.name)));
        let change = to
            .as_deref()
            .and_then(|to| project.change(&card.id, Some(to)));
        let ask = checkout::Start {
            folder,
            remote,
            repo: card.repo.clone(),
            number: place.number,
            title: card.title.clone(),
        };
        let id = card.id.clone();
        self.tend_card(
            &card,
            move |source| {
                // (The branch first: when it can't be made, nothing else is
                // done.)
                let mut said = checkout::start(&ask).map_err(Problem::Other)?;
                let mut fine = true;
                let mut missed = |why: String| {
                    said.push(' ');
                    said.push_str(&why);
                    fine = false;
                };
                let assigned = me.filter(|me| {
                    issue::assign(source, &place, me, true)
                        .map_err(|p| missed(format!("It wasn't assigned to you: {}", p.explain())))
                        .is_ok()
                });
                let moved = change.is_some_and(|change| {
                    github::set_status(source, &change)
                        .map_err(|p| missed(format!("Its status wasn't changed: {}", p.explain())))
                        .is_ok()
                });
                if let Some(link) = link
                    && let Err(why) = link.open_in(link.editor)
                {
                    missed(format!("The editor didn't open: {why}"));
                }
                Ok((said, fine, assigned, moved))
            },
            move |this, (said, fine, assigned, moved), cx| {
                if let Some(me) = assigned {
                    this.change_card(&id, |c| c.people.push(me));
                }
                if let Some(page) = this.board.as_mut().filter(|_| moved)
                    && let Some(project) = &mut page.project
                {
                    Arc::make_mut(project).put(&id, to);
                }
                this.toast(fine, said);
                this.load_branches(cx);
            },
            cx,
        );
    }

    // ---- drawing ----

    pub(super) fn card_busy(&self, card: &Card) -> bool {
        self.card_busy.contains(&card.content)
    }

    /// What can be done with an issue: start on it, close it.
    pub(super) fn card_doing(&self, card: &Card, cx: &mut Context<Self>) -> Option<AnyElement> {
        place_of(card).filter(|_| card.kind == Kind::Issue)?;
        let busy = self.card_busy(card);
        let reviews = self.card_reviews(card, cx);
        let reviewed = !reviews.is_empty();
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(reviews);
        if !card.state.is_open() {
            return Some(
                row.child(
                    Button::new("card-reopen")
                        .small()
                        .outline()
                        .label("Reopen")
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.set_card_now(Now::Open, cx))),
                )
                .into_any_element(),
            );
        }
        Some(
            row.child(
                Button::new("card-start")
                    .small()
                    // (With a pull request open, reviewing comes first.)
                    .when(reviewed, |b| b.outline())
                    .when(!reviewed, |b| b.primary())
                    .icon(Icon::new(IconName::GitBranch).size(px(13.)))
                    .label("Start Work")
                    .tooltip(
                        "Makes its branch in the linked folder, assigns it to you, moves it to \
                         In Progress and opens your editor",
                    )
                    .loading(busy)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.start_work(cx))),
            )
            .child(
                Button::new("card-close-issue")
                    .small()
                    .outline()
                    .label("Close Issue")
                    .dropdown_caret(true)
                    .disabled(busy)
                    .dropdown_menu(|mut menu, _, _| {
                        for (label, now) in [
                            ("As Completed", Now::Done),
                            ("As Not Planned", Now::NotPlanned),
                        ] {
                            menu = menu.item(PopupMenuItem::new(label).on_click(
                                move |_, window, cx| {
                                    with_app(app_of(window, cx), cx, |this, cx| {
                                        this.set_card_now(now, cx)
                                    });
                                },
                            ));
                        }
                        menu
                    }),
            )
            .into_any_element(),
        )
    }

    /// The menu of the repository's labels, the card's ticked.
    pub(super) fn card_labels_menu(&self, page: &BoardPage, card: &Card) -> Option<AnyElement> {
        place_of(card)?;
        let offers = page.tending.offers.get(&card.repo).cloned();
        let has: Vec<String> = card.labels.iter().map(|l| l.name.clone()).collect();
        Some(
            Button::new("card-labels")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::Tag).size(px(12.)))
                .label("Labels…")
                .tooltip("Put labels on it or take them off")
                .disabled(self.card_busy(card))
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.max_h(px(360.)).scrollable(true);
                    let labels = match &offers {
                        Some(Ok(o)) if o.labels.is_empty() => {
                            return menu.label("The repository has no labels.");
                        }
                        Some(Ok(offers)) => &offers.labels,
                        Some(Err(why)) => return menu.label(why.clone()),
                        None => return menu.label("Still being read…"),
                    };
                    for label in labels {
                        let (on, label) = (has.contains(&label.name), label.clone());
                        menu =
                            menu.item(PopupMenuItem::new(label.name.clone()).checked(on).on_click(
                                move |_, window, cx| {
                                    let label = label.clone();
                                    with_app(app_of(window, cx), cx, |this, cx| {
                                        this.set_card_label(label, !on, cx)
                                    });
                                },
                            ));
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    /// The menu of who can be assigned, yourself first.
    pub(super) fn card_people_menu(&self, page: &BoardPage, card: &Card) -> Option<AnyElement> {
        place_of(card)?;
        let offers = page.tending.offers.get(&card.repo).cloned();
        let has = card.people.clone();
        let me = page
            .project
            .as_ref()
            .map(|p| p.login.clone())
            .unwrap_or_default();
        Some(
            Button::new("card-people")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::User).size(px(12.)))
                .label("Assign…")
                .tooltip("Assign it to someone, or take that back")
                .disabled(self.card_busy(card))
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.max_h(px(360.)).scrollable(true);
                    let mut people = match &offers {
                        Some(Ok(offers)) => offers.people.clone(),
                        Some(Err(why)) => return menu.label(why.clone()),
                        None => return menu.label("Still being read…"),
                    };
                    // (Someone assigned who has left can still be taken off.)
                    for p in &has {
                        if !people.contains(p) {
                            people.push(p.clone());
                        }
                    }
                    people.sort_by_key(|p| *p != me);
                    for who in people {
                        let on = has.contains(&who);
                        let shown = match who == me {
                            true => format!("{who} (you)"),
                            false => who.clone(),
                        };
                        menu = menu.item(PopupMenuItem::new(shown).checked(on).on_click(
                            move |_, window, cx| {
                                let who = who.clone();
                                with_app(app_of(window, cx), cx, |this, cx| {
                                    this.assign_card(who, !on, cx)
                                });
                            },
                        ));
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    /// The button that edits its title and description.
    pub(super) fn card_edit_button(&self, card: &Card, cx: &mut Context<Self>) -> Option<Button> {
        place_of(card)?;
        Some(
            crate::ui::icon_button(
                "card-edit",
                IconName::Pencil,
                "Edit its title and description",
            )
            .on_click(cx.listener(|this, _, window, cx| this.edit_card(window, cx))),
        )
    }

    /// Its title and description as they are edited, in place of them.
    pub(super) fn card_editing(&self, card: &Card, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.card_drafts.get(&card.content)?.edit.as_ref()?;
        let border = cx.theme().border;
        let busy = self.card_busy(card);
        let content = card.content.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(Input::new(&edit.title))
                .child(
                    div()
                        .p(px(6.))
                        .rounded(crate::theme::RADIUS_MD)
                        .border_1()
                        .border_color(border)
                        .child(Textarea::new(&edit.body).appearance(false).bordered(false)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("card-save")
                                .small()
                                .primary()
                                .label("Save to GitHub")
                                .loading(busy)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.save_card(cx))),
                        )
                        .child(
                            Button::new("card-edit-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(draft) = this.card_drafts.get_mut(&content) {
                                        draft.edit = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The comment being written, or the button that starts one.
    pub(super) fn card_commenting(
        &self,
        card: &Card,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        place_of(card)?;
        let busy = self.card_busy(card);
        let border = cx.theme().border;
        let words = self
            .card_drafts
            .get(&card.content)
            .and_then(|d| d.comment.as_ref());
        let Some(words) = words else {
            return Some(
                div()
                    .flex()
                    .child(
                        Button::new("card-comment")
                            .small()
                            .outline()
                            .label("Comment")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.write_card_comment(window, cx)
                            })),
                    )
                    .into_any_element(),
            );
        };
        let content = card.content.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .p(px(6.))
                        .rounded(crate::theme::RADIUS_MD)
                        .border_1()
                        .border_color(border)
                        .child(Textarea::new(words).appearance(false).bordered(false)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("card-comment-send")
                                .small()
                                .primary()
                                .label("Send Comment")
                                .loading(busy)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.send_card_comment(cx))),
                        )
                        .child(
                            Button::new("card-comment-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(draft) = this.card_drafts.get_mut(&content) {
                                        draft.comment = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::under_way;

    #[test]
    fn a_card_is_only_moved_forward_to_in_progress() {
        let of = |names: &[&str]| -> Vec<(String, String)> {
            names.iter().map(|n| (n.to_string(), "x".into())).collect()
        };
        let usual = of(&["Todo", "In Progress", "In Review", "Done"]);
        let some = Some("In Progress".to_string());
        assert_eq!(under_way(&usual, None), some);
        assert_eq!(under_way(&usual, Some("Todo")), some);
        for stays in ["In Progress", "In Review", "Done"] {
            assert_eq!(under_way(&usual, Some(stays)), None, "{stays}");
        }
        // Named otherwise, or with a mark before it; and not there at all.
        assert_eq!(
            under_way(&of(&["To do", "🏗 In progress"]), Some("To do")),
            Some("🏗 In progress".into())
        );
        assert_eq!(under_way(&of(&["Backlog", "Shipped"]), None), None);
    }
}
