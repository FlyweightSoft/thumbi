//! The projects on a server: one row per workspace that uses it, with
//! where that project lives there (its folder, its address, its ports).
//! Written down by hand and kept with the server's profile, so one large
//! machine that runs many clients' projects says which is where.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::db::ServerProject;
use crate::theme::TextCaption as _;

/// What a row asks of the server's page.
pub enum ProjectsEvent {
    /// Open a terminal in this folder on the server.
    TerminalHere(String),
}

struct Row {
    /// The workspace's id.
    workspace: String,
    name: String,
    group: Option<String>,
    folder: Entity<InputState>,
    domain: Entity<InputState>,
    ports: Entity<InputState>,
    notes: Entity<InputState>,
}

pub struct ProjectsView {
    /// The server's saved connection (its id).
    conn_id: String,
    /// What the profile holds, entries of workspaces not listed included.
    projects: Vec<ServerProject>,
    rows: Vec<Row>,
    problem: Option<String>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProjectsEvent> for ProjectsView {}

impl Focusable for ProjectsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.rows.first() {
            Some(row) => row.folder.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

/// The line that takes a shell to `folder`. (`~` stays outside the quotes,
/// so the shell still reads it as the home folder.)
pub(super) fn cd_command(folder: &str) -> String {
    let folder = folder.trim();
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    match folder.strip_prefix("~/") {
        _ if folder == "~" => "cd ~".to_string(),
        Some(rest) => format!("cd ~/{}", quote(rest)),
        None => format!("cd -- {}", quote(folder)),
    }
}

/// The address to open for what is written as the domain: the first one,
/// over https unless it says http. Anything that is not a web address: none.
pub(super) fn site_url(domain: &str) -> Option<String> {
    let first = domain
        .split(|c: char| c.is_whitespace() || c == ',')
        .find(|part| !part.is_empty())?;
    match first.split_once("://") {
        Some(("http" | "https", rest)) if !rest.is_empty() => Some(first.to_string()),
        Some(_) => None,
        None => Some(format!("https://{first}")),
    }
}

/// What to keep: the rows that say something, then the entries of
/// workspaces that are not listed (theirs to have back when they return).
fn merged(rows: Vec<ServerProject>, kept: &[ServerProject]) -> Vec<ServerProject> {
    let listed: Vec<String> = rows.iter().map(|p| p.workspace.clone()).collect();
    rows.into_iter()
        .filter(|p| !p.is_blank())
        .chain(
            kept.iter()
                .filter(|p| !listed.contains(&p.workspace))
                .cloned(),
        )
        .collect()
}

impl ProjectsView {
    pub fn new(
        conn: &crate::db::SavedConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            conn_id: conn.id.clone(),
            projects: conn.projects.clone(),
            rows: Vec::new(),
            problem: None,
            focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        };
        view.refresh(window, cx);
        view
    }

    /// List the workspaces that use the server now. Rows already shown keep
    /// what is typed in them.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(cx);
        let saved = crate::db::load_connections();
        let workspaces = crate::workspaces::load();
        let mut old = std::mem::take(&mut self.rows);
        for workspace in crate::workspaces::using(&workspaces, &self.conn_id, &saved) {
            if let Some(at) = old.iter().position(|row| row.workspace == workspace.id) {
                let mut row = old.remove(at);
                row.name = workspace.name.clone();
                row.group = workspace.group.clone();
                self.rows.push(row);
                continue;
            }
            let project = self
                .projects
                .iter()
                .find(|p| p.workspace == workspace.id)
                .cloned()
                .unwrap_or_default();
            let mut field = |text: &str, placeholder: &'static str| {
                let text = text.to_string();
                let input = cx.new(|cx| {
                    let mut state = InputState::new(window, cx).placeholder(placeholder);
                    state.set_value(text, window, cx);
                    state
                });
                // Kept as soon as the field is left, or Return is pressed.
                self._subscriptions.push(cx.subscribe(
                    &input,
                    |this: &mut Self, _, ev: &InputEvent, cx| {
                        if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                            this.save(cx);
                        }
                    },
                ));
                input
            };
            let row = Row {
                workspace: workspace.id.clone(),
                name: workspace.name.clone(),
                group: workspace.group.clone(),
                folder: field(&project.folder, "/srv/project"),
                domain: field(&project.domain, "project.example.com"),
                ports: field(&project.ports, "3000, 5432"),
                notes: field(&project.notes, "Notes"),
            };
            self.rows.push(row);
        }
        cx.notify();
    }

    /// What the rows say now.
    fn typed(&self, cx: &App) -> Vec<ServerProject> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        self.rows
            .iter()
            .map(|row| ServerProject {
                workspace: row.workspace.clone(),
                folder: text(&row.folder),
                domain: text(&row.domain),
                ports: text(&row.ports),
                notes: text(&row.notes),
            })
            .collect()
    }

    /// Write the projects to the server's profile, when they changed.
    fn save(&mut self, cx: &mut Context<Self>) {
        let projects = merged(self.typed(cx), &self.projects);
        if projects == self.projects {
            return;
        }
        self.projects = projects.clone();
        self.problem = None;
        let id = self.conn_id.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let saved = cx
                .background_executor()
                .spawn(async move { crate::db::set_projects(&id, projects) })
                .await;
            cx.update(|cx| {
                match saved {
                    // The connection list holds the profile too.
                    Ok(()) => {
                        let app = cx.global::<crate::app::ThumbiHandle>().0.clone();
                        app.update(cx, |app, cx| app.reload_saved_connections(cx));
                    }
                    Err(e) => {
                        let _ = weak.update(cx, |this, cx| {
                            this.problem = Some(format!("Could not save the projects: {e:#}"));
                            cx.notify();
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let folder = row.folder.read(cx).value().trim().to_string();
        let site = site_url(row.domain.read(cx).value().as_ref());
        div()
            .id(("project", ix))
            .min_h(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .text_sm()
            .child(
                div()
                    .flex_none()
                    .w(px(170.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(row.name.clone()),
                    )
                    .children(row.group.clone().map(|group| {
                        div()
                            .truncate()
                            .text_caption()
                            .text_color(muted)
                            .child(group)
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .child(Input::new(&row.folder).small()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .child(Input::new(&row.domain).small()),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(110.))
                    .child(Input::new(&row.ports).small()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(100.))
                    .child(Input::new(&row.notes).small()),
            )
            .child(
                Button::new(("project-terminal", ix))
                    .small()
                    .label("Terminal Here")
                    .tooltip(if folder.is_empty() {
                        "Enter the Project's Folder First"
                    } else {
                        "Open a Terminal in the Project's Folder"
                    })
                    .disabled(folder.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save(cx);
                        cx.emit(ProjectsEvent::TerminalHere(folder.clone()));
                    })),
            )
            .child(
                Button::new(("project-site", ix))
                    .small()
                    .label("Open Site")
                    .tooltip(if site.is_some() {
                        "Open the Project's Address in the Browser"
                    } else {
                        "Enter the Project's Domain First"
                    })
                    .disabled(site.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save(cx);
                        if let Some(url) = &site {
                            cx.open_url(url);
                        }
                    })),
            )
            .into_any_element()
    }
}

impl Render for ProjectsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, red, background) = (t.muted_foreground, t.border, t.red, t.background);
        let chrome = crate::theme::chrome(cx);
        let rows: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, row)| self.render_row(ix, row, cx))
            .collect();
        let empty = rows.is_empty();
        let heading = |text: &'static str| crate::ui::caption_in(text, muted);
        div()
            .id("projects-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(chrome)
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .text_color(if self.problem.is_some() { red } else { muted })
                            .child(self.problem.clone().unwrap_or_else(|| {
                                "One row per workspace that uses this server. \
                                 What you write is kept with the server."
                                    .to_string()
                            })),
                    )
                    .child(
                        Button::new("projects-refresh")
                            .small()
                            .label("Refresh")
                            .tooltip("List the Workspaces That Use the Server Now")
                            .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                    ),
            )
            .when(!empty, |d| {
                // The columns, named once above the rows.
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .pt_2()
                        .pb_1()
                        .child(heading("WORKSPACE").w(px(170.)))
                        .child(heading("FOLDER").flex_1().min_w(px(120.)))
                        .child(heading("DOMAIN").flex_1().min_w(px(120.)))
                        .child(heading("PORTS").w(px(110.)))
                        .child(heading("NOTES").flex_1().min_w(px(100.)))
                        // (As wide as the two buttons of a row.)
                        .child(div().flex_none().w(px(186.))),
                )
            })
            .child(
                div()
                    .id("project-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(empty, |d| {
                        d.items_center()
                            .justify_center()
                            .text_sm()
                            .text_color(muted)
                            .child("No workspace uses this server yet. Add it to a workspace to track a project here.")
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{ServerProject, cd_command, merged, site_url};

    #[test]
    fn goes_to_a_folder_whatever_it_is_called() {
        assert_eq!(cd_command(" /srv/acme "), "cd -- '/srv/acme'");
        assert_eq!(cd_command("/srv/my app"), "cd -- '/srv/my app'");
        assert_eq!(cd_command("/srv/it's"), r"cd -- '/srv/it'\''s'");
        // The home folder is still the shell's to work out.
        assert_eq!(cd_command("~"), "cd ~");
        assert_eq!(cd_command("~/apps/acme"), "cd ~/'apps/acme'");
        // Nothing in a name runs.
        assert_eq!(cd_command("/srv/$(reboot)"), "cd -- '/srv/$(reboot)'");
    }

    #[test]
    fn opens_only_web_addresses() {
        assert_eq!(
            site_url("acme.example.com").as_deref(),
            Some("https://acme.example.com")
        );
        assert_eq!(
            site_url(" http://10.0.0.4:3000 ").as_deref(),
            Some("http://10.0.0.4:3000")
        );
        // Several written down: the first.
        assert_eq!(
            site_url("a.example.com, b.example.com").as_deref(),
            Some("https://a.example.com")
        );
        assert_eq!(site_url(""), None);
        assert_eq!(site_url("file:///etc/passwd"), None);
        assert_eq!(site_url("https://"), None);
    }

    #[test]
    fn keeps_what_is_written_and_what_is_not_listed() {
        let project = |workspace: &str, folder: &str| ServerProject {
            workspace: workspace.into(),
            folder: folder.into(),
            ..ServerProject::default()
        };
        let kept = [project("gone", "/srv/gone"), project("a", "/srv/old")];
        let rows = vec![project("a", "/srv/a"), project("b", "")];
        assert_eq!(
            merged(rows, &kept),
            vec![project("a", "/srv/a"), project("gone", "/srv/gone")]
        );
    }
}
