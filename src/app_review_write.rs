//! Saying something back on the review page (child module of the review
//! page): comments on the lines picked, replies in discussions, comments on
//! the whole pull request, and the review that sends it all. Nothing goes
//! to GitHub until a button that says so is pressed.

use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};

use std::collections::BTreeMap;

use super::*;
use crate::github::review::{self, Draft, Event, Spot};

/// What is being written.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Writing {
    /// A comment on lines of a file.
    Line {
        path: String,
        spot: Spot,
        about: Vec<Line>,
        /// A suggestion block of the lines picked, to start a suggested
        /// change from; empty for lines of the file as it was.
        suggest: String,
    },
    /// A reply in a discussion, by its id.
    Reply(String),
    /// A comment on the whole of it.
    Talk,
}

/// How many lines of code go with a comment, to show it with.
const ABOUT: usize = 4;

/// The key the comments kept for a pull request are under.
fn key_of(place: &Place) -> String {
    format!("{}/{}#{}", place.owner, place.repo, place.number).to_lowercase()
}

fn words(window: &mut Window, cx: &mut Context<ThumbiApp>, hint: &str) -> Entity<TextareaState> {
    let hint = hint.to_string();
    let text = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(3, 12)
            .placeholder(hint)
    });
    text.update(cx, |st, cx| st.focus(window, cx));
    // (Kept as it is written, to come back if the page or Thumbi closes.)
    cx.subscribe(&text, |this, _, ev: &InputEvent, cx| {
        if matches!(ev, InputEvent::Change) {
            this.save_kept(cx);
        }
    })
    .detach();
    text
}

/// A box to write in.
fn writing_field(text: &Entity<TextareaState>, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .w_full()
        .rounded(px(6.))
        .border_1()
        .border_color(t.input)
        .bg(t.background)
        .px(px(8.))
        .py(px(4.))
        .text_size(zrem(13.))
        .child(Textarea::new(text).appearance(false).bordered(false))
}

/// What was written on a pull request's page and not sent: the box open
/// then, and what the review says.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(in crate::app) struct Unsent {
    writing: Option<(Writing, String)>,
    review: Option<(Event, String)>,
}

/// What is kept on disk: comments for reviews, and what wasn't sent.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct KeptFile {
    comments: BTreeMap<String, Vec<Draft>>,
    unsent: BTreeMap<String, Unsent>,
}

fn kept_path() -> std::path::PathBuf {
    crate::db::connections_path().with_file_name("review_drafts.json")
}

/// What was kept, as Thumbi starts.
pub(in crate::app) fn read_kept() -> (HashMap<String, Vec<Draft>>, HashMap<String, Unsent>) {
    let file: KeptFile = std::fs::read_to_string(kept_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    (
        file.comments.into_iter().collect(),
        file.unsent.into_iter().collect(),
    )
}

impl ThumbiApp {
    /// Keep what the open page has written, then all of it on disk.
    pub(super) fn save_kept(&mut self, cx: &App) {
        if let Some(page) = &self.review
            && let Some(place) = &page.place
        {
            let said = |text: &Entity<TextareaState>| {
                let words = text.read(cx).value().to_string();
                (!words.trim().is_empty()).then_some(words)
            };
            let unsent = Unsent {
                writing: (page.writing.as_ref())
                    .and_then(|(w, text)| Some((w.clone(), said(text)?))),
                review: (page.finishing.as_ref()).and_then(|(e, text)| Some((*e, said(text)?))),
            };
            match unsent == Unsent::default() {
                true => self.review_unsent.remove(&key_of(place)),
                false => self.review_unsent.insert(key_of(place), unsent),
            };
        }
        let file = KeptFile {
            comments: (self.review_drafts.iter())
                .filter(|(_, d)| !d.is_empty())
                .map(|(k, d)| (k.clone(), d.clone()))
                .collect(),
            unsent: (self.review_unsent.iter())
                .map(|(k, u)| (k.clone(), u.clone()))
                .collect(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&file) {
            let _ = std::fs::write(kept_path(), text);
        }
    }

    /// Open again what was written on this pull request and not sent.
    pub(super) fn bring_back_unsent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.review.as_ref().and_then(|p| p.place.clone()) else {
            return;
        };
        let Some(unsent) = self.review_unsent.get(&key_of(&place)).cloned() else {
            return;
        };
        let refill = |hint: &str, said: &str, window: &mut Window, cx: &mut Context<Self>| {
            let text = words(window, cx, hint);
            text.update(cx, |st, cx| st.set_value(said.to_string(), window, cx));
            text
        };
        let writing = unsent.writing.map(|(writing, said)| {
            let hint = match writing {
                Writing::Line { .. } => "Your comment on these lines",
                Writing::Reply(_) => "Your reply",
                Writing::Talk => "Your comment on the pull request",
            };
            (writing, refill(hint, &said, window, cx))
        });
        let review = unsent.review.map(|(event, said)| {
            (
                event,
                refill("What you say with the review", &said, window, cx),
            )
        });
        let Some(page) = &mut self.review else {
            return;
        };
        if let Some((writing, _)) = &writing {
            match writing {
                Writing::Line { path, .. } => {
                    page.tab = Tab::Changes;
                    page.file = Some(path.clone());
                }
                _ => page.tab = Tab::Talk,
            }
        }
        page.writing = writing;
        page.finishing = review;
        self.save_kept(cx);
        self.toast_info("What you wrote and didn't send is back.");
    }

    /// The comments on lines kept for the open pull request's review.
    pub(super) fn drafts(&self) -> &[Draft] {
        self.review
            .as_ref()
            .and_then(|p| p.place.as_ref())
            .and_then(|place| self.review_drafts.get(&key_of(place)))
            .map_or(&[], Vec::as_slice)
    }

    /// Something typed into is focused: its keys aren't the page's.
    pub(super) fn writing_focused(&self, window: &Window, cx: &App) -> bool {
        let Some(page) = &self.review else {
            return false;
        };
        page.writing
            .iter()
            .map(|(_, text)| text)
            .chain(page.finishing.iter().map(|(_, text)| text))
            .any(|text| text.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    /// Words are written and not sent.
    pub(super) fn unsent(&self, cx: &App) -> bool {
        let Some(page) = &self.review else {
            return false;
        };
        page.writing
            .iter()
            .map(|(_, text)| text)
            .chain(page.finishing.iter().map(|(_, text)| text))
            .any(|text| !text.read(cx).value().trim().is_empty())
    }

    /// Write a comment on the lines picked.
    pub(super) fn comment_on_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = &self.review else {
            return;
        };
        let (Some(file), Some(shown), Some((a, b))) = (page.file(), &page.shown, page.picked)
        else {
            return;
        };
        if page.scope != super::Scope::All {
            self.toast(
                false,
                "Comments go on all the changes: pick All Changes to comment on these lines.",
            );
            cx.notify();
            return;
        }
        let Some(patch) = &file.lines else {
            self.toast(false, "GitHub sent no changes of this file to comment on.");
            cx.notify();
            return;
        };
        let (from, to) = (a.min(b), a.max(b));
        match review::spot(patch, &shown.lines, from, to) {
            Err(why) => self.toast(false, why),
            Ok(spot) => {
                let path = file.path.clone();
                let mut about: Vec<Line> = shown.lines[from..=to]
                    .iter()
                    .filter(|l| l.kind != patch::Kind::Place)
                    .cloned()
                    .collect();
                let suggest = match spot.old_side {
                    true => String::new(),
                    false => review::suggestion_of(&about),
                };
                about.drain(..about.len().saturating_sub(ABOUT));
                let text = words(window, cx, "Your comment on these lines");
                if let Some(page) = &mut self.review {
                    let writing = Writing::Line {
                        path,
                        spot,
                        about,
                        suggest,
                    };
                    page.writing = Some((writing, text));
                }
            }
        }
        cx.notify();
    }

    /// Put a suggested change of the lines picked into the comment, to
    /// edit into what they should be.
    fn suggest_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((Writing::Line { suggest, .. }, text)) =
            self.review.as_ref().and_then(|p| p.writing.clone())
        else {
            return;
        };
        if suggest.is_empty() {
            return;
        }
        text.update(cx, |st, cx| {
            let now = st.value().to_string();
            let joined = match now.trim_end().is_empty() {
                true => suggest.clone(),
                false => format!("{}\n\n{suggest}", now.trim_end()),
            };
            st.set_value(joined, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    /// Commit what a comment in this discussion suggests.
    fn apply_suggestion(&mut self, tix: usize, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.sending) else {
            return;
        };
        let (Some(pull), Some(profile)) = (page.pull.clone(), page.profile.clone()) else {
            return;
        };
        let Some(thread) = pull.threads.get(tix).cloned() else {
            return;
        };
        let Some((with, by)) = suggested_in(&thread) else {
            return;
        };
        page.sending = true;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { review::apply(&source, &pull, &thread, &with, &by) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.sending = false;
                page.show_next = done.is_ok();
                match done {
                    Ok(said) => this.toast(true, said),
                    Err(problem) => this.toast(
                        false,
                        format!("The suggestion wasn't committed. {}", problem.explain()),
                    ),
                }
                this.load_review(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reply_in(&mut self, thread: String, window: &mut Window, cx: &mut Context<Self>) {
        let text = words(window, cx, "Your reply");
        if let Some(page) = &mut self.review {
            page.writing = Some((Writing::Reply(thread), text));
        }
        cx.notify();
    }

    fn comment_on_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = words(window, cx, "Your comment on the pull request");
        if let Some(page) = &mut self.review {
            page.writing = Some((Writing::Talk, text));
        }
        cx.notify();
    }

    fn stop_writing(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.review.as_mut().filter(|p| !p.sending) {
            page.writing = None;
        }
        self.save_kept(cx);
        cx.notify();
    }

    /// What is written, if anything is.
    fn written(&self, cx: &App) -> Option<String> {
        let (_, text) = self.review.as_ref()?.writing.as_ref()?;
        let words = text.read(cx).value().trim().to_string();
        (!words.is_empty()).then_some(words)
    }

    /// Keep the comment on lines for the review, to send with it.
    fn keep_for_review(&mut self, cx: &mut Context<Self>) {
        let Some(body) = self.written(cx) else {
            self.toast(false, "Write something first.");
            cx.notify();
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.sending) else {
            return;
        };
        let (
            Some((
                Writing::Line {
                    path, spot, about, ..
                },
                _,
            )),
            Some(place),
        ) = (page.writing.take(), page.place.clone())
        else {
            return;
        };
        let kept = self.review_drafts.entry(key_of(&place)).or_default();
        kept.push(Draft {
            path,
            spot,
            body,
            about,
        });
        let n = kept.len();
        self.save_kept(cx);
        self.toast_info(match n {
            1 => "Kept for your review. Finish Review sends it.".to_string(),
            n => format!("Kept for your review: {n} comments. Finish Review sends them."),
        });
        cx.notify();
    }

    fn remove_draft(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(place) = self.review.as_ref().and_then(|p| p.place.clone()) else {
            return;
        };
        if let Some(kept) = self.review_drafts.get_mut(&key_of(&place))
            && ix < kept.len()
        {
            kept.remove(ix);
        }
        self.save_kept(cx);
        cx.notify();
    }

    /// Send what is written now: a comment on lines on its own, a reply, or
    /// a comment on the whole of it.
    fn send_written(&mut self, cx: &mut Context<Self>) {
        let Some(body) = self.written(cx) else {
            self.toast(false, "Write something first.");
            cx.notify();
            return;
        };
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.sending) else {
            return;
        };
        let (Some((writing, _)), Some(pull), Some(profile)) = (
            page.writing.clone(),
            page.pull.clone(),
            page.profile.clone(),
        ) else {
            return;
        };
        page.sending = true;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let sent = cx
                .background_executor()
                .spawn(async move {
                    match writing {
                        Writing::Line {
                            path, spot, about, ..
                        } => {
                            let draft = Draft {
                                path,
                                spot,
                                body: body.clone(),
                                about,
                            };
                            review::send(&source, &pull, Event::Comment, "", &[draft])
                                .map(|_| "Your comment is sent.".to_string())
                        }
                        Writing::Reply(thread) => review::reply(&source, &thread, &body)
                            .map(|()| "Your reply is sent.".to_string()),
                        Writing::Talk => review::comment(&source, &pull, &body)
                            .map(|()| "Your comment is sent.".to_string()),
                    }
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.sending = false;
                match sent {
                    Ok(said) => {
                        page.writing = None;
                        this.save_kept(cx);
                        this.toast(true, said);
                        this.load_review(false, cx);
                    }
                    // (What was written stays, to send again.)
                    Err(problem) => {
                        this.toast(false, format!("It wasn't sent. {}", problem.explain()))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask what the review comes to (or stop asking).
    pub(super) fn ask_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.review.as_ref().is_some_and(|p| p.finishing.is_some());
        let text = (!open).then(|| words(window, cx, "What you say with the review"));
        if let Some(page) = self.review.as_mut().filter(|p| !p.sending) {
            page.finishing = text.map(|text| (Event::Comment, text));
        }
        self.save_kept(cx);
        cx.notify();
    }

    fn set_finish(&mut self, event: Event, cx: &mut Context<Self>) {
        if let Some((now, _)) = self.review.as_mut().and_then(|p| p.finishing.as_mut()) {
            *now = event;
        }
        self.save_kept(cx);
        cx.notify();
    }

    /// Send the review, with the comments kept for it.
    fn send_review(&mut self, cx: &mut Context<Self>) {
        let drafts = self.drafts().to_vec();
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_ref().filter(|p| !p.sending) else {
            return;
        };
        let (Some((event, text)), Some(pull), Some(profile), Some(place)) = (
            page.finishing.clone(),
            page.pull.clone(),
            page.profile.clone(),
            page.place.clone(),
        ) else {
            return;
        };
        let body = text.read(cx).value().trim().to_string();
        let lacking = match event {
            Event::Changes if body.is_empty() => Some("Say what should change."),
            Event::Comment if body.is_empty() && drafts.is_empty() => {
                Some("Write something, or comment on lines first.")
            }
            _ => None,
        };
        if let Some(why) = lacking {
            self.toast(false, why);
            cx.notify();
            return;
        }
        let id = page.id.clone();
        if let Some(page) = &mut self.review {
            page.sending = true;
        }
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let sent = cx
                .background_executor()
                .spawn(async move { review::send(&source, &pull, event, &body, &drafts) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.sending = false;
                match sent {
                    Ok(said) => {
                        page.finishing = None;
                        this.review_drafts.remove(&key_of(&place));
                        this.save_kept(cx);
                        this.toast(true, said);
                        this.load_review(false, cx);
                        this.board_follows(cx);
                    }
                    Err(problem) => this.toast(
                        false,
                        format!("The review wasn't sent. {}", problem.explain()),
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Mark a discussion resolved, or open it again.
    fn resolve_thread(&mut self, thread: String, resolved: bool, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.sending) else {
            return;
        };
        let Some(profile) = page.profile.clone() else {
            return;
        };
        page.sending = true;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { review::resolve(&source, &thread, resolved) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.sending = false;
                match done {
                    Ok(()) => {
                        this.toast(
                            true,
                            match resolved {
                                true => "Marked resolved.",
                                false => "Open again.",
                            },
                        );
                        this.load_review(false, cx);
                    }
                    Err(problem) => {
                        this.toast(false, format!("It didn't change. {}", problem.explain()))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- drawing ----

    /// The buttons under what is being written.
    fn writing_buttons(&self, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Div {
        let busy = page.sending;
        let line = matches!(page.writing, Some((Writing::Line { .. }, _)));
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        if let Some((Writing::Line { suggest, .. }, _)) = &page.writing
            && !suggest.is_empty()
        {
            row = row.child(
                Button::new("review-write-suggest")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::Pencil).size(px(13.)))
                    .label("Suggest Change")
                    .tooltip(
                        "Put these lines into the comment as a suggestion: change them to what \
                         they should be, and the author can apply it with one click",
                    )
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.suggest_change(window, cx))),
            );
        }
        if line {
            row = row
                .child(
                    Button::new("review-write-keep")
                        .small()
                        .primary()
                        .label("Add to Review")
                        .tooltip("Kept here until you finish the review: then all go at once")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.keep_for_review(cx))),
                )
                .child(
                    Button::new("review-write-now")
                        .small()
                        .outline()
                        .label("Comment Now")
                        .tooltip(match pull.pending {
                            true => "You have a review started on GitHub: send or discard it there first",
                            false => "Sends this comment on its own, now",
                        })
                        .loading(busy)
                        .disabled(busy || pull.pending)
                        .on_click(cx.listener(|this, _, _, cx| this.send_written(cx))),
                );
        } else {
            let label = match page.writing {
                Some((Writing::Reply(_), _)) => "Reply",
                _ => "Comment",
            };
            row = row.child(
                Button::new("review-write-send")
                    .small()
                    .primary()
                    .label(label)
                    .loading(busy)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.send_written(cx))),
            );
        }
        row.child(
            Button::new("review-write-cancel")
                .small()
                .ghost()
                .label("Cancel")
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| this.stop_writing(cx))),
        )
    }

    /// The comment being written on lines of this file, if one is.
    pub(super) fn line_writer(
        &self,
        page: &ReviewPage,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (
            Writing::Line {
                path: of,
                spot,
                about,
                ..
            },
            text,
        ) = page.writing.as_ref()?
        else {
            return None;
        };
        if of != path {
            return None;
        }
        let pull = page.pull.as_ref()?;
        let buttons = self.writing_buttons(page, pull, cx);
        let t = cx.theme();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p(px(10.))
                .rounded(crate::theme::RADIUS_MD)
                .border_1()
                .border_color(t.primary.opacity(0.5))
                .bg(t.primary.opacity(0.05))
                .child(
                    div()
                        .text_size(zrem(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Comment on {}", spot.lines())),
                )
                .child(code_of(about, cx))
                .child(writing_field(text, cx))
                .child(buttons),
        )
    }

    /// A comment kept for the review.
    pub(super) fn draft_card(&self, ix: usize, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let remove = Button::new(("review-draft-remove", ix))
            .small()
            .ghost()
            .label("Remove")
            .on_click(cx.listener(move |this, _, _, cx| this.remove_draft(ix, cx)));
        let t = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(10.))
            .rounded(crate::theme::RADIUS_MD)
            .border_1()
            .border_color(t.primary.opacity(0.35))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(zrem(12.))
                    .text_color(t.muted_foreground)
                    .child(div().min_w_0().truncate().child(draft.spot.lines()))
                    .child(pill("Not sent yet", t.primary, t.foreground))
                    .child(div().flex_1())
                    .child(remove),
            )
            .child(markdown(
                format!("review-draft-{ix}-{}", draft.body.len()),
                &draft.body,
            ))
    }

    /// Under a discussion: answering it, or what can be done with it.
    pub(super) fn thread_actions(
        &self,
        page: &ReviewPage,
        tix: usize,
        thread: &Thread,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let pull = page.pull.as_ref()?;
        if let Some((Writing::Reply(id), text)) = &page.writing
            && *id == thread.id
        {
            let buttons = self.writing_buttons(page, pull, cx);
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(writing_field(text, cx))
                    .child(buttons),
            );
        }
        let can_apply = pull.can_edit
            && pull.state == State::Open
            && !thread.outdated
            && !thread.old_side
            && suggested_in(thread).is_some();
        if thread.id.is_empty()
            || !(thread.can_reply || thread.can_resolve || thread.can_unresolve || can_apply)
        {
            return None;
        }
        let busy = page.sending;
        let mut row = div().flex().items_center().gap_1();
        if can_apply {
            row = row.child(
                Button::new(("review-apply", tix))
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::Check).size(px(13.)))
                    .label("Apply Suggestion")
                    .tooltip(format!(
                        "Commit the suggested change to {} on GitHub",
                        pull.branch
                    ))
                    .loading(busy)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.apply_suggestion(tix, cx)
                    })),
            );
        }
        if thread.can_reply {
            let id = thread.id.clone();
            row = row.child(
                Button::new(("review-reply", tix))
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Reply).size(px(13.)))
                    .label("Reply")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.reply_in(id.clone(), window, cx)
                    })),
            );
        }
        let resolve = match thread.resolved {
            false if thread.can_resolve => {
                Some((true, "Resolve", "Mark it resolved: it's dealt with"))
            }
            true if thread.can_unresolve => {
                Some((false, "Open Again", "It isn't dealt with after all"))
            }
            _ => None,
        };
        if let Some((to, label, tip)) = resolve {
            let id = thread.id.clone();
            row = row.child(
                Button::new(("review-resolve", tix))
                    .small()
                    .ghost()
                    .label(label)
                    .tooltip(tip)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.resolve_thread(id.clone(), to, cx)
                    })),
            );
        }
        Some(row)
    }

    /// At the end of the conversation: a comment on the whole of it.
    pub(super) fn talk_writer(&self, page: &ReviewPage, cx: &mut Context<Self>) -> AnyElement {
        let Some(pull) = page.pull.clone() else {
            return div().into_any_element();
        };
        match &page.writing {
            Some((Writing::Talk, text)) => {
                let buttons = self.writing_buttons(page, &pull, cx);
                div()
                    .pt(px(12.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(zrem(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Comment on the pull request"),
                    )
                    .child(writing_field(text, cx))
                    .child(buttons)
                    .into_any_element()
            }
            _ => div()
                .pt(px(12.))
                .pb(px(20.))
                .flex()
                .child(
                    Button::new("review-talk-write")
                        .small()
                        .outline()
                        .icon(Icon::new(IconName::MessageSquare).size(px(13.)))
                        .label("Write a Comment")
                        .disabled(page.sending)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.comment_on_all(window, cx)),
                        ),
                )
                .into_any_element(),
        }
    }

    /// The button that opens the review, beside how it stands.
    pub(super) fn review_button(
        &self,
        page: &ReviewPage,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        if page.finishing.is_some() {
            return None;
        }
        let pull = page.pull.as_ref()?;
        let kept = self.drafts().len();
        if pull.state != State::Open && kept == 0 {
            return None;
        }
        let button = Button::new("review-finish")
            .small()
            .icon(Icon::new(IconName::MessageSquare).size(px(13.)))
            .on_click(cx.listener(|this, _, window, cx| this.ask_finish(window, cx)));
        Some(match kept {
            0 => button.outline().label("Review…").tooltip(
                "Comment, approve or request changes. Pick lines first to comment on them.",
            ),
            n => button
                .primary()
                .label(format!("Finish Review · {n}"))
                .tooltip(format!("{} wait to be sent", count(n, "comment"))),
        })
    }

    /// The review being finished: what it comes to, what is said, and the
    /// button that sends it.
    pub(super) fn finish_panel(
        &self,
        page: &ReviewPage,
        pull: &Pull,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (event, text) = page.finishing.as_ref()?;
        let event = *event;
        let kept = self.drafts().len();
        let own = pull.author.eq_ignore_ascii_case(&pull.login);
        let open = pull.state == State::Open;
        let busy = page.sending;
        let mut ways = div().flex().flex_wrap().gap_1();
        for (ix, way) in [Event::Comment, Event::Approve, Event::Changes]
            .into_iter()
            .enumerate()
        {
            let allowed = way == Event::Comment || (open && !own);
            let button = Button::new(("review-finish-way", ix))
                .small()
                .outline()
                .label(way.label())
                .disabled(!allowed || busy)
                .on_click(cx.listener(move |this, _, _, cx| this.set_finish(way, cx)));
            ways = ways.child(match way == event {
                true => button
                    .icon(Icon::new(IconName::Check).size(px(13.)))
                    .selected(true),
                false => button,
            });
        }
        let mut said = vec![event.said().to_string()];
        if own {
            said.push("It's your own pull request: GitHub lets you comment, not approve.".into());
        }
        said.push(match kept {
            0 => "No comments on lines go with it.".to_string(),
            n => format!("{} on lines go with it.", count(n, "comment")),
        });
        let send = Button::new("review-finish-send")
            .small()
            .primary()
            .label(match event {
                Event::Comment => "Send Review",
                Event::Approve => "Approve",
                Event::Changes => "Request Changes",
            })
            .loading(busy)
            .disabled(busy || pull.pending)
            .on_click(cx.listener(|this, _, _, cx| this.send_review(cx)));
        let cancel = Button::new("review-finish-cancel")
            .small()
            .ghost()
            .label("Cancel")
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.ask_finish(window, cx)));
        let t = cx.theme();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .mt_1()
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.primary.opacity(0.5))
            .bg(t.primary.opacity(0.05))
            .child(
                div()
                    .text_size(zrem(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Your review of #{}", pull.place.number)),
            )
            .child(ways)
            .child(writing_field(text, cx))
            .child(
                div()
                    .text_size(zrem(12.))
                    .text_color(t.foreground)
                    .child(said.join(" ")),
            );
        if pull.pending {
            panel = panel.child(div().text_size(zrem(12.)).text_color(t.red).child(
                "You have a review started on GitHub that isn't sent: GitHub takes no other \
                 until it is sent or discarded there.",
            ));
        }
        Some(panel.child(div().flex().gap_2().child(send).child(cancel)))
    }
}

/// The code a comment is about, as it shows with it.
/// The newest suggestion in a discussion, and who made it.
fn suggested_in(thread: &Thread) -> Option<(String, String)> {
    thread
        .comments
        .iter()
        .rev()
        .find_map(|c| review::suggestion(&c.body).map(|with| (with, c.author.clone())))
}

pub(super) fn code_of(lines: &[Line], cx: &App) -> Div {
    let t = cx.theme();
    let mut code = div()
        .w_full()
        .overflow_hidden()
        .rounded(crate::theme::RADIUS_SM)
        .font_family(crate::settings::editor_font())
        .text_size(zrem(12.));
    for line in lines {
        let (sign, tint) = sign(line, t);
        code = code.child(
            div()
                .w_full()
                .px_2()
                .whitespace_nowrap()
                .truncate()
                .when_some(tint, |d, tint| d.bg(tint.opacity(0.13)))
                .child(format!("{sign} {}", patch::visible(&line.text, false))),
        );
    }
    code
}

#[cfg(test)]
mod tests {
    use super::{KeptFile, Unsent, Writing};
    use crate::github::patch::{Kind, Line};
    use crate::github::review::{Draft, Event, Spot};

    #[test]
    fn what_wasnt_sent_is_read_back_as_it_was_kept() {
        let spot = Spot {
            line: 7,
            old_side: false,
            start: Some((5, false)),
        };
        let about = vec![Line {
            kind: Kind::Added,
            old: None,
            new: Some(7),
            text: "let x = 1;".into(),
        }];
        let mut file = KeptFile::default();
        file.comments.insert(
            "acme/web#41".into(),
            vec![Draft {
                path: "a.rs".into(),
                spot: spot.clone(),
                body: "Why?".into(),
                about: about.clone(),
            }],
        );
        let unsent = Unsent {
            writing: Some((
                Writing::Line {
                    path: "a.rs".into(),
                    spot,
                    about,
                    suggest: String::new(),
                },
                "Half a thought".into(),
            )),
            review: Some((Event::Changes, "Nearly there".into())),
        };
        file.unsent.insert("acme/web#41".into(), unsent.clone());
        let text = serde_json::to_string(&file).unwrap();
        let back: KeptFile = serde_json::from_str(&text).unwrap();
        assert_eq!(back.unsent["acme/web#41"], unsent);
        assert_eq!(back.comments["acme/web#41"][0].body, "Why?");
        // (A file of an older Thumbi, or half of one, still reads.)
        let old: KeptFile = serde_json::from_str("{\"comments\": {}}").unwrap();
        assert!(old.unsent.is_empty());
    }
}
