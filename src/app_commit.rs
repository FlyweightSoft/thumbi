//! Committing from a linked folder (child module of `app`): what changed,
//! which of it to commit, and what the commit says, by hand or by the AI.
//! And, once a branch's pull request is merged, tidying it away. See
//! [`crate::github::commit`] and [`checkout::finish`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::spinner::Spinner;

use super::pulls_view::{count_of, login_of};
use super::*;
use crate::github::Source;
use crate::github::checkout::{self, Branch};
use crate::github::commit::{self, Change, Kind};
use crate::github::create::{self, Merged};
use crate::github::patch::{self, Line};

/// The most files listed, and lines of one shown: more is for an editor.
const MOST_FILES: usize = 300;
const MOST_LINES: usize = 400;
/// The most characters of changes the AI is given.
const TOLD: usize = 60_000;

/// How soon GitHub is asked again if a branch is merged.
const ASK_AGAIN: Duration = Duration::from_secs(30);

/// What GitHub said of a branch.
pub(super) struct Asked {
    /// Its last commit then.
    head: String,
    at: Instant,
    /// Its merged pull request, when everything on it is in that.
    pull: Option<Merged>,
}

/// A file's path, and its changed lines once they are read.
type Shown = (String, Option<Result<Vec<Line>, String>>);

/// What is to be committed, while it is asked.
pub(super) struct CommitForm {
    /// The linked folder.
    path: String,
    /// Which opening of the form this is, for what comes back late.
    id: String,
    branch: Branch,
    files: Option<Result<Vec<Change>, String>>,
    /// The files left out, by path; and those seen so far, as a new one
    /// that may hold a secret starts left out.
    off: HashSet<String>,
    seen: HashSet<String>,
    /// The file whose lines are shown.
    shown: Option<Shown>,
    message: Entity<TextareaState>,
    /// The AI was asked, so its chat is beside the page.
    with_ai: bool,
    busy: bool,
    why: Option<String>,
}

impl CommitForm {
    fn chosen(&self) -> Vec<Change> {
        match &self.files {
            Some(Ok(files)) => (files.iter())
                .filter(|c| !self.off.contains(&c.path))
                .cloned()
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The files as they are now; what was left out stays so.
    fn put(&mut self, files: Result<Vec<Change>, String>) {
        if let Ok(files) = &files {
            for change in files {
                if self.seen.insert(change.path.clone()) && change.secret() {
                    self.off.insert(change.path.clone());
                }
            }
        }
        self.files = Some(files);
    }
}

impl ThumbiApp {
    /// The window is in front again: the folders may have changed in an
    /// editor or a terminal.
    pub(crate) fn back_in_front(&mut self, cx: &mut Context<Self>) {
        if self.collection_ix().is_some() {
            self.load_branches(cx);
            self.read_changes(cx);
        }
    }

    /// The commit form is on screen, and the AI helps with it.
    pub(super) fn commit_with_ai(&self) -> bool {
        self.commit_form.as_ref().is_some_and(|f| f.with_ai)
            && self.collection.is_some()
            && self.board.is_none()
            && self.review.is_none()
            && self.pulls.is_none()
            && self.env_edit.is_none()
    }

    fn ask_commit(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.branches.get(path).cloned().flatten() else {
            return;
        };
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("What this commit does")
        });
        message.update(cx, |st, cx| st.focus(window, cx));
        self.pr_form = None;
        self.commit_form = Some(CommitForm {
            path: path.to_string(),
            id: crate::workspaces::env::new_id(),
            branch,
            files: None,
            off: HashSet::new(),
            seen: HashSet::new(),
            shown: None,
            message,
            with_ai: false,
            busy: false,
            why: None,
        });
        self.read_changes(cx);
        cx.notify();
    }

    pub(super) fn close_commit(&mut self, cx: &mut Context<Self>) {
        if self.commit_form.take().is_some_and(|f| f.with_ai) {
            self.ai_folder(None);
        }
        cx.notify();
    }

    /// Read the open form's files, and the lines of the one shown.
    fn read_changes(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.commit_form.as_ref().filter(|f| !f.busy) else {
            return;
        };
        let (id, folder) = (form.id.clone(), PathBuf::from(&form.path));
        let shown = form.shown.as_ref().map(|(path, _)| path.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (files, lines) = cx
                .background_executor()
                .spawn(async move {
                    let files = commit::changes(&folder);
                    let lines = shown.and_then(|path| {
                        let change = files.as_ref().ok()?.iter().find(|c| c.path == path)?;
                        Some((path, Some(commit::lines(&folder, change))))
                    });
                    (files, lines)
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(form) = this.commit_form.as_mut().filter(|f| f.id == id) else {
                    return;
                };
                form.put(files);
                // (Another may have been opened meanwhile.)
                if form.shown.as_ref().map(|s| &s.0) == lines.as_ref().map(|l| &l.0) {
                    form.shown = lines;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Show a file's changed lines, or hide them again.
    fn show_change(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(form) = self.commit_form.as_mut() else {
            return;
        };
        form.shown = match &form.shown {
            Some((now, _)) if now == path => None,
            _ => Some((path.to_string(), None)),
        };
        if form.shown.is_some() {
            self.read_changes(cx);
        }
        cx.notify();
    }

    /// Commit the chosen files, and push the branch if asked.
    fn commit_chosen(&mut self, push: bool, cx: &mut Context<Self>) {
        let Some(form) = self.commit_form.as_mut().filter(|f| !f.busy) else {
            return;
        };
        let message = form.message.read(cx).value().trim().to_string();
        let chosen = form.chosen();
        form.why = match (chosen.is_empty(), message.is_empty()) {
            (true, _) => Some("Choose at least one file.".into()),
            (_, true) => Some("Say what the commit does.".into()),
            _ => None,
        };
        cx.notify();
        if form.why.is_some() {
            return;
        }
        form.busy = true;
        let (id, folder) = (form.id.clone(), PathBuf::from(&form.path));
        let on = form.branch.name.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    let said = commit::commit(&folder, &on, &chosen, &message)?;
                    if !push {
                        return Ok((true, said));
                    }
                    let pushed = match checkout::branch(&folder).filter(|b| b.name == on) {
                        Some(branch) => checkout::push(&folder, &branch),
                        None => Err(format!("the folder isn't on {on} any more")),
                    };
                    Ok(match pushed {
                        Ok(()) => (true, format!("{said} The branch is pushed to GitHub.")),
                        Err(why) => (false, format!("{said} But the branch isn't pushed: {why}")),
                    })
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let open = this.commit_form.as_mut().filter(|f| f.id == id);
                match done {
                    Ok((fine, said)) => {
                        if open.is_some() {
                            this.close_commit(cx);
                        }
                        this.toast(fine, said);
                    }
                    Err(why) => match open {
                        Some(form) => {
                            form.busy = false;
                            form.why = Some(why);
                            this.read_changes(cx);
                        }
                        None => this.toast(false, format!("Nothing was committed. {why}")),
                    },
                }
                this.load_branches(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ---- the AI ----

    fn write_commit_with_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.commit_form.as_mut() else {
            return;
        };
        if form.chosen().is_empty() {
            form.why = Some("Choose the files it is about first.".into());
            cx.notify();
            return;
        }
        form.with_ai = true;
        form.why = None;
        let folder = PathBuf::from(&form.path);
        let prompt = "Write the message for the commit the user is about to make. First call \
             get_commit_form to see the chosen files, their changes and how this repository's \
             commits are worded. Then put it in the form with fill_commit_message: a first line \
             under 70 characters that says what the commit does, and, only if it helps, an \
             empty line and a few short lines on why. Never commit, stage or change files \
             yourself: the user checks the message and presses Commit.";
        self.ask_ai_in(
            Some(folder),
            prompt.to_string(),
            "Write the commit message".to_string(),
            window,
            cx,
        );
    }

    /// For the AI: what is chosen, and its changes. (Read apart: git takes
    /// a moment.)
    pub(super) fn commit_form_said(
        &self,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.commit_form.as_ref().filter(|_| self.commit_with_ai()) else {
            let _ = reply.send(Err("No commit form is open in Thumbi.".into()));
            return;
        };
        let folder = PathBuf::from(&form.path);
        let chosen = form.chosen();
        let head = format!(
            "Branch: {}\nMessage now: {}\n",
            form.branch.name,
            form.message.read(cx).value()
        );
        cx.background_executor()
            .spawn(async move {
                let said = commit::told(&folder, &chosen, TOLD).map(|changes| {
                    format!(
                        "{head}Latest commits here:\n{}\n\nThe chosen files' changes:\n{changes}",
                        commit::recent(&folder)
                    )
                });
                let _ = reply.send(said);
            })
            .detach();
    }

    /// For the AI: put this in the form. Nothing is committed.
    pub(super) fn fill_commit_message(
        &mut self,
        args: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let with_ai = self.commit_with_ai();
        let Some(form) = self.commit_form.as_mut().filter(|f| with_ai && !f.busy) else {
            return Err("No commit form is open in Thumbi.".into());
        };
        let message = args.get("message").and_then(|m| m.as_str()).unwrap_or("");
        if message.trim().is_empty() {
            return Err("Give the message.".into());
        }
        let message = message.trim().to_string();
        form.message
            .update(cx, |st, cx| st.set_value(message, window, cx));
        self.toast_info("The AI wrote the message. Check it, then Commit.");
        cx.notify();
        Ok(
            "It is in the form. Nothing is committed: the user checks it and presses Commit."
                .into(),
        )
    }

    /// What the AI is told along with each message while the form is open.
    pub(super) fn commit_brief(&self) -> Option<String> {
        let form = self
            .commit_form
            .as_ref()
            .filter(|_| self.commit_with_ai())?;
        Some(format!(
            "You are the assistant inside Thumbi, helping the user word a git commit on {}. \
             Use the `thumbi` MCP tools: get_commit_form to see the chosen files and their \
             changes, and fill_commit_message to write the message. Never commit, stage or \
             change files yourself: the user presses Commit. Keep replies short.",
            form.branch.name
        ))
    }

    // ---- after the merge ----

    /// The merged pull request a folder's branch was for, when everything
    /// on the branch is in it.
    pub(super) fn merged_of(&self, path: &str, branch: &Branch) -> Option<&Merged> {
        let asked = self.merged.get(path)?;
        asked.pull.as_ref().filter(|_| asked.head == branch.head)
    }

    /// Ask GitHub which of these folders' branches are merged.
    pub(super) fn learn_merged(
        &mut self,
        read: &[(String, Option<Branch>)],
        cx: &mut Context<Self>,
    ) {
        let Some(w) = self.collection_ix().map(|ix| self.workspaces[ix].clone()) else {
            return;
        };
        let ask: Vec<(String, Branch)> = read
            .iter()
            .filter_map(|(path, branch)| Some((path.clone(), branch.clone()?)))
            .filter(|(path, b)| {
                let asked = self.merged.get(path).is_some_and(|a| {
                    a.head == b.head && (a.pull.is_some() || a.at.elapsed() < ASK_AGAIN)
                });
                b.name != b.base && !b.repo.is_empty() && !asked
            })
            .collect();
        if ask.is_empty() {
            return;
        }
        let source = Source {
            profile: login_of(&w),
            workspace: w,
        };
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    ask.into_iter()
                        .filter_map(|(path, b)| {
                            // (No answer: asked again another time.)
                            let pull = create::merged(&source, &b.repo, &b.name).ok()?;
                            let folder = std::path::Path::new(&path);
                            let pull = pull.filter(|p| checkout::is_finished(folder, &b, p));
                            let asked = Asked {
                                head: b.head,
                                at: Instant::now(),
                                pull,
                            };
                            Some((path, asked))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.merged.extend(found);
                cx.notify();
            });
        })
        .detach();
    }

    /// Go back to the main branch and remove the merged one.
    fn clean_up(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(branch) = self.branches.get(path).cloned().flatten() else {
            return;
        };
        let Some(pull) = self.merged_of(path, &branch).cloned() else {
            return;
        };
        if !self.syncing.insert(path.to_string()) {
            return;
        }
        cx.notify();
        let at = path.to_string();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let folder = PathBuf::from(&at);
            let done = cx
                .background_executor()
                .spawn(async move { checkout::finish(&folder, &branch, &pull) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.syncing.remove(&at);
                match done {
                    Ok(said) => {
                        this.merged.remove(&at);
                        this.toast(true, said);
                    }
                    Err(why) => this.toast(false, why),
                }
                this.load_branches(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ---- drawing ----

    /// A folder's button to commit, where it has changes.
    pub(super) fn commit_button(
        &self,
        path: &str,
        branch: &Branch,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let asking = self.commit_form.as_ref().is_some_and(|f| f.path == path);
        let at = path.to_string();
        (branch.changes && !asking).then(|| {
            Button::new(("ws-code-commit", ix))
                .small()
                .outline()
                .icon(Icon::new(IconName::GitCommitHorizontal).size(px(13.)))
                .label("Commit")
                .tooltip("See what changed and commit it")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.ask_commit(&at, window, cx)
                }))
        })
    }

    /// "#12 merged", and the button to clean up after it.
    pub(super) fn merged_view(
        &self,
        path: &str,
        branch: &Branch,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let pull = self.merged_of(path, branch)?;
        let busy = self.syncing.contains(path);
        let at = path.to_string();
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(zrem(12.))
                        .text_color(cx.theme().foreground)
                        .child(
                            Icon::new(IconName::GitMerge)
                                .size(px(13.))
                                .text_color(cx.theme().magenta),
                        )
                        .child(format!("#{} merged", pull.number)),
                )
                .child(
                    Button::new(("ws-code-clean", ix))
                        .small()
                        .outline()
                        .label("Clean Up")
                        .tooltip(format!(
                            "Go back to {}, get the latest, and remove {} from this folder",
                            pull.base, branch.name
                        ))
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.clean_up(&at, cx)
                        })),
                ),
        )
    }

    /// The form under a linked folder, while a commit is made in it.
    pub(super) fn commit_form_view(&self, path: &str, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.commit_form.as_ref().filter(|f| f.path == path)?;
        let t = cx.theme();
        let (muted, warning, red) = (t.muted_foreground, t.warning, t.red);
        let (primary, input, background) = (t.primary, t.input, t.background);
        let b = &form.branch;
        let chosen = form.chosen().len();
        let onto_main = b.name == b.base;
        let nothing = matches!(&form.files, Some(Ok(files)) if files.is_empty());
        let files: AnyElement = match &form.files {
            None => div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(Spinner::new().small())
                .child("Reading what changed…")
                .into_any_element(),
            Some(Err(why)) => said(why, red).into_any_element(),
            Some(Ok(_)) if nothing => {
                said("Nothing is changed any more.", muted).into_any_element()
            }
            Some(Ok(files)) => self.commit_files(form, files, cx).into_any_element(),
        };
        let can_push = !onto_main && b.behind == 0;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mx(px(16.))
                .my(px(10.))
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(primary.opacity(0.4))
                .bg(primary.opacity(0.05))
                .child(
                    div()
                        .text_size(zrem(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Commit to {}", b.name)),
                )
                .when(onto_main, |d| {
                    d.child(said(
                        &format!("{} is the main branch: this skips a pull request.", b.name),
                        warning,
                    ))
                })
                .child(files)
                .children(self.commit_lines(form, cx))
                .child(
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(input)
                        .bg(background)
                        .px(px(8.))
                        .py(px(4.))
                        .child(
                            Textarea::new(&form.message)
                                .appearance(false)
                                .bordered(false),
                        ),
                )
                .children(form.why.as_ref().map(|why| {
                    div()
                        .flex()
                        .flex_col()
                        .children(why.lines().map(|line| said(line, red)))
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("ws-commit-ai")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::Sparkles).size(px(13.)))
                                .label("Write with AI")
                                .tooltip(
                                    "The AI reads the chosen files' changes and writes the \
                                     message. You check it before you commit.",
                                )
                                .disabled(form.busy || chosen == 0)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.write_commit_with_ai(window, cx)
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("ws-commit-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .disabled(form.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.close_commit(cx))),
                        )
                        .child({
                            let button = Button::new("ws-commit-do")
                                .small()
                                .label(match chosen {
                                    0 => "Commit".to_string(),
                                    n => format!("Commit {}", count_of(n as u32, "File")),
                                })
                                .loading(form.busy)
                                .disabled(form.busy || chosen == 0)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.commit_chosen(false, cx)),
                                );
                            match can_push {
                                true => button.outline(),
                                false => button.primary(),
                            }
                        })
                        .when(can_push, |d| {
                            d.child(
                                Button::new("ws-commit-push")
                                    .small()
                                    .primary()
                                    .label("Commit and Push")
                                    .disabled(form.busy || chosen == 0)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.commit_chosen(true, cx)),
                                    ),
                            )
                        }),
                ),
        )
    }

    /// The changed files, each to choose and to look at.
    fn commit_files(&self, form: &CommitForm, files: &[Change], cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (muted, green, red, yellow) = (t.muted_foreground, t.green, t.red, t.warning);
        let chosen = form.chosen().len();
        let all = chosen == files.len();
        let mut list = div()
            .id("ws-commit-files")
            .flex()
            .flex_col()
            .max_h(px(220.))
            .overflow_y_scroll();
        for (ix, change) in files.iter().take(MOST_FILES).enumerate() {
            let (kind, color) = match change.kind {
                Kind::New => ("New", green),
                Kind::Edited => ("Edited", muted),
                Kind::Deleted => ("Deleted", red),
                Kind::Conflict => ("Conflict", yellow),
            };
            let (toggled, clicked) = (change.path.clone(), change.path.clone());
            let shown = form.shown.as_ref().is_some_and(|s| s.0 == change.path);
            list = list.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(26.))
                    .px(px(4.))
                    .rounded(px(4.))
                    .when(shown, |d| d.bg(muted.opacity(0.14)))
                    .child(
                        Checkbox::new(("ws-commit-file", ix))
                            .checked(!form.off.contains(&change.path))
                            .disabled(form.busy)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                if let Some(form) = this.commit_form.as_mut() {
                                    match on {
                                        true => form.off.remove(&toggled),
                                        false => form.off.insert(toggled.clone()),
                                    };
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(("ws-commit-look", ix))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .text_size(zrem(12.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(patch::visible(&change.path, false)),
                            )
                            .when(change.secret(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_color(yellow)
                                        .child("may hold passwords or keys"),
                                )
                            })
                            .child(div().flex_1())
                            .children(change.lines.map(|(added, removed)| {
                                div()
                                    .flex_none()
                                    .flex()
                                    .gap_1()
                                    .child(div().text_color(green).child(format!("+{added}")))
                                    .child(div().text_color(red).child(format!("−{removed}")))
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .w(zrem(52.))
                                    .text_right()
                                    .text_color(color)
                                    .child(kind),
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.show_change(&clicked, cx)),
                            ),
                    ),
            );
        }
        let more = files.len().saturating_sub(MOST_FILES);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(4.))
                    .child(
                        Checkbox::new("ws-commit-all")
                            .label(format!(
                                "{chosen} of {} chosen",
                                count_of(files.len() as u32, "file")
                            ))
                            .checked(all)
                            .disabled(form.busy)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                if let Some(form) = this.commit_form.as_mut()
                                    && let Some(Ok(files)) = &form.files
                                {
                                    form.off = match on {
                                        true => HashSet::new(),
                                        false => files.iter().map(|c| c.path.clone()).collect(),
                                    };
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(said("Click a file to see its changes", muted)),
            )
            .child(list)
            .when(more > 0, |d| {
                d.child(said(
                    &format!(
                        "And {}, not listed here.",
                        count_of(more as u32, "more file")
                    ),
                    yellow,
                ))
            })
    }

    /// The lines of the file looked at.
    fn commit_lines(&self, form: &CommitForm, cx: &App) -> Option<AnyElement> {
        let (_, lines) = form.shown.as_ref()?;
        let t = cx.theme();
        let (muted, green, red, blue) = (t.muted_foreground, t.green, t.red, t.blue);
        let lines = match lines {
            None => return Some(said("Reading…", muted).into_any_element()),
            Some(Err(why)) => return Some(said(why, red).into_any_element()),
            Some(Ok(lines)) if lines.is_empty() => {
                return Some(said("It has no lines to show here.", muted).into_any_element());
            }
            Some(Ok(lines)) => lines,
        };
        let endings = patch::mixed_endings(lines);
        let mut body = div()
            .id("ws-commit-lines")
            .max_h(px(280.))
            .overflow_scroll()
            .rounded(px(6.))
            .border_1()
            .border_color(t.border)
            .bg(t.background)
            .py(px(4.))
            .font_family(crate::settings::editor_font())
            .text_size(zrem(12.));
        for line in lines.iter().take(MOST_LINES) {
            let (sign, tint) = match line.kind {
                patch::Kind::Added => ("+", Some(green)),
                patch::Kind::Removed => ("−", Some(red)),
                patch::Kind::Place => ("…", Some(blue)),
                _ => (" ", None),
            };
            let number = line
                .new
                .or(line.old)
                .filter(|_| line.kind != patch::Kind::Place);
            body = body.child(
                div()
                    .flex()
                    .flex_none()
                    .min_w_full()
                    .h(zrem(18.))
                    .line_height(zrem(18.))
                    .whitespace_nowrap()
                    .when_some(tint, |d, tint| d.bg(tint.opacity(0.12)))
                    .child(
                        div()
                            .flex_none()
                            .w(zrem(44.))
                            .text_right()
                            .text_color(muted)
                            .children(number.map(|n| n.to_string())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(zrem(22.))
                            .text_center()
                            .text_color(muted)
                            .child(sign),
                    )
                    .child(patch::visible(&line.text, endings)),
            );
        }
        if lines.len() > MOST_LINES {
            body = body.child(
                div()
                    .px(px(8.))
                    .text_color(muted)
                    .child(format!("… {} more lines", lines.len() - MOST_LINES)),
            );
        }
        Some(body.into_any_element())
    }
}

/// A line of small text.
fn said(text: &str, color: Hsla) -> Div {
    div()
        .text_size(zrem(12.))
        .text_color(color)
        .child(text.to_string())
}
