//! A new issue: written by hand, or by the AI from a few words, then made
//! on GitHub and put on the workspace's board. Nothing reaches GitHub until
//! Create Issue is pressed; the AI only fills the form in. Child module of
//! `app`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_kit::component::Selectable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::spinner::Spinner;
use serde::{Deserialize, Serialize};

use super::board_view::{markdown, tag};
use super::*;
use crate::github::Source;
use crate::github::issue::{self, NewIssue, Setting};

#[path = "app_speech.rs"]
mod speaking;

/// The form, while it is open.
pub(super) struct IssueForm {
    /// The workspace, by id.
    pub(super) workspace: String,
    /// Which opening of the form this is, for what comes back late.
    id: String,
    repos: Vec<String>,
    repo: String,
    /// What the AI is to write it from.
    ask: Entity<InputState>,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    labels: Vec<String>,
    people: Vec<String>,
    /// The board column to put it in, by name.
    column: Option<String>,
    setting: Option<Result<Setting, String>>,
    reading: bool,
    creating: bool,
    preview: bool,
    speech: speaking::Speech,
    _subs: Vec<Subscription>,
}

/// What is kept of a form not sent, by workspace.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    repo: String,
    ask: String,
    title: String,
    body: String,
    labels: Vec<String>,
    people: Vec<String>,
    column: Option<String>,
}

fn kept_path() -> PathBuf {
    crate::db::connections_path().with_file_name("issue_drafts.json")
}

fn read_kept() -> BTreeMap<String, Kept> {
    std::fs::read_to_string(kept_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_kept(all: &BTreeMap<String, Kept>) {
    if let Ok(text) = serde_json::to_string_pretty(all) {
        let _ = std::fs::write(kept_path(), text);
    }
}

/// Open issues whose titles share words with `title`: it may be one
/// already.
fn alike<'a>(title: &str, recent: &'a [(u64, String)]) -> Vec<&'a (u64, String)> {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4)
            .map(str::to_lowercase)
            .collect()
    };
    let mine = words(title);
    if mine.is_empty() {
        return Vec::new();
    }
    recent
        .iter()
        .filter(|(_, other)| {
            let theirs = words(other);
            let shared = mine.iter().filter(|w| theirs.contains(w)).count();
            shared >= 2 || (shared == 1 && mine.len() == 1)
        })
        .take(3)
        .collect()
}

impl ThumbiApp {
    /// Open the form for the workspace in front.
    pub(super) fn new_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| self.workspaces[ix].clone()) else {
            return;
        };
        let mut repos: Vec<String> = pulls_view::repos_of(&w)
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        if let Some(project) = self.board_project() {
            for card in &project.cards {
                if !card.repo.is_empty()
                    && !repos.iter().any(|r| r.eq_ignore_ascii_case(&card.repo))
                {
                    repos.push(card.repo.clone());
                }
            }
        }
        if repos.is_empty() {
            self.toast(
                false,
                "Link a code folder that has a GitHub remote, or add a repository on Pull \
                 Requests, to make issues in.",
            );
            cx.notify();
            return;
        }
        let kept = read_kept().remove(&w.id).unwrap_or_default();
        let repo = match repos.iter().find(|r| r.eq_ignore_ascii_case(&kept.repo)) {
            Some(r) => r.clone(),
            None => repos[0].clone(),
        };
        let ask = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("In a few words, in any language: \"csv export for query results\"")
        });
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(8, 30)
                .placeholder("What it is about, why, and what counts as done. Markdown works.")
        });
        ask.update(cx, |s, cx| s.set_value(kept.ask.clone(), window, cx));
        title.update(cx, |s, cx| s.set_value(kept.title.clone(), window, cx));
        body.update(cx, |s, cx| s.set_value(kept.body.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(
                &ask,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { .. } => this.write_issue_with_ai(window, cx),
                    InputEvent::Change => this.keep_issue(cx),
                    _ => {}
                },
            ),
            cx.subscribe(&title, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.keep_issue(cx);
                    cx.notify();
                }
            }),
            cx.subscribe(&body, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.keep_issue(cx);
                }
            }),
        ];
        let empty = kept.ask.is_empty() && kept.title.is_empty() && kept.body.is_empty();
        let focus = if kept.title.is_empty() { &ask } else { &title };
        focus.update(cx, |s, cx| s.focus(window, cx));
        self.issue = Some(IssueForm {
            workspace: w.id.clone(),
            id: crate::workspaces::env::new_id(),
            repos,
            repo,
            ask,
            title,
            body,
            labels: kept.labels,
            people: kept.people,
            column: kept
                .column
                .or_else(|| self.issue_columns().into_iter().next()),
            setting: None,
            reading: false,
            creating: false,
            preview: false,
            speech: Default::default(),
            _subs: subs,
        });
        if !empty {
            self.toast_info("What you wrote before is back.");
        }
        self.read_issue_setting(cx);
        self.read_languages(cx);
        cx.notify();
    }

    /// The board's columns, when its cards' status can be set here.
    fn issue_columns(&self) -> Vec<String> {
        let Some(project) = self.board_project() else {
            return Vec::new();
        };
        project
            .changeable()
            .map(|f| f.ids.iter().map(|(name, _)| name.clone()).collect())
            .unwrap_or_default()
    }

    /// The workspace the form is of, and the login it is made with.
    fn issue_source(&self) -> Option<Source> {
        let form = self.issue.as_ref()?;
        let w = self.workspaces.iter().find(|w| w.id == form.workspace)?;
        let profile = (w.board.as_ref().map(|b| b.profile.clone()))
            .or_else(|| w.github.profile.clone())
            .unwrap_or_default();
        Some(Source {
            workspace: w.clone(),
            profile,
        })
    }

    /// The folder the AI looks at: the linked one of this repository, else
    /// the first linked folder.
    pub(super) fn issue_folder(&self) -> Option<PathBuf> {
        let form = self.issue.as_ref()?;
        let w = self.workspaces.iter().find(|w| w.id == form.workspace)?;
        let folders = crate::workspaces::code_folders(&w.code);
        let of_repo = folders.iter().find(|f| {
            crate::github::open::remotes(f)
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&form.repo))
        });
        of_repo.or(folders.first()).cloned()
    }

    fn read_issue_setting(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.issue_source() else {
            return;
        };
        let Some(form) = &mut self.issue else {
            return;
        };
        form.reading = true;
        form.setting = None;
        let (id, repo) = (form.id.clone(), form.repo.clone());
        let asked = repo.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = cx
                .background_executor()
                .spawn(async move { issue::setting(&source, &asked) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(form) = this.issue.as_mut().filter(|f| f.id == id && f.repo == repo)
                else {
                    return;
                };
                form.reading = false;
                if let Ok(setting) = &read {
                    // (Only what the repository has.)
                    let has = |name: &String| setting.labels.iter().any(|l| l.name == *name);
                    form.labels.retain(has);
                    form.people.retain(|p| setting.people.contains(p));
                }
                form.setting = Some(read.map_err(|p| p.explain()));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_issue_repo(&mut self, repo: String, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.issue {
            form.repo = repo;
        }
        self.keep_issue(cx);
        self.read_issue_setting(cx);
        cx.notify();
    }

    /// Keep what is written, to come back when the form opens again.
    fn keep_issue(&mut self, cx: &App) {
        let Some(form) = &self.issue else {
            return;
        };
        let kept = Kept {
            repo: form.repo.clone(),
            ask: form.ask.read(cx).value().to_string(),
            title: form.title.read(cx).value().to_string(),
            body: form.body.read(cx).value().to_string(),
            labels: form.labels.clone(),
            people: form.people.clone(),
            column: form.column.clone(),
        };
        let mut all = read_kept();
        all.insert(form.workspace.clone(), kept);
        write_kept(&all);
    }

    /// Leave the form; `forget`: and what was written in it.
    pub(super) fn close_issue(&mut self, forget: bool, cx: &mut Context<Self>) {
        if let Some(form) = self.issue.take()
            && forget
        {
            let mut all = read_kept();
            all.remove(&form.workspace);
            write_kept(&all);
        }
        self.ai_folder(None);
        cx.notify();
    }

    fn toggle_choice(&mut self, label: bool, name: String, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.issue {
            let list = if label {
                &mut form.labels
            } else {
                &mut form.people
            };
            match list.iter().position(|n| *n == name) {
                Some(at) => {
                    list.remove(at);
                }
                None => list.push(name),
            }
        }
        self.keep_issue(cx);
        cx.notify();
    }

    fn create_issue(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.issue_source() else {
            return;
        };
        let project = self.board_project();
        let Some(form) = self.issue.as_mut().filter(|f| !f.creating) else {
            return;
        };
        let new = NewIssue {
            repo: form.repo.clone(),
            title: form.title.read(cx).value().trim().to_string(),
            body: form.body.read(cx).value().trim_end().to_string(),
            labels: form.labels.clone(),
            people: form.people.clone(),
        };
        if new.title.is_empty() {
            self.toast(false, "It needs a title.");
            cx.notify();
            return;
        }
        // On the board of this workspace, in the column picked.
        let board = project.filter(|_| self.board.is_some()).map(|p| {
            let column = p.changeable().and_then(|f| {
                // (None picked: the first column.)
                let name = form.column.as_ref().or(f.ids.first().map(|(n, _)| n))?;
                let (_, option) = f.ids.iter().find(|(n, _)| n == name)?;
                Some((f.id.clone(), option.clone()))
            });
            (p.id.clone(), column)
        });
        form.creating = true;
        let (id, workspace) = (form.id.clone(), form.workspace.clone());
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let made = cx
                .background_executor()
                .spawn(async move { issue::create_on_board(&source, &new, board) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(form) = this.issue.as_mut().filter(|f| f.id == id) {
                    form.creating = false;
                }
                match made {
                    Ok((made, said)) => {
                        let mut all = read_kept();
                        all.remove(&workspace);
                        write_kept(&all);
                        if this.issue.as_ref().is_some_and(|f| f.id == id) {
                            this.issue = None;
                            this.ai_folder(None);
                        }
                        match said {
                            None => this.toast(true, format!("#{} is created.", made.number)),
                            Some(said) => {
                                this.toast(false, format!("#{} is created. {said}", made.number))
                            }
                        }
                        this.reload_board(cx);
                    }
                    Err(problem) => this.toast(
                        false,
                        format!("The issue wasn't created. {}", problem.explain()),
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- the AI ----

    /// Ask the AI to write it from the few words given.
    fn write_issue_with_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.issue else {
            return;
        };
        let words = form.ask.read(cx).value().trim().to_string();
        if words.is_empty() {
            self.toast(false, "Say in a few words what the issue is about.");
            cx.notify();
            return;
        }
        let written = !form.title.read(cx).value().trim().is_empty()
            || !form.body.read(cx).value().trim().is_empty();
        let prompt = format!(
            "Write a GitHub issue for this: {words}\n\n\
             First call get_issue_form to see the repository, its labels and people, and \
             its open issues. {}Look at the code in this folder where it helps to name the \
             right screens, files or functions. Then put the issue in the form with \
             fill_issue_form: a short, clear title; a description in Markdown with what it \
             is and why, what should happen, and acceptance criteria as a task list; and \
             fitting labels from the repository's own. If an open issue is the same thing, \
             say so. Write all of it in clear English, whatever language the words above \
             are in (Tamil, or Tamil in English letters, and so on), keeping names and what \
             is in quotes as they are. The user reviews it and creates it: never create it \
             yourself.",
            match written {
                true => "The form has some of it written already: keep what fits. ",
                false => "",
            }
        );
        let folder = self.issue_folder();
        self.ask_ai_in(folder, prompt, words, window, cx);
    }

    /// For the AI: the form and what the repository offers.
    pub(super) fn issue_form_said(&self, cx: &App) -> Result<String, String> {
        let Some(form) = &self.issue else {
            return Err("No New Issue form is open in Thumbi.".into());
        };
        let mut s = format!("Repository: {}\n", form.repo);
        let others: Vec<&str> = (form.repos.iter())
            .filter(|r| **r != form.repo)
            .map(String::as_str)
            .collect();
        if !others.is_empty() {
            s.push_str(&format!("Others it could go in: {}\n", others.join(", ")));
        }
        match &form.setting {
            Some(Ok(setting)) => {
                let labels: Vec<&str> = setting.labels.iter().map(|l| l.name.as_str()).collect();
                s.push_str(&format!("Its labels: {}\n", labels.join(", ")));
                s.push_str(&format!(
                    "Who can be assigned: {}\n",
                    setting.people.join(", ")
                ));
                if !setting.recent.is_empty() {
                    s.push_str("Its open issues, newest first:\n");
                    for (n, title) in setting.recent.iter().take(40) {
                        s.push_str(&format!("  #{n} {title}\n"));
                    }
                }
            }
            Some(Err(why)) => s.push_str(&format!("Its labels couldn't be read: {why}\n")),
            None => s.push_str("Its labels are still being read.\n"),
        }
        let columns = self.issue_columns();
        if !columns.is_empty() {
            s.push_str(&format!(
                "Board columns: {} (it goes in {})\n",
                columns.join(", "),
                form.column.as_deref().unwrap_or("none")
            ));
        }
        s.push_str(&format!(
            "\nThe form now:\nTitle: {}\nLabels: {}\nAssignees: {}\nDescription:\n{}\n",
            form.title.read(cx).value(),
            form.labels.join(", "),
            form.people.join(", "),
            form.body.read(cx).value()
        ));
        Ok(s)
    }

    /// For the AI: put this in the form. Nothing is sent to GitHub.
    pub(super) fn fill_issue_form(
        &mut self,
        args: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let Some(form) = &mut self.issue else {
            return Err("No New Issue form is open in Thumbi.".into());
        };
        let text = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let list = |k: &str| -> Option<Vec<String>> {
            let items = args.get(k)?.as_array()?;
            Some(
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
            )
        };
        let mut done = Vec::new();
        let mut unknown = Vec::new();
        if let Some(words) = text("words").filter(|w| !w.trim().is_empty()) {
            let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
            form.ask.update(cx, |s, cx| s.set_value(words, window, cx));
            done.push("what it is about".to_string());
        }
        let only_words = args
            .as_object()
            .is_some_and(|a| a.keys().all(|k| k == "words"));
        if let Some(title) = text("title") {
            let title: String = title
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(250)
                .collect();
            form.title
                .update(cx, |s, cx| s.set_value(title, window, cx));
            done.push("the title".to_string());
        }
        if let Some(body) = text("body") {
            form.body.update(cx, |s, cx| s.set_value(body, window, cx));
            done.push("the description".to_string());
        }
        let setting = form.setting.as_ref().and_then(|s| s.as_ref().ok());
        if let Some(labels) = list("labels") {
            let known = |n: &str| {
                setting.and_then(|s| s.labels.iter().find(|l| l.name.eq_ignore_ascii_case(n)))
            };
            form.labels = labels
                .iter()
                .filter_map(|n| match known(n) {
                    Some(l) => Some(l.name.clone()),
                    None => {
                        unknown.push(n.clone());
                        None
                    }
                })
                .collect();
            done.push(format!("{} label(s)", form.labels.len()));
        }
        if let Some(people) = list("assignees") {
            let known = |n: &str| setting.is_some_and(|s| s.people.iter().any(|p| p == n));
            form.people = people.into_iter().filter(|p| known(p)).collect();
            done.push(format!("{} assignee(s)", form.people.len()));
        }
        form.preview = false;
        self.keep_issue(cx);
        self.toast_info(match only_words {
            true => "It is in English now. Check it, then Write with AI.",
            false => "The AI filled in the issue. Check it, then Create Issue.",
        });
        cx.notify();
        let mut said = format!(
            "Filled in {}. It is NOT created: the user checks it and presses Create Issue.",
            done.join(", ")
        );
        if !unknown.is_empty() {
            said.push_str(&format!(
                " These labels aren't the repository's and were left out: {}.",
                unknown.join(", ")
            ));
        }
        Ok(said)
    }

    /// What the AI is told along with each message while the form is open.
    pub(super) fn issue_brief(&self, cx: &App) -> Option<String> {
        let form = self.issue.as_ref()?;
        Some(format!(
            "You are the assistant inside Thumbi, helping the user write a GitHub issue for \
             {}. Use the `thumbi` MCP tools: get_issue_form to see the form and the \
             repository's labels, people and open issues, and fill_issue_form to write the \
             title, description and labels into it. Change only what the user asks for when \
             they ask for changes. You never create the issue: the user checks it and \
             presses Create Issue. The issue is always in English, whatever language the user \
             writes in; reply to the user in theirs. Keep replies short.\n\nThe form's title now: {}",
            form.repo,
            form.title.read(cx).value()
        ))
    }

    // ---- drawing ----

    pub(super) fn render_issue(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.issue else {
            return div().into_any_element();
        };
        let w = self.workspaces.iter().find(|w| w.id == form.workspace);
        let back_to = match self.board.is_some() {
            true => "Board".to_string(),
            false => w.map(|w| w.name.clone()).unwrap_or_default(),
        };
        let t = cx.theme().clone();
        let (muted, border) = (t.muted_foreground, t.border);
        let back = crate::ui::back_button("issue-back", back_to)
            .tooltip("What you wrote is kept for next time.")
            .on_click(cx.listener(|this, _, _, cx| this.close_issue(false, cx)));
        let bar = crate::ui::back_bar(back, cx)
            .child(
                div()
                    .flex_1()
                    .text_size(zrem(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("New Issue"),
            )
            .child(
                Button::new("issue-ai-panel")
                    .toolbar()
                    .icon(Icon::new(IconName::Sparkles).size(px(13.)))
                    .label("AI Chat")
                    .selected(self.ai.open)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let folder = this.issue_folder();
                        this.ai_folder(folder);
                        this.toggle_ai_panel(window, cx);
                    })),
            );

        // The few words, and the AI to write it from them.
        let ai_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::Sparkles)
                    .size(px(15.))
                    .text_color(t.primary),
            )
            .child(div().flex_1().child(Input::new(&form.ask)))
            .children(self.speech_buttons(cx))
            .child(
                Button::new("issue-ai-write")
                    .small()
                    .primary()
                    .label("Write with AI")
                    .tooltip(
                        "Return. The AI writes the title, description and labels into the \
                              form, looking at your code. You check it before it is created.",
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.write_issue_with_ai(window, cx)),
                    ),
            );

        // Where it goes.
        let repos = form.repos.clone();
        let repo_now = form.repo.clone();
        let repo_menu = Button::new("issue-repo")
            .small()
            .outline()
            .icon(Icon::new(IconName::Folder).size(px(13.)))
            .label(form.repo.clone())
            .disabled(repos.len() < 2)
            .dropdown_menu(move |mut menu, _, _| {
                for repo in &repos {
                    let pick = repo.clone();
                    menu = menu.item(
                        PopupMenuItem::new(repo.clone())
                            .checked(*repo == repo_now)
                            .on_click(move |_, window, cx| {
                                let pick = pick.clone();
                                with_app(app_of(window, cx), cx, move |this, cx| {
                                    this.set_issue_repo(pick, cx)
                                });
                            }),
                    );
                }
                menu
            });
        let columns = self.issue_columns();
        let column_now = form.column.clone().or_else(|| columns.first().cloned());
        let column_menu = (!columns.is_empty()).then(|| {
            Button::new("issue-column")
                .small()
                .outline()
                .icon(Icon::new(IconName::Columns3).size(px(13.)))
                .label(format!("Board: {}", column_now.clone().unwrap_or_default()))
                .dropdown_menu(move |mut menu, _, _| {
                    for name in &columns {
                        let pick = name.clone();
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(column_now.as_ref() == Some(name))
                                .on_click(move |_, window, cx| {
                                    let pick = pick.clone();
                                    with_app(app_of(window, cx), cx, move |this, cx| {
                                        if let Some(form) = &mut this.issue {
                                            form.column = Some(pick);
                                        }
                                        this.keep_issue(cx);
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                })
        });
        let place_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().text_size(zrem(12.)).text_color(muted).child("In"))
            .child(repo_menu)
            .children(column_menu)
            .when(form.reading, |d| d.child(Spinner::new().small()));

        // Its title, and the open issues it may already be.
        let title_now = form.title.read(cx).value().to_string();
        let setting = form.setting.as_ref().and_then(|s| s.as_ref().ok());
        let alike: Vec<(u64, String)> = setting
            .map(|s| alike(&title_now, &s.recent).into_iter().cloned().collect())
            .unwrap_or_default();
        let repo_web = form.repo.clone();
        let alike_note = (!alike.is_empty()).then(|| {
            let mut d = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_size(zrem(12.))
                .text_color(super::board_view::readable(t.warning, t.is_dark()))
                .child(Icon::new(IconName::TriangleAlert).size(px(13.)))
                .child("It may be one already:");
            for (n, title) in alike {
                let url = format!("https://github.com/{repo_web}/issues/{n}");
                d = d.child(
                    Button::new(("issue-alike", n as usize))
                        .xsmall()
                        .ghost()
                        .label(format!("#{n} {title}"))
                        .tooltip("Open it on GitHub")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            }
            d
        });

        // Labels and assignees, from what the repository has.
        let chosen = |label: bool, list: &[String]| {
            let mut d = div().flex().flex_wrap().items_center().gap_1();
            for (ix, name) in list.iter().enumerate() {
                let color = setting
                    .and_then(|s| s.labels.iter().find(|l| l.name == *name))
                    .map(|l| Hsla::from(rgb(l.color)))
                    .unwrap_or(muted);
                let pick = name.clone();
                let id = if label {
                    "issue-label-x"
                } else {
                    "issue-person-x"
                };
                d = d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(match label {
                            true => tag(name.clone(), color, &t).into_any_element(),
                            false => div()
                                .text_size(zrem(12.))
                                .child(format!("@{name}"))
                                .into_any_element(),
                        })
                        .child(
                            crate::ui::icon_button((id, ix), IconName::Close, "Take it off")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_choice(label, pick.clone(), cx)
                                })),
                        ),
                );
            }
            d
        };
        let picker = |label: bool| {
            let names: Vec<String> = match (setting, label) {
                (Some(s), true) => s.labels.iter().map(|l| l.name.clone()).collect(),
                (Some(s), false) => s.people.clone(),
                (None, _) => Vec::new(),
            };
            let on: Vec<String> = if label {
                form.labels.clone()
            } else {
                form.people.clone()
            };
            Button::new(if label {
                "issue-labels"
            } else {
                "issue-people"
            })
            .xsmall()
            .ghost()
            .icon(Icon::new(if label { IconName::Tag } else { IconName::User }).size(px(12.)))
            .label(if label { "Labels…" } else { "Assign…" })
            .disabled(names.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.max_h(px(360.)).scrollable(true);
                for name in &names {
                    let pick = name.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(on.contains(name))
                            .on_click(move |_, window, cx| {
                                let pick = pick.clone();
                                with_app(app_of(window, cx), cx, move |this, cx| {
                                    this.toggle_choice(label, pick, cx)
                                });
                            }),
                    );
                }
                menu
            })
        };
        let choices = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(div().text_size(zrem(12.)).text_color(muted).child("Labels"))
            .child(chosen(true, &form.labels))
            .child(picker(true))
            .child(div().w(px(12.)))
            .child(
                div()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child("Assignees"),
            )
            .child(chosen(false, &form.people))
            .child(picker(false));
        let trouble = form
            .setting
            .as_ref()
            .and_then(|s| s.as_ref().err())
            .map(|why| {
                div()
                    .text_size(zrem(12.))
                    .text_color(t.red)
                    .child(format!("The repository couldn't be read: {why}"))
            });

        // The description: written, or as GitHub will show it.
        let preview = form.preview;
        let body_now = form.body.read(cx).value().to_string();
        let tabs = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new("issue-write-tab")
                    .xsmall()
                    .ghost()
                    .label("Write")
                    .selected(!preview)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(f) = &mut this.issue {
                            f.preview = false;
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("issue-preview-tab")
                    .xsmall()
                    .ghost()
                    .label("Preview")
                    .selected(preview)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(f) = &mut this.issue {
                            f.preview = true;
                        }
                        cx.notify();
                    })),
            );
        let body = match preview {
            true => div()
                .min_h(px(160.))
                .p(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(border)
                .text_size(zrem(13.))
                .child(match body_now.trim().is_empty() {
                    true => div()
                        .text_color(muted)
                        .child("Nothing written yet.")
                        .into_any_element(),
                    false => markdown(format!("issue-preview-{}", form.id), &body_now),
                }),
            false => div()
                .rounded(px(6.))
                .border_1()
                .border_color(t.input)
                .bg(t.background)
                .px(px(8.))
                .py(px(4.))
                .text_size(zrem(13.))
                .child(Textarea::new(&form.body).appearance(false).bordered(false)),
        };

        let creating = form.creating;
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("issue-create")
                    .primary()
                    .icon(Icon::new(IconName::CircleDot).size(px(14.)))
                    .label("Create Issue")
                    .tooltip("Make it on GitHub, and put it on the board.")
                    .loading(creating)
                    .disabled(creating || title_now.trim().is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.create_issue(cx))),
            )
            .child(
                Button::new("issue-discard")
                    .ghost()
                    .label("Discard")
                    .tooltip("Close it and forget what was written.")
                    .disabled(creating)
                    .on_click(cx.listener(|this, _, _, cx| this.close_issue(true, cx))),
            );

        let label = |text: &'static str| {
            div()
                .text_size(zrem(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(text)
        };
        let page = div()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .px(px(24.))
            .py(px(18.))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.primary.opacity(0.35))
                    .bg(t.primary.opacity(0.05))
                    .child(ai_row)
                    .children(self.speech_line(cx)),
            )
            .child(place_row)
            .child(label("Title"))
            .child(Input::new(&form.title))
            .children(alike_note)
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(label("Description"))
                    .child(div().flex_1())
                    .child(tabs),
            )
            .child(body)
            .child(choices)
            .children(trouble)
            .child(actions);
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(
                div()
                    .id("issue-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(page),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::alike;

    #[test]
    fn finds_issues_that_may_be_the_same() {
        let recent = vec![
            (12, "Export query results as CSV".to_string()),
            (13, "Dark mode for settings".to_string()),
            (14, "Results grid scrolls slowly".to_string()),
        ];
        let found: Vec<u64> = alike("CSV export for query results", &recent)
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert_eq!(found, [12]);
        assert!(alike("Fix it", &recent).is_empty());
        assert_eq!(alike("Settings", &recent)[0].0, 13);
    }
}
