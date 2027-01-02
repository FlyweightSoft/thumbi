//! Workspaces on the welcome screen (child module of `app`): their rows
//! above the connection list, and a workspace's own page — its connections
//! and its linked code — shown in place of the list. Two Panes
//! shows that page beside the list. Its name, group and connections are
//! changed in a popup: see `ws_edit_view`.

use crate::ui::input::InputEvent;
use crate::ui::menu::PopupMenu;

use super::home_view::Pick;
use super::launcher_view::framed;
use super::ws_edit_view::WsEdit;
use super::*;
use crate::settings::Launcher;
use crate::workspaces::{self, Editor, Workspace};

/// The first row of a card on a workspace's page: icon, title and count
/// (none when empty), with the section's action at the right.
pub(super) fn section_heading(
    icon: IconName,
    title: &str,
    count: String,
    action: Option<AnyElement>,
    cx: &App,
) -> Div {
    let t = cx.theme();
    let (muted, fg) = (t.muted_foreground, t.foreground);
    let ui = crate::settings::ui_font();
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(44.))
        .py(px(6.))
        .pl(px(16.))
        .pr(px(10.))
        .border_b_1()
        .border_color(t.border.opacity(0.7))
        .child(Icon::new(icon).size(px(15.)).text_color(muted))
        .child(
            div()
                .flex_none()
                .text_size(zrem(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .font_family(ui.clone())
                .text_color(fg)
                .child(title.to_string()),
        )
        .when(!count.is_empty() && count != "0", |d| {
            d.child(
                div()
                    .flex_none()
                    .text_size(zrem(12.))
                    .font_family(ui)
                    .text_color(muted)
                    .child(count),
            )
        })
        .child(div().flex_1())
        .children(action)
}

/// A section on the page itself, with no box around it. Its rows keep 16
/// inside, so their text starts at the page's 20.
pub(super) fn section_card(_cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .mx(px(4.))
        .mt(px(14.))
        .rounded(crate::theme::RADIUS_LG)
        .overflow_hidden()
}

/// The name a workspace group's folded state is kept under (apart from
/// the connection groups, which share the setting).
pub(super) fn ws_group_key(group: Option<&str>) -> String {
    format!("workspace-group:{}", group.unwrap_or(""))
}

/// A workspace row being dragged to another group: its name, drawn with
/// its badge under the pointer.
#[derive(Clone)]
pub(super) struct DragWorkspace {
    pub(super) name: String,
}

impl Render for DragWorkspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_2()
            .pl_1p5()
            .pr_3()
            .h(px(36.))
            .rounded(crate::theme::RADIUS_MD)
            .bg(t.background)
            .border_1()
            .border_color(t.border)
            .shadow_md()
            .text_size(zrem(13.))
            .font_weight(FontWeight::MEDIUM)
            .font_family(crate::settings::ui_font())
            .text_color(t.foreground)
            .child(crate::icons::workspace_badge(&self.name, 24.))
            .child(self.name.clone())
    }
}

/// The "New Workspace" popup: a name, a group, Create.
pub(super) struct NewWorkspace {
    input: Entity<InputState>,
    group: Option<String>,
    notice: Option<String>,
    _enter: Subscription,
}

impl ThumbiApp {
    /// The open workspace's place in the list.
    pub(super) fn collection_ix(&self) -> Option<usize> {
        let name = self.collection.as_deref()?;
        self.workspaces.iter().position(|w| w.name == name)
    }

    pub(super) fn open_workspace_mut(&mut self) -> Option<&mut Workspace> {
        let ix = self.collection_ix()?;
        self.workspaces.get_mut(ix)
    }

    pub(super) fn persist_workspaces(&mut self, cx: &mut Context<Self>) {
        // A draft nobody has put anything in isn't written; the first
        // name, connection, folder or profile makes it a workspace.
        let draft = self.draft_id();
        if draft.is_none() {
            self.ws_draft = None;
        }
        let saved = match draft {
            Some(id) => {
                let kept: Vec<Workspace> = self
                    .workspaces
                    .iter()
                    .filter(|w| w.id != id)
                    .cloned()
                    .collect();
                workspaces::save(&kept)
            }
            None => workspaces::save(&self.workspaces),
        };
        if let Err(e) = saved {
            self.collection_notice = Some(format!("Save failed: {e:#}"));
        }
        self.share_lists(cx);
        cx.notify();
    }

    /// The "New Workspace" page is open and still as it was made: no name
    /// typed, nothing added.
    pub(super) fn draft_untouched(&self) -> bool {
        self.ws_draft.as_ref().is_some_and(|(id, name)| {
            self.workspaces.iter().any(|w| {
                w.id == *id
                    && w.name == *name
                    && w.connections.is_empty()
                    && w.code.is_empty()
                    && w.environments.is_empty()
            })
        })
    }

    /// The id of that untouched draft.
    pub(super) fn draft_id(&self) -> Option<String> {
        let draft = self.ws_draft.as_ref().filter(|_| self.draft_untouched());
        draft.map(|(id, _)| id.clone())
    }

    /// Leaving the "New Workspace" page without using it leaves nothing.
    pub(super) fn discard_draft(&mut self) {
        if self.draft_untouched()
            && let Some((id, name)) = self.ws_draft.take()
        {
            self.workspaces.retain(|w| w.id != id);
            if self.collection.as_deref() == Some(name.as_str()) {
                self.collection = None;
                self.collection_edit = None;
            }
        }
        self.ws_draft = None;
    }

    /// "New Workspace": a small popup asks its name and group. Nothing
    /// is made until Create.
    pub(super) fn new_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Connection {
            return;
        }
        self.discard_draft();
        let hint = workspaces::free_name(&self.workspaces);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let enter = cx.subscribe_here(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.create_workspace(cx);
            }
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.ws_new = Some(NewWorkspace {
            input,
            group: None,
            notice: None,
            _enter: enter,
        });
        cx.notify();
    }

    /// Create: make the workspace the popup describes and open its page.
    /// (No name typed: it takes the one shown as the example.)
    fn create_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(new) = self.ws_new.as_mut() else {
            return;
        };
        let typed = new.input.read(cx).value().trim().to_string();
        let name = if typed.is_empty() {
            workspaces::free_name(&self.workspaces)
        } else {
            typed
        };
        if self.workspaces.iter().any(|w| w.name == name) {
            new.notice = Some(format!("Another workspace is called “{name}”."));
            cx.notify();
            return;
        }
        let group = new.group.clone();
        self.ws_new = None;
        self.workspaces.push(Workspace {
            id: workspaces::env::new_id(),
            name: name.clone(),
            group,
            ..Default::default()
        });
        self.persist_workspaces(cx);
        self.open_collection(name, cx);
        cx.notify();
    }

    pub(super) fn render_new_workspace(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::ui::SheetIn as _;
        let Some(new) = self.ws_new.as_ref() else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (muted, red) = (t.muted_foreground, t.red);
        let ui = crate::settings::ui_font();
        let typed = new.input.read(cx).value().trim().to_string();
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.ws_new = None;
            cx.notify();
        };
        let header = crate::ui::sheet_header(
            // The badge follows the name as it is typed.
            crate::icons::workspace_badge(if typed.is_empty() { "New" } else { &typed }, 32.),
            "New Workspace",
            "A project's connections, code and profiles in one place".to_string(),
            crate::ui::APP_TINT,
            cx,
        )
        .child(
            crate::ui::close_button("ws-new-close")
                .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
        );
        let groups = self.ws_group_names();
        let current = new.group.clone();
        let picker = crate::ui::select_button(
            "ws-new-group-pick",
            current.clone().unwrap_or_else(|| "No Group".to_string()),
        )
        .dropdown_menu(move |mut menu, _, _| {
            let pick = move |to: Option<String>| {
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let to = to.clone();
                    with_app(app_of(window, cx), cx, |this, cx| {
                        if let Some(new) = this.ws_new.as_mut() {
                            new.group = to;
                        }
                        cx.notify();
                    });
                }
            };
            for group in &groups {
                menu = menu.item(
                    PopupMenuItem::new(group.clone())
                        .checked(current.as_deref() == Some(group.as_str()))
                        .on_click(pick(Some(group.clone()))),
                );
            }
            menu.item(
                PopupMenuItem::new("No Group")
                    .checked(current.is_none())
                    .on_click(pick(None)),
            )
        });
        let body = div()
            .flex()
            .flex_col()
            .px_4()
            .pt_3()
            .pb_4()
            .child(crate::ui::caption("NAME", cx))
            .child(Input::new(&new.input).font_family(ui.clone()))
            .child(div().h(px(10.)))
            .child(crate::ui::caption("GROUP", cx))
            .child(picker)
            .children(new.notice.clone().map(|notice| {
                div()
                    .pt_2()
                    .text_size(zrem(12.))
                    .font_family(ui.clone())
                    .text_color(red)
                    .child(notice)
            }));
        let footer = crate::ui::footer(
            crate::kbd::rich_colored("[enter] creates · [esc] cancels", muted),
            cx,
        )
        .child(
            Button::new("ws-new-cancel")
                .label("Cancel")
                .cancel()
                .footer()
                .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
        )
        .child(
            Button::new("ws-new-create")
                .label("Create")
                .primary()
                .footer()
                .on_click(cx.listener(|this, _, _, cx| this.create_workspace(cx))),
        );
        crate::ui::sheet_backdrop(cx)
            .id("ws-new-sheet")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| close(this, cx)),
            )
            .child(
                crate::ui::sheet_card(cx)
                    .id("ws-new-card")
                    .w_full()
                    .max_w(px(420.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(body)
                    .child(footer),
            )
            .sheet_in("ws-new-sheet-in")
            .into_any_element()
    }

    /// Stamp a workspace as just used: the home page lists it first.
    pub(super) fn touch_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.name == name) {
            w.last_used = Some(chrono::Utc::now().timestamp());
            self.persist_workspaces(cx);
        }
    }

    pub(super) fn open_collection(&mut self, name: String, cx: &mut Context<Self>) {
        if self
            .ws_draft
            .as_ref()
            .is_some_and(|(_, draft)| *draft != name)
        {
            self.discard_draft();
        }
        // Beside the list a click only looks: nothing is hidden, and the
        // list stays in its order.
        let beside = crate::settings::launcher() == Launcher::Panes;
        // The page opens on Local, the safe place to start, when the
        // workspace has anything there; otherwise on everything.
        let local = crate::db::ConnTag::Local;
        let has_local = self
            .workspaces
            .iter()
            .find(|w| w.name == name)
            .is_some_and(|w| {
                w.environments.iter().any(|e| e.tag() == Some(local))
                    || w.connections.iter().any(|conn| {
                        self.form
                            .saved
                            .iter()
                            .any(|c| c.id == *conn && c.tag == Some(local))
                    })
            });
        self.env_filter = (has_local && !beside).then_some(local);
        if !beside {
            self.touch_workspace(&name, cx);
        }
        self.home.pick = (self.workspaces.iter())
            .find(|w| w.name == name)
            .map(|w| Pick::Workspace(w.id.clone()));
        self.collection = Some(name);
        self.env_edit = None;
        self.board = None;
        self.review = None;
        self.issue = None;
        self.pulls = None;
        self.pr_form = None;
        self.close_commit(cx);
        self.load_branches(cx);
        self.collection_edit = None;
        self.collection_notice = None;
        self.reload_scripts(cx);
    }

    pub(super) fn close_collection(&mut self, cx: &mut Context<Self>) {
        self.commit_collection_name(cx);
        self.discard_draft();
        self.collection = None;
        self.env_edit = None;
        self.board = None;
        self.review = None;
        self.issue = None;
        self.pulls = None;
        self.close_commit(cx);
        self.collection_edit = None;
        self.collection_notice = None;
        self.clear_conn_search = true;
        cx.notify();
    }

    /// Open the popup that changes the workspace, its name ready for typing.
    pub(super) fn edit_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.collection.clone() else {
            return;
        };
        // (A new one starts with the field empty, to be typed into.)
        let draft = self.draft_untouched();
        self.collection_edit_was = name.clone();
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Workspace name");
            if !draft {
                st.set_value(name, window, cx);
            }
            st
        });
        let sub = cx.subscribe_here(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            // (A draft's name is taken by Create or Return, not by clicking
            // away: Cancel must be able to leave nothing.)
            InputEvent::Blur if this.draft_untouched() => {}
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_collection_name(cx),
            _ => {}
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search connections…"));
        let heard = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        if let Some(ix) = self.collection_ix() {
            self.ws_edit = Some(WsEdit::of(&self.workspaces[ix], search, heard));
        }
        self.collection_edit = Some((input, sub));
        self.collection_notice = None;
        cx.notify();
    }

    /// Take the typed name, unless it is empty or another workspace's.
    pub(super) fn commit_collection_name(&mut self, cx: &mut Context<Self>) {
        let (Some((input, _)), Some(ix)) = (&self.collection_edit, self.collection_ix()) else {
            return;
        };
        let new = input.read(cx).value().trim().to_string();
        // (Untouched: another window may have renamed the workspace since.)
        if new.is_empty() || new == self.workspaces[ix].name || new == self.collection_edit_was {
            return;
        }
        if self.workspaces.iter().any(|w| w.name == new) {
            self.collection_notice = Some(format!("Another workspace is called “{new}”."));
            cx.notify();
            return;
        }
        self.workspaces[ix].name = new.clone();
        self.collection_edit_was = new.clone();
        self.collection = Some(new);
        self.collection_notice = None;
        self.persist_workspaces(cx);
    }

    pub(super) fn finish_collection_edit(&mut self, cx: &mut Context<Self>) {
        self.collection_notice = None;
        self.commit_collection_name(cx);
        // (A name that is taken stays in the box, to be changed.)
        if self.collection_notice.is_some() {
            return;
        }
        self.leave_collection_edit(cx);
    }

    /// Close the popup whatever is in its name box: a name that can't be
    /// used is dropped, and the workspace keeps the one it has.
    pub(super) fn leave_collection_edit(&mut self, cx: &mut Context<Self>) {
        self.commit_collection_name(cx);
        self.collection_notice = None;
        self.collection_edit = None;
        self.ws_edit = None;
        cx.notify();
    }

    pub(super) fn delete_workspace(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (By its id: another window may rename it, or give the name to
        // another one, before the answer.)
        let Some(id) = (self.workspaces.iter().find(|w| w.name == name)).map(|w| w.id.clone())
        else {
            return;
        };
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            &format!("Delete the workspace “{name}”?"),
            Some("Its connections and the linked folders stay as they are."),
            "Delete",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if !answer.await {
                return;
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                // Its environments' variables and private folders go too.
                let Some(at) = this.workspaces.iter().position(|w| w.id == id) else {
                    return;
                };
                let open = this.collection_ix() == Some(at);
                let gone = this.workspaces.remove(at);
                for env in &gone.environments {
                    env.forget(&gone);
                }
                this.forget_scripts_of(&id, cx);
                if open {
                    this.collection = None;
                    this.collection_edit = None;
                }
                this.persist_workspaces(cx);
            });
        })
        .detach();
    }

    /// Put a saved connection (by id) into a workspace, or take it out.
    pub(super) fn toggle_in_workspace(
        &mut self,
        workspace: &str,
        connection: &str,
        cx: &mut Context<Self>,
    ) {
        let adding = self
            .workspaces
            .iter()
            .find(|w| w.name == workspace)
            .is_some_and(|w| !w.connections.iter().any(|c| c == connection));
        if adding && let Some(why) = self.name_clash_in(workspace, connection) {
            self.toast_about_connections(why, cx);
            return;
        }
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.name == workspace) {
            w.toggle(connection);
            self.persist_workspaces(cx);
        }
    }

    /// Whether `workspace` already has a connection called what `connection`
    /// (an id) is: what to say then. A workspace's names are its own:
    /// two "Database"s in one can't be told apart.
    fn name_clash_in(&self, workspace: &str, connection: &str) -> Option<String> {
        let name = crate::db::by_id(&self.form.saved, connection)?.name.clone();
        let within = [workspace.to_string()];
        workspaces::name_clash(
            &self.form.saved,
            &self.workspaces,
            &name,
            Some(connection),
            &within,
        )
        .then(|| {
            format!("“{workspace}” has a connection named “{name}” already. Rename one first.")
        })
    }

    /// The workspaces' names, and whether each holds `connection` (an id).
    pub(crate) fn workspaces_with(&self, connection: &str) -> Vec<(String, bool)> {
        self.workspaces
            .iter()
            .map(|w| {
                (
                    w.name.clone(),
                    w.connections.iter().any(|c| c == connection),
                )
            })
            .collect()
    }

    /// Put a saved connection (by id) into a workspace (nothing when it is
    /// there).
    pub(crate) fn add_to_workspace(
        &mut self,
        workspace: &str,
        connection: &str,
        cx: &mut Context<Self>,
    ) {
        let there = self
            .workspaces
            .iter()
            .find(|w| w.name == workspace)
            .is_some_and(|w| w.connections.iter().any(|c| c == connection));
        if !there && let Some(why) = self.name_clash_in(workspace, connection) {
            self.toast(false, why);
            cx.notify();
            return;
        }
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.name == workspace)
            && !w.connections.iter().any(|c| c == connection)
        {
            w.toggle(connection);
            self.persist_workspaces(cx);
        }
    }

    /// A connection made from a workspace's page: it joins that workspace.
    /// (An id: it may have been renamed since.)
    pub(crate) fn adopt_into_workspace(
        &mut self,
        workspace: &str,
        connection: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == workspace)
            && !w.connections.iter().any(|c| c == connection)
        {
            w.connections.push(connection.to_string());
            self.persist_workspaces(cx);
        }
    }

    /// A connection (by id) was deleted: no workspace keeps it.
    pub(super) fn forget_in_workspaces(&mut self, connection: &str, cx: &mut Context<Self>) {
        if workspaces::forget_connection(&mut self.workspaces, connection) {
            self.persist_workspaces(cx);
        }
    }

    /// Link folders and `.code-workspace` files, as many as are picked.
    pub(super) fn add_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Link".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update_main(cx, |this, _, cx| {
                let editor = Editor::preferred();
                let mut refused = 0;
                let Some(w) = this.open_workspace_mut() else {
                    return;
                };
                for path in paths {
                    let workspace_file = path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("code-workspace"));
                    if path.is_dir() || workspace_file {
                        w.link(path, editor);
                    } else {
                        refused += 1;
                    }
                }
                this.collection_notice = (refused > 0)
                    .then(|| "Only folders and .code-workspace files can be linked.".to_string());
                this.persist_workspaces(cx);
            });
        })
        .detach();
    }

    /// Open one link, in its own editor or in `other`.
    fn open_code(&mut self, path: &str, other: Option<Editor>, cx: &mut Context<Self>) {
        let Some(link) = self
            .collection_ix()
            .and_then(|w| self.workspaces[w].code.iter().find(|l| l.path == path))
            .cloned()
        else {
            return;
        };
        self.collection_notice = link.open_in(other.unwrap_or(link.editor)).err();
        cx.notify();
    }

    /// Open every link, each in its own editor window.
    fn open_all_code(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.collection_ix() else {
            return;
        };
        let failed: Vec<String> = self.workspaces[ix]
            .code
            .iter()
            .filter_map(|link| link.open_in(link.editor).err())
            .collect();
        self.collection_notice = (!failed.is_empty()).then(|| failed.join(" "));
        cx.notify();
    }

    fn set_code_editor(&mut self, path: &str, editor: Editor, cx: &mut Context<Self>) {
        if let Some(link) = self
            .open_workspace_mut()
            .and_then(|w| w.code.iter_mut().find(|l| l.path == path))
        {
            link.editor = editor;
            self.persist_workspaces(cx);
        }
    }

    fn remove_code(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(w) = self.open_workspace_mut() {
            w.code.retain(|l| l.path != path);
            self.persist_workspaces(cx);
        }
    }

    /// Right-click menu of a workspace row.
    pub(super) fn workspace_menu(
        name: String,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> PopupMenu {
        // Read when the menu opens, not while rendering every row.
        let Some(app) = app_of(window, cx) else {
            return menu;
        };
        let (groups, current) = {
            let this = app.read(cx);
            let current = this
                .workspaces
                .iter()
                .find(|w| w.name == name)
                .and_then(|w| w.group.clone());
            (this.ws_group_names(), current)
        };
        let moved = name.clone();
        let group_menu = PopupMenu::build(window, cx, move |mut m, _, _| {
            for group in &groups {
                let (workspace, to) = (moved.clone(), group.clone());
                m = m.item(
                    PopupMenuItem::new(group.clone())
                        .checked(current.as_deref() == Some(group.as_str()))
                        .on_click(move |_, window, cx| {
                            with_app(app_of(window, cx), cx, |this, cx| {
                                this.move_ws_to_group(&workspace, Some(to.clone()), cx)
                            });
                        }),
                );
            }
            let (none, fresh) = (moved.clone(), moved.clone());
            m.item(
                PopupMenuItem::new("No Group")
                    .checked(current.is_none())
                    .on_click(move |_, window, cx| {
                        with_app(app_of(window, cx), cx, |this, cx| {
                            this.move_ws_to_group(&none, None, cx)
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("New Group…").on_click(move |_, window, cx| {
                    with_app(app_of(window, cx), cx, |this, cx| {
                        let group = this.new_ws_group(window, cx);
                        this.move_ws_to_group(&fresh, Some(group), cx);
                    });
                }),
            )
        });
        let (open, edit, code, delete) = (name.clone(), name.clone(), name.clone(), name);
        menu.item(PopupMenuItem::new("Open").on_click(move |_, window, cx| {
            with_app(app_of(window, cx), cx, |this, cx| {
                this.open_collection(open.clone(), cx)
            });
        }))
        .item(PopupMenuItem::new("Edit…").on_click(move |_, window, cx| {
            with_app(app_of(window, cx), cx, |this, cx| {
                this.open_collection(edit.clone(), cx);
                this.edit_collection(window, cx);
            });
        }))
        .item(
            PopupMenuItem::new("Open All Code").on_click(move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    this.open_collection(code.clone(), cx);
                    this.open_all_code(cx);
                });
            }),
        )
        .separator()
        .item(PopupMenuItem::submenu("Move to Group", group_menu))
        .separator()
        .item(crate::theme::danger_item(
            "Delete…",
            move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    this.delete_workspace(delete.clone(), window, cx)
                });
            },
        ))
    }

    /// "Add to Workspace ▸" for a connection's menu: every workspace,
    /// ticked when the connection is in it. None while there are none.
    pub(super) fn add_to_workspace_menu(
        ix: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<PopupMenu>> {
        let app = app_of(window, cx)?;
        let app = app.read(cx);
        let connection = app.form.saved.get(ix)?.id.clone();
        let spaces: Vec<(String, bool)> = app
            .workspaces
            .iter()
            .map(|w| (w.name.clone(), w.connections.contains(&connection)))
            .collect();
        if spaces.is_empty() {
            return None;
        }
        Some(PopupMenu::build(window, cx, move |mut m, _, _| {
            for (name, inside) in &spaces {
                let (workspace, connection) = (name.clone(), connection.clone());
                m = m.item(PopupMenuItem::new(name.clone()).checked(*inside).on_click(
                    move |_, window, cx| {
                        with_app(app_of(window, cx), cx, |this, cx| {
                            this.toggle_in_workspace(&workspace, &connection, cx)
                        });
                    },
                ));
            }
            m
        }))
    }

    /// Every workspace group, in order.
    pub(super) fn ws_group_names(&self) -> Vec<String> {
        workspaces::groups_of(&self.workspaces, &self.ws_groups)
    }

    fn persist_ws_groups(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = workspaces::save_groups(&self.ws_groups) {
            self.collection_notice = Some(format!("Save failed: {e:#}"));
        }
        self.share_lists(cx);
        cx.notify();
    }

    /// "New Group": add `New Group`, `New Group 2`… and edit its name in
    /// place. Returns the name it starts with.
    pub(super) fn new_ws_group(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        let name = workspaces::free_group_name(&self.ws_group_names());
        self.ws_groups.push(name.clone());
        self.persist_ws_groups(cx);
        self.start_ws_group_rename(name.clone(), window, cx);
        name
    }

    fn start_ws_group_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Group name");
            st.set_value(name.clone(), window, cx);
            st
        });
        let sub = cx.subscribe_here(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_ws_group_rename(cx),
            _ => {}
        });
        input.update(cx, |st, cx| st.select_all(window, cx));
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.ws_group_renaming = Some((name, input, sub));
        cx.notify();
    }

    fn commit_ws_group_rename(&mut self, cx: &mut Context<Self>) {
        let Some((old, input, _sub)) = self.ws_group_renaming.take() else {
            return;
        };
        let new = input.read(cx).value().trim().to_string();
        if workspaces::rename_group(&mut self.workspaces, &mut self.ws_groups, &old, &new) {
            self.persist_ws_groups(cx);
            self.persist_workspaces(cx);
        }
        cx.notify();
    }

    /// Delete a group; its workspaces stay, in no group.
    fn delete_ws_group(&mut self, name: &str, cx: &mut Context<Self>) {
        workspaces::delete_group(&mut self.workspaces, &mut self.ws_groups, name);
        self.persist_ws_groups(cx);
        self.persist_workspaces(cx);
    }

    pub(super) fn move_ws_to_group(
        &mut self,
        workspace: &str,
        group: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.name == workspace) {
            w.group = group;
            self.persist_workspaces(cx);
        }
    }

    /// A group's title strip on the home screen: fold arrow, name (edited
    /// in place), count. `None` is the card of workspaces in no group.
    pub(super) fn ws_group_heading(
        &self,
        group: Option<&str>,
        count: usize,
        folded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let ui = crate::settings::ui_font();
        let title = group.unwrap_or("No Group").to_string();
        let key = ws_group_key(group);
        let editing = group.and_then(|g| {
            self.ws_group_renaming
                .as_ref()
                .filter(|(name, _, _)| name == g)
                .map(|(_, input, _)| input.clone())
        });
        let row = div()
            .id(SharedString::from(format!(
                "ws-group-{title}-{}",
                group.is_some()
            )))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .px(px(4.))
            .rounded(crate::theme::RADIUS_MD)
            .child(
                Icon::new(if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(px(14.))
                .text_color(muted),
            )
            .child(
                Icon::new(if group.is_some() {
                    IconName::Folder
                } else {
                    IconName::Inbox
                })
                .size(px(15.))
                .text_color(muted),
            )
            .child(match editing {
                Some(input) => div()
                    .flex_1()
                    .min_w_0()
                    // (Clicking in the field edits; it doesn't fold the group.)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(Input::new(&input).small().font_family(ui.clone()))
                    .into_any_element(),
                None => div()
                    .min_w_0()
                    .truncate()
                    .text_size(zrem(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_family(ui.clone())
                    .text_color(fg)
                    .child(title)
                    .into_any_element(),
            })
            .child(
                div()
                    .px(px(6.))
                    .rounded_full()
                    .bg(muted.opacity(0.14))
                    .text_size(zrem(11.))
                    .font_family(ui)
                    .text_color(muted)
                    .child(count.to_string()),
            )
            // A hairline carries the heading across to the page's edge.
            .child(div().flex_1().h(px(1.)).ml_1().bg(border.opacity(0.7)))
            .hover(|d| d.bg(muted.opacity(0.08)))
            .on_click(cx.listener(move |_, _, _, cx| {
                crate::settings::toggle_group_collapsed(cx, &key);
                cx.notify();
            }));
        let Some(group) = group.map(String::from) else {
            return row.into_any_element();
        };
        row.context_menu(move |menu, _, _| Self::ws_group_menu(group.clone(), menu))
            .into_any_element()
    }

    /// Right-click menu of a group.
    pub(super) fn ws_group_menu(group: String, menu: PopupMenu) -> PopupMenu {
        let (rename, delete) = (group.clone(), group.clone());
        menu.item(
            PopupMenuItem::new("Rename Group").on_click(move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    this.start_ws_group_rename(rename.clone(), window, cx)
                });
            }),
        )
        .item(crate::theme::danger_item(
            "Delete Group",
            move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    this.delete_ws_group(&delete, cx)
                });
            },
        ))
    }

    /// The workspaces as the home page lists them, the one used last first
    /// (an unused "New Workspace" draft isn't one of them).
    pub(super) fn workspaces_by_use(&self) -> Vec<&Workspace> {
        let draft = self.draft_id();
        let mut all = workspaces::by_use(&self.workspaces, &self.form.saved);
        all.retain(|w| Some(&w.id) != draft.as_ref());
        all
    }

    /// One linked folder or workspace file.
    fn code_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(link) = self
            .collection_ix()
            .and_then(|w| self.workspaces[w].code.get(ix))
        else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let ui = crate::settings::ui_font();
        let gone = !std::path::Path::new(&link.path).exists();
        let (kind, icon) = if link.is_workspace_file() {
            ("Code workspace", IconName::Layers)
        } else {
            ("Folder", IconName::Folder)
        };
        let editor = link.editor;
        let other = Editor::ALL
            .into_iter()
            .find(|e| *e != editor)
            .unwrap_or(editor);
        let path = std::path::PathBuf::from(&link.path);
        // (A menu left open finds its link by the path: another window may
        // have taken one out of the list.)
        let at: SharedString = link.path.clone().into();
        let trailing = {
            div()
                .id(("ws-code-side", ix))
                .on_click(|_, _, cx| cx.stop_propagation())
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .children(self.branch_of(&link.path, ix, cx))
                .child(
                    Button::new(("ws-code-editor", ix))
                        .ghost()
                        .small()
                        .label(editor.label())
                        .tooltip("The editor it opens in")
                        .dropdown_caret(true)
                        .dropdown_menu({
                            let at = at.clone();
                            move |mut menu, _, _| {
                                for choice in Editor::ALL {
                                    let at = at.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(choice.label())
                                            .checked(choice == editor)
                                            .on_click(move |_, window, cx| {
                                                with_app(app_of(window, cx), cx, |this, cx| {
                                                    this.set_code_editor(&at, choice, cx)
                                                });
                                            }),
                                    );
                                }
                                let at = at.clone();
                                menu.separator().item(crate::theme::danger_item(
                                    "Remove Link",
                                    move |_, window, cx| {
                                        with_app(app_of(window, cx), cx, |this, cx| {
                                            this.remove_code(&at, cx)
                                        });
                                    },
                                ))
                            }
                        }),
                )
                .into_any_element()
        };
        div()
            .id(("ws-code", ix))
            .flex()
            .items_center()
            .gap(px(12.))
            .w_full()
            .h(px(52.))
            .px(px(16.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .hover(|d| d.bg(muted.opacity(0.08)))
            .child(
                div()
                    .flex_none()
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).size(px(18.)).text_color(muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(14.))
                            .line_height(zrem(19.))
                            .font_weight(FontWeight::MEDIUM)
                            .font_family(ui.clone())
                            .text_color(if gone { muted } else { fg })
                            .child(link.title()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(12.))
                            .line_height(zrem(16.))
                            .font_family(ui.clone())
                            .text_color(muted)
                            .child(if gone {
                                format!("Missing · {}", link.path)
                            } else {
                                format!("{kind} · {}", link.path)
                            }),
                    ),
            )
            .child(trailing)
            .on_click({
                let at = at.clone();
                cx.listener(move |this, _, _, cx| this.open_code(&at, None, cx))
            })
            .context_menu(move |menu, _, _| {
                let reveal = path.clone();
                let (open, elsewhere, gone) = (at.clone(), at.clone(), at.clone());
                menu.item(
                    PopupMenuItem::new(format!("Open in {}", editor.label())).on_click(
                        move |_, window, cx| {
                            with_app(app_of(window, cx), cx, |this, cx| {
                                this.open_code(&open, None, cx)
                            });
                        },
                    ),
                )
                .item(
                    PopupMenuItem::new(format!("Open in {}", other.label())).on_click(
                        move |_, window, cx| {
                            with_app(app_of(window, cx), cx, |this, cx| {
                                this.open_code(&elsewhere, Some(other), cx)
                            });
                        },
                    ),
                )
                .item(
                    PopupMenuItem::new(crate::theme::REVEAL_LABEL)
                        .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                )
                .separator()
                .item(crate::theme::danger_item(
                    "Remove Link",
                    move |_, window, cx| {
                        with_app(app_of(window, cx), cx, |this, cx| {
                            this.remove_code(&gone, cx)
                        });
                    },
                ))
            })
            .into_any_element()
    }

    /// "Add Connection": a new one, or one already saved.
    pub(super) fn add_connection_button(
        &self,
        w: &Workspace,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // One menu for both ways in: a new connection made
        // here, or one already saved, picked by name (with its
        // workspace: another's "Database" says whose).
        let this = cx.entity();
        let workspace = w.name.clone();
        let others: Vec<(String, String)> = self
            .form
            .saved
            .iter()
            .filter(|c| !w.connections.contains(&c.id))
            .map(|c| {
                (
                    c.id.clone(),
                    workspaces::qualified_name(&self.workspaces, c),
                )
            })
            .collect();
        Button::new("ws-add-conn")
            .toolbar_icon(IconName::Plus)
            .label("Add Connection")
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.max_h(px(420.)).item(
                    PopupMenuItem::new("New Connection…")
                        .icon(IconName::Plus)
                        .on_click({
                            let workspace = workspace.clone();
                            move |_, window, cx| {
                                crate::dialog::ConnDialog::open_for_workspace(
                                    workspace.clone(),
                                    app_of(window, cx),
                                    cx,
                                );
                            }
                        }),
                );
                if others.is_empty() {
                    return menu;
                }
                menu = menu.separator().label("Add a Saved Connection");
                for (id, label) in &others {
                    let (this, workspace, id) = (this.clone(), workspace.clone(), id.clone());
                    menu =
                        menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| {
                            this.update(cx, |app, cx| app.add_to_workspace(&workspace, &id, cx));
                        }));
                }
                if others.len() > 1 {
                    let (this, several) = (this.clone(), workspace.clone());
                    menu = menu
                        .separator()
                        .item(PopupMenuItem::new("Choose Several…").on_click(
                            move |_, window, cx| {
                                this.update(cx, |app, cx| {
                                    // (From the home page: on its own.)
                                    if app.collection.as_ref() != Some(&several) {
                                        app.open_collection(several.clone(), cx);
                                    }
                                    app.edit_collection(window, cx)
                                });
                            },
                        ));
                }
                menu
            })
            .into_any_element()
    }

    /// The open workspace's page: the welcome screen's right pane.
    /// "Local · Development · Staging · Production · All Environments":
    /// narrows the page's connections and profiles to one environment.
    fn env_filter_bar(&self, wix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::db::ConnTag;
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let sel_bg = crate::theme::selection(t);
        let ui = crate::settings::ui_font();
        let w = &self.workspaces[wix];
        let tags: Vec<Option<ConnTag>> = w
            .connections
            .iter()
            .map(|id| crate::db::by_id(&self.form.saved, id).and_then(|c| c.tag))
            .collect();
        let count = |tag: ConnTag| tags.iter().filter(|t| **t == Some(tag)).count();
        let mut choices: Vec<(Option<ConnTag>, String, usize)> = Vec::new();
        for tag in ConnTag::ALL {
            // An environment nothing here is marked with isn't offered.
            let profiles = w.environments.iter().any(|e| e.tag() == Some(tag));
            if count(tag) == 0 && !profiles && self.env_filter != Some(tag) {
                continue;
            }
            let label = tag.label();
            let label = format!("{}{}", label[..1].to_uppercase(), &label[1..]);
            choices.push((Some(tag), label, count(tag)));
        }
        // Each environment first; everything at once comes last.
        choices.push((None, "All Environments".to_string(), tags.len()));
        // With nothing to choose between, there is no filter to show.
        if choices.len() < 3 && self.env_filter.is_none() {
            return None;
        }
        let mut bar = div().flex().flex_wrap().items_center().gap_1p5();
        for (ix, (tag, label, n)) in choices.into_iter().enumerate() {
            let active = self.env_filter == tag;
            bar = bar.child(
                div()
                    .id(("ws-env-filter", ix))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(26.))
                    .px(px(10.))
                    .rounded_full()
                    .border_1()
                    .border_color(if active {
                        gpui::transparent_black()
                    } else {
                        border
                    })
                    .when(active, |d| d.bg(sel_bg))
                    .when(!active, |d| d.hover(|d| d.bg(muted.opacity(0.1))))
                    .text_size(zrem(12.))
                    .font_family(ui.clone())
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(fg)
                    .when_some(tag, |d, tag| {
                        d.child(div().size(px(7.)).rounded_full().bg(rgb(tag.color())))
                    })
                    .child(label)
                    .child(div().text_color(muted).child(n.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.env_filter = tag;
                        cx.notify();
                    })),
            );
        }
        Some(bar.into_any_element())
    }

    pub(super) fn render_collection(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        if self.env_edit.is_some() {
            return self.render_env_editor(wix, cx);
        }
        if self.issue.is_some() {
            return self.render_issue(cx);
        }
        if self.review.is_some() {
            return self.render_review(wix, cx);
        }
        // (The board has the pull requests on it.)
        if self.board.is_some() {
            return self.render_board(wix, cx);
        }
        if self.pulls.is_some() {
            return self.render_pulls(wix, cx);
        }
        let header = crate::ui::back_bar(
            crate::ui::back_button("ws-back", "Home")
                .on_click(cx.listener(|this, _, _, cx| this.close_collection(cx))),
            cx,
        )
        .child(div().flex_1())
        // What was started here goes on running: the way back to it.
        .when(self.local_count(cx) > 0, |d| {
            d.child(
                Button::new("ws-terminals")
                    .toolbar_icon(IconName::SquareTerminal)
                    .label(format!("Terminals ({})", self.local_count(cx)))
                    .on_click(cx.listener(|this, _, _, cx| this.show_local(cx))),
            )
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(self.workspace_page(wix, cx))
            .into_any_element()
    }

    /// One workspace: the same page on its own and beside the list.
    pub(super) fn workspace_page(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let (muted, red) = (cx.theme().muted_foreground, cx.theme().red);
        let ui = crate::settings::ui_font();
        let w = &self.workspaces[wix];
        let hint = |text: &'static str| {
            div()
                .px(px(16.))
                .py(px(14.))
                .text_size(zrem(13.))
                .font_family(ui.clone())
                .text_color(muted)
                .child(text)
        };

        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .w_full()
            .max_w(px(1040.))
            .px(px(24.))
            .py(px(20.))
            .child(self.workspace_header(w, cx))
            // (In the popup, while it is open.)
            .children(
                (self.collection_notice.clone())
                    .filter(|_| self.collection_edit.is_none())
                    .map(|notice| {
                        div()
                            .id("ws-notice")
                            .text_size(zrem(12.))
                            .text_color(red)
                            .child(notice)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.collection_notice = None;
                                cx.notify();
                            }))
                    }),
            )
            .child(self.ways_in(w, cx))
            .children(self.env_filter_bar(wix, cx));
        let mut body = framed(cx);
        let filter = self.env_filter;
        let found: Vec<Option<usize>> = w
            .connections
            .iter()
            .map(|id| self.form.saved.iter().position(|c| c.id == *id))
            .collect();
        let shown: Vec<Option<usize>> = found
            .iter()
            .copied()
            .filter(|at| match (filter, at) {
                (None, _) => true,
                (Some(tag), Some(ix)) => self.form.saved[*ix].tag == Some(tag),
                (Some(_), None) => false,
            })
            .collect();
        body = body.child(section_heading(
            IconName::Database,
            "Connections",
            if filter.is_some() {
                format!("{} of {}", shown.len(), found.len())
            } else {
                found.len().to_string()
            },
            Some(self.add_connection_button(w, cx)),
            cx,
        ));
        if w.connections.is_empty() {
            body = body.child(hint("No connections yet."));
        } else if shown.is_empty() {
            body = body.child(hint("No connection here is marked with this environment."));
        }
        for at in shown {
            match at {
                Some(ix) => {
                    body = body.child(self.recent_row("ws-conn", None, ix, false, cx));
                    // A server many projects share: where this one's
                    // lives on it (written on the server's Projects tab).
                    let place = self.form.saved.get(ix).and_then(|conn| {
                        conn.projects.iter().find(|p| p.workspace == w.id)?.place()
                    });
                    if let Some(place) = place {
                        body = body.child(
                            div()
                                .pl(px(58.))
                                .pr(px(16.))
                                .py(px(6.))
                                .truncate()
                                .text_size(zrem(12.))
                                .font_family(ui.clone())
                                .text_color(muted)
                                .child(format!("This project on it: {place}")),
                        );
                    }
                }
                // (Deleted elsewhere; normally removed with it.)
                None => body = body.child(hint("A connection that no longer exists.")),
            }
        }
        page = page.child(body);
        let mut body = framed(cx);
        body = body.child(section_heading(
            IconName::Code,
            "Code",
            w.code.len().to_string(),
            Some(
                Button::new("ws-add-code")
                    .toolbar_icon(IconName::Plus)
                    .label("Link Code")
                    .tooltip("Link a Folder or a .code-workspace File")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_code(window, cx);
                    }))
                    .into_any_element(),
            ),
            cx,
        ));
        if w.code.is_empty() {
            body = body.child(hint(
                "No folder linked yet. Link one to open it in your editor and run its scripts.",
            ));
        }
        for ix in 0..w.code.len() {
            body = body.child(self.code_row(ix, cx));
            let path = w.code[ix].path.clone();
            body = body
                .children(self.commit_form_view(&path, cx))
                .children(self.pr_form_view(&path, cx))
                .children(self.listed_folder_rows(ix, cx));
        }
        page = page.child(body);
        // (Scripts come from linked code: nothing to show before that.)
        if !w.code.is_empty() {
            page = page.child(framed(cx).child(self.scripts_section(wix, cx)));
        }
        page = page
            .child(framed(cx).child(self.environments_section(wix, cx)))
            .child(self.github_section(w, cx));

        div()
            .id(SharedString::from(format!("ws-page-{}", w.id)))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .font_family(crate::settings::ui_font())
            .child(div().flex().justify_center().child(page))
            .into_any_element()
    }
}
