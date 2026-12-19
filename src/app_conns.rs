//! Connection manager on the welcome screen (child module of `app`), laid
//! Out' connection window:
//!
//! - toolbar: `+` (New Connection / New Group) and "Search for connection…"
//! - "Recent" (last used first, ⌘1–⌘5)
//! - groups (collapsible, renamable inline, can be empty) and ungrouped
//!   profiles; each row = round `Pg` badge · name · inline colored tag
//!   `(production)` · `host : database` underneath (+ `via ssh`)
//! - right-click a row: Connect · New ▸ · Edit… · Duplicate · Copy as URL ·
//!   Move to Group ▸ · Delete…; right-click a group: New Connection · Rename ·
//!   Delete Group (members become ungrouped).

use crate::ui::SheetIn as _;
use gpui_kit::component::input::InputEvent;
use gpui_kit::component::menu::PopupMenu;

use super::*;
use crate::dialog::ConnDialog;

impl ThumbiApp {
    /// Indexes of the profiles actually connected to, most recent first
    /// (imported or never-used profiles aren't "recent").
    pub(super) fn recent_indexes(&self) -> Vec<usize> {
        let mut ix: Vec<usize> = (0..self.form.saved.len())
            .filter(|&i| self.form.saved[i].last_used.is_some())
            .collect();
        ix.sort_by_key(|&i| std::cmp::Reverse(self.form.saved[i].last_used.unwrap_or(0)));
        ix
    }

    /// All group names: explicit (groups.json) ∪ referenced by profiles.
    pub(super) fn folders(&self) -> Vec<String> {
        let mut f: Vec<String> = self.groups.clone();
        f.extend(self.form.saved.iter().filter_map(|c| c.folder.clone()));
        f.sort_by_key(|s| s.to_lowercase());
        f.dedup();
        f
    }

    fn persist_saved(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = db::save_connections(&self.form.saved) {
            self.form.notice = Some((false, format!("Save failed: {e:#}")));
        }
        cx.notify();
    }

    fn persist_groups(&mut self, cx: &mut Context<Self>) {
        let _ = db::save_groups(&self.groups);
        cx.notify();
    }

    fn move_to_folder(&mut self, ix: usize, folder: Option<String>, cx: &mut Context<Self>) {
        if let Some(c) = self.form.saved.get_mut(ix) {
            c.folder = folder;
        }
        self.persist_saved(cx);
    }

    /// "New Group": add `New Group`, `New Group 2`… and edit its name inline.
    pub(super) fn new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.folders();
        let mut name = "New Group".to_string();
        let mut n = 2;
        while existing.contains(&name) {
            name = format!("New Group {n}");
            n += 1;
        }
        self.groups.push(name.clone());
        self.persist_groups(cx);
        // Its name is typed in the Connections popup: open it when this was
        // asked for on the home page.
        if self.screen == AppScreen::Connection {
            self.conn_manager = true;
        }
        self.start_group_rename(name, window, cx);
    }

    fn start_group_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value(name.clone(), window, cx);
            st
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_group_rename(cx),
            _ => {}
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.group_renaming = Some((name, input, sub));
        cx.notify();
    }

    fn commit_group_rename(&mut self, cx: &mut Context<Self>) {
        let Some((old, input, _sub)) = self.group_renaming.take() else {
            return;
        };
        let new = input.read(cx).value().trim().to_string();
        if new.is_empty() || new == old {
            cx.notify();
            return;
        }
        for g in &mut self.groups {
            if *g == old {
                *g = new.clone();
            }
        }
        if !self.groups.contains(&new) {
            self.groups.push(new.clone());
        }
        for c in &mut self.form.saved {
            if c.folder.as_deref() == Some(old.as_str()) {
                c.folder = Some(new.clone());
            }
        }
        if self.conn_pick == FolderPick::Group(old.clone()) {
            self.conn_pick = FolderPick::Group(new);
        }
        self.persist_groups(cx);
        self.persist_saved(cx);
    }

    /// Delete a group; its profiles move to the top level (nothing is lost).
    pub(super) fn delete_group(&mut self, name: String, cx: &mut Context<Self>) {
        if self.conn_pick == FolderPick::Group(name.clone()) {
            self.conn_pick = FolderPick::All;
        }
        self.groups.retain(|g| *g != name);
        for c in &mut self.form.saved {
            if c.folder.as_deref() == Some(name.as_str()) {
                c.folder = None;
            }
        }
        self.persist_groups(cx);
        self.persist_saved(cx);
    }

    fn delete_connection(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name)) = self
            .form
            .saved
            .get(ix)
            .map(|c| (c.id.clone(), c.name.clone()))
        else {
            return;
        };
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &format!("Delete “{name}”?"),
            Some(
                &match crate::workspaces::using(&self.workspaces, &id, &self.form.saved).len() {
                    0 => "The saved profile and its stored passwords are removed.".to_string(),
                    1 => "The saved profile and its stored passwords are removed. It also \
                      leaves the workspace that uses it."
                        .to_string(),
                    n => format!(
                        "The saved profile and its stored passwords are removed. It also \
                     leaves the {n} workspaces that use it."
                    ),
                },
            ),
            "Delete",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if !answer.await {
                return;
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(pos) = this.form.saved.iter().position(|c| c.id == id) {
                    let gone = this.form.saved.remove(pos);
                    // A tunnel that went through it keeps the address it
                    // had, as fields of its own.
                    for ssh in this.form.saved.iter_mut().filter_map(|c| c.ssh.as_mut()) {
                        if ssh.server.as_deref() == Some(id.as_str()) {
                            ssh.server = None;
                        }
                    }
                    db::delete_secrets(&gone);
                    this.forget_in_workspaces(&id, cx);
                    this.persist_saved(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn matches_search(&self, ix: usize, q: &str) -> bool {
        if q.is_empty() {
            return true;
        }
        self.form.saved.get(ix).is_some_and(|c| {
            [&c.name, &c.host, &c.database]
                .iter()
                .any(|f| f.to_lowercase().contains(q))
        })
    }

    /// Right-click menu of a saved connection (welcome list, connection
    /// manager, connections-tree sidebar).
    pub(super) fn connection_menu(
        ix: usize,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> PopupMenu {
        // Read when the menu opens, not while rendering every row.
        let folders = cx.global::<ThumbiHandle>().0.read(cx).folders();
        let call = |f: fn(&mut ThumbiApp, usize, &mut Window, &mut Context<ThumbiApp>)| {
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let view = cx.global::<ThumbiHandle>().0.clone();
                view.update(cx, |this, cx| f(this, ix, window, cx));
            }
        };
        let move_menu = PopupMenu::build(window, cx, move |mut m, _, _| {
            m = m.item(PopupMenuItem::new("No Group").on_click(move |_, _, cx| {
                let view = cx.global::<ThumbiHandle>().0.clone();
                view.update(cx, |this, cx| this.move_to_folder(ix, None, cx));
            }));
            for f in &folders {
                let go = f.clone();
                m = m.item(PopupMenuItem::new(f.clone()).on_click(move |_, _, cx| {
                    let view = cx.global::<ThumbiHandle>().0.clone();
                    view.update(cx, |this, cx| this.move_to_folder(ix, Some(go.clone()), cx));
                }));
            }
            m
        });
        let new_menu = PopupMenu::build(window, cx, |m, _, _| {
            m.item(PopupMenuItem::new("Connection…").on_click(|_, window, cx| {
                window.dispatch_action(Box::new(NewConnection), cx);
            }))
            .item(PopupMenuItem::new("Group").on_click(|_, window, cx| {
                let view = cx.global::<ThumbiHandle>().0.clone();
                view.update(cx, |this, cx| this.new_group(window, cx));
            }))
            .item(PopupMenuItem::new("Workspace").on_click(|_, window, cx| {
                window.dispatch_action(Box::new(NewWorkspace), cx);
            }))
        });
        let workspace_menu = Self::add_to_workspace_menu(ix, window, cx);
        // A tunnel whose typed details are a saved server's: offer to go
        // through that server by name, so it follows it from now on.
        let same_server = {
            let app = cx.global::<ThumbiHandle>().0.read(cx);
            app.form
                .saved
                .get(ix)
                .and_then(|c| db::matching_server(c, &app.form.saved))
        };
        menu.item(
            PopupMenuItem::new("Connect")
                .on_click(call(|this, ix, w, cx| this.open_saved(ix, w, cx))),
        )
        .separator()
        .item(PopupMenuItem::submenu("New", new_menu))
        .item(
            PopupMenuItem::new("Edit…").on_click(call(|this, ix, _w, cx| {
                if let Some(c) = this.form.saved.get(ix).cloned() {
                    ConnDialog::open_edit(c, false, cx);
                }
            })),
        )
        .item(
            PopupMenuItem::new("Duplicate").on_click(call(|this, ix, _w, cx| {
                if let Some(c) = this.form.saved.get(ix).cloned() {
                    ConnDialog::open_edit(c, true, cx);
                }
            })),
        )
        .when_some(same_server, |menu, server| {
            let label = format!("Use Saved Server “{server}”");
            menu.item(PopupMenuItem::new(label).on_click(
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let server = server.clone();
                    let view = cx.global::<ThumbiHandle>().0.clone();
                    view.update(cx, |this, cx| {
                        if let Some(ssh) = this.form.saved.get_mut(ix).and_then(|c| c.ssh.as_mut())
                        {
                            ssh.server = Some(server);
                        }
                        this.persist_saved(cx);
                    });
                },
            ))
        })
        .separator()
        .item(
            PopupMenuItem::new("Copy as URL").on_click(call(|this, ix, _w, cx| {
                if let Some(c) = this.form.saved.get(ix) {
                    cx.write_to_clipboard(ClipboardItem::new_string(c.url()));
                }
            })),
        )
        .item(PopupMenuItem::submenu("Move to Group", move_menu))
        .when_some(workspace_menu, |menu, sub| {
            menu.item(PopupMenuItem::submenu("Add to Workspace", sub))
        })
        .separator()
        .item(crate::theme::danger_item(
            "Delete…",
            call(|this, ix, w, cx| this.delete_connection(ix, w, cx)),
        ))
    }

    pub(super) fn toggle_conn_manager(&mut self, cx: &mut Context<Self>) {
        self.conn_manager = !self.conn_manager;
        self.regroup_local_connections();
        self.focus_conn_search = self.conn_manager;
        cx.notify();
    }

    fn pick_matches(&self, ix: usize, q: &str) -> bool {
        let Some(c) = self.form.saved.get(ix) else {
            return false;
        };
        // A search looks through every folder.
        if !q.is_empty() {
            return self.matches_search(ix, q);
        }
        match &self.conn_pick {
            FolderPick::All => true,
            FolderPick::Ungrouped => c.folder.is_none(),
            FolderPick::Group(g) => c.folder.as_deref() == Some(g.as_str()),
            FolderPick::Kind(kind) => Kind::of(c.engine) == *kind,
        }
    }

    /// A kind's heading in the manager's list. Databases carry Backup and
    /// Restore, which work on any saved database.
    fn kind_heading(&self, kind: Kind, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let (muted, fg) = (cx.theme().muted_foreground, cx.theme().foreground);
        let tool = |id: &'static str,
                    label: &'static str,
                    icon: IconName,
                    mode: fn() -> crate::backup::Mode| {
            Button::new(id)
                .toolbar_icon(icon)
                .label(label)
                .on_click(move |_, _, cx| crate::backup::BackupWindow::open(mode(), None, None, cx))
        };
        div()
            .flex()
            .items_center()
            // The actions drop under the heading when the window is narrow,
            // so none is ever cut off.
            .flex_wrap()
            .gap_x_2()
            .gap_y_1p5()
            // A plain heading, as on a workspace's page.
            .min_h(px(36.))
            .py(px(4.))
            .px(px(16.))
            .child(Icon::new(kind.icon()).size(px(15.)).text_color(muted))
            .child(
                div()
                    .text_size(zrem(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_family(crate::settings::ui_font())
                    .text_color(fg)
                    .child(kind.label()),
            )
            .child(
                div()
                    .px(px(6.))
                    .rounded_full()
                    .bg(muted.opacity(0.14))
                    .text_size(zrem(11.))
                    .text_color(muted)
                    .child(count.to_string()),
            )
            // A hairline carries the heading across to its actions.
            .child(
                div()
                    .flex_1()
                    .min_w(px(12.))
                    .h(px(1.))
                    .mx_1()
                    .bg(cx.theme().border.opacity(0.7)),
            )
            .when(kind == Kind::Databases, |d| {
                let actions = div().flex().flex_wrap().items_center().gap_2();
                d.child(
                    actions
                        .child(tool(
                            "mgr-backup",
                            "Back Up…",
                            IconName::HardDriveDownload,
                            || crate::backup::Mode::Backup,
                        ))
                        .child(tool(
                            "mgr-restore",
                            "Restore…",
                            IconName::HardDriveUpload,
                            || crate::backup::Mode::Restore,
                        )),
                )
            })
            .into_any_element()
    }

    /// Left rail entry: icon · name · count; groups rename inline and have a
    /// context menu (rename / delete / new connection).
    fn folder_item(
        &self,
        pick: FolderPick,
        icon: IconName,
        label: String,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A search looks through every folder (`pick_matches`), so the rail
        // shows "All Connections" as the active scope while it's on.
        let searching = !self.conn_search.read(cx).value().trim().is_empty();
        let t = cx.theme();
        let (muted, fg, accent) = (t.muted_foreground, t.foreground, t.accent);
        let sel_bg = crate::theme::selection(t);
        let active = if searching {
            pick == FolderPick::All
        } else {
            self.conn_pick == pick
        };
        let group = match &pick {
            FolderPick::Group(g) => Some(g.clone()),
            _ => None,
        };
        let editing = group.as_ref().and_then(|g| {
            self.group_renaming
                .as_ref()
                .filter(|(n, _, _)| n == g)
                .map(|(_, input, _)| input.clone())
        });
        let id = SharedString::from(format!("folder-{label}-{}", group.is_some()));
        let body: AnyElement = match editing {
            Some(input) => div()
                .flex_1()
                .child(crate::ui::rename_input(&input))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zrem(13.))
                .font_family(crate::settings::ui_font())
                .text_color(fg)
                .child(label)
                .into_any_element(),
        };
        let click_pick = pick.clone();
        let row = div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_2()
            .rounded(crate::theme::RADIUS_SM)
            .when(active, |this| this.bg(sel_bg))
            .when(!active, |this| {
                this.hover(|this| this.bg(muted.opacity(0.08)))
            })
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .text_color(if active { accent } else { fg }),
            )
            .child(body)
            .child(
                div()
                    .flex_none()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.conn_pick = click_pick.clone();
                cx.notify();
            }));
        let Some(g) = group else {
            return row.into_any_element();
        };
        row.context_menu(move |menu, _, _| {
            let (r, d) = (g.clone(), g.clone());
            menu.item(
                PopupMenuItem::new("New Connection…").on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(NewConnection), cx);
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Rename Group").on_click(move |_, window, cx| {
                    let view = cx.global::<ThumbiHandle>().0.clone();
                    view.update(cx, |this, cx| {
                        this.start_group_rename(r.clone(), window, cx)
                    });
                }),
            )
            .item(crate::theme::danger_item(
                "Delete Group",
                move |_, _, cx| {
                    let view = cx.global::<ThumbiHandle>().0.clone();
                    view.update(cx, |this, cx| this.delete_group(d.clone(), cx));
                },
            ))
        })
        .into_any_element()
    }

    /// Saved connections as a sheet over the app (⌘⇧O), command-palette
    /// palette style: title bar with "+ New", full-width search, folders on
    /// the left, the picked folder's connections on the right.
    pub(super) fn render_conn_manager(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (border, muted) = (t.border, t.muted_foreground);
        let tint = self.tint();
        let q = self.conn_search.read(cx).value().trim().to_lowercase();

        let actions = div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                Button::new("conn-new-group")
                    .toolbar_icon(IconName::FolderPlus)
                    .label("New Group")
                    .on_click(cx.listener(|this, _, window, cx| this.new_group(window, cx))),
            )
            .child(
                Button::new("conn-new")
                    .primary()
                    .toolbar_icon(IconName::Plus)
                    .label("New Connection")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(NewConnection), cx);
                    }),
            )
            .child(crate::ui::close_button("conn-close").on_click(cx.listener(
                |this, _, _, cx| {
                    this.conn_manager = false;
                    cx.notify();
                },
            )));
        let header = crate::ui::sheet_header(
            crate::ui::icon_tile(IconName::Database, None, cx),
            "Connections",
            {
                let (n, g) = (self.form.saved.len(), self.folders().len());
                let mut text = match n {
                    0 => "Nothing saved yet".to_string(),
                    1 => "1 saved connection".to_string(),
                    n => format!("{n} saved connections"),
                };
                if g > 0 {
                    text.push_str(&format!(" · {g} group{}", if g == 1 { "" } else { "s" }));
                }
                text
            },
            tint,
            cx,
        )
        .child(actions);
        let search = div()
            .flex_none()
            .px_4()
            .py(px(8.))
            .border_b_1()
            .border_color(border)
            .child(crate::ui::search_input(&self.conn_search, cx));

        // ---- left: folders ----
        let saved = &self.form.saved;
        let count = |f: &dyn Fn(&SavedConnection) -> bool| saved.iter().filter(|c| f(c)).count();
        let mut rail = div()
            .w(px(220.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .border_r_1()
            .border_color(border)
            .child(self.folder_item(
                FolderPick::All,
                IconName::Layers,
                "All Connections".into(),
                saved.len(),
                cx,
            ));
        for kind in Kind::ALL {
            let n = count(&|c| Kind::of(c.engine) == kind);
            // Databases always show: Backup and Restore live there.
            if n > 0 || kind == Kind::Databases {
                rail = rail.child(self.folder_item(
                    FolderPick::Kind(kind),
                    kind.icon(),
                    kind.label().into(),
                    n,
                    cx,
                ));
            }
        }
        let folders = self.folders();
        if !folders.is_empty() {
            rail = rail.child(crate::ui::caption("Groups", cx).px_2().mt_2());
        }
        for folder in folders {
            let n = count(&|c| c.folder.as_deref() == Some(folder.as_str()));
            rail = rail.child(self.folder_item(
                FolderPick::Group(folder.clone()),
                IconName::Folder,
                folder,
                n,
                cx,
            ));
        }
        let loose = count(&|c| c.folder.is_none());
        if loose > 0 && loose < saved.len() {
            rail = rail.child(div().h(px(6.))).child(self.folder_item(
                FolderPick::Ungrouped,
                IconName::Inbox,
                "No Group".into(),
                loose,
                cx,
            ));
        }

        // ---- right: connections ----
        let rows: Vec<usize> = (0..saved.len())
            .filter(|&i| self.pick_matches(i, &q))
            .collect();
        // Under a heading per kind: databases, servers, clusters, storage.
        let picked_kind = match &self.conn_pick {
            FolderPick::Kind(kind) if q.is_empty() => Some(*kind),
            _ => None,
        };
        let mut sections = div().flex().flex_col().pb(px(14.));
        let mut any = false;
        for kind in Kind::ALL {
            let members: Vec<usize> = rows
                .iter()
                .copied()
                .filter(|&ix| Kind::of(saved[ix].engine) == kind)
                .collect();
            if members.is_empty() && picked_kind != Some(kind) {
                continue;
            }
            let empty = members.is_empty();
            sections = sections.child(
                super::workspaces_view::section_card(cx)
                    .mx_0()
                    .mt(px(8.))
                    .child(self.kind_heading(kind, members.len(), cx))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px(px(16.))
                                .py(px(14.))
                                .text_size(zrem(13.))
                                .font_family(crate::settings::ui_font())
                                .text_color(muted)
                                .child(match kind {
                                    Kind::Databases => {
                                        "No databases saved yet. “New Connection” adds one."
                                    }
                                    _ => "None saved yet.",
                                }),
                        )
                    })
                    .children(
                        members
                            .into_iter()
                            .map(|ix| self.recent_row("mgr-conn", None, ix, false, cx)),
                    ),
            );
            any = true;
        }
        let list: AnyElement = if any {
            sections.into_any_element()
        } else {
            let (title, hint) = if !q.is_empty() {
                (
                    "No connection matches",
                    "Try another name, host or database.",
                )
            } else if saved.is_empty() {
                (
                    "No connections yet",
                    "A connection is how the app reaches a database or server. Add your first one.",
                )
            } else {
                (
                    "Nothing in this group",
                    "Right-click a connection to move it here.",
                )
            };
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().flex_none().child(crate::theme::empty_hero(
                    IconName::Database,
                    title,
                    hint,
                    cx,
                )))
                .when(q.is_empty(), |d| {
                    d.child(
                        // (The header's New Connection is the main one.)
                        Button::new("conn-new-empty")
                            .toolbar_icon(IconName::Plus)
                            .label("New Connection")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewConnection), cx);
                            }),
                    )
                })
                .into_any_element()
        };
        let body = div().flex().flex_1().min_h_0().child(rail).child(
            div()
                .id("conn-manager-scroll")
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .child(list),
        );
        let footer = crate::ui::footer(
            "Click a connection to connect · its ⋯ button edits, moves or deletes it",
            cx,
        )
        .child(
            div()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(crate::kbd::rich_colored("[esc] closes", muted)),
        );

        crate::ui::sheet_backdrop(cx)
            .id("conn-manager")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.conn_manager = false;
                    cx.notify();
                }),
            )
            .child(
                crate::ui::sheet_card(cx)
                    .id("conn-manager-card")
                    .w_full()
                    .max_w(px(760.))
                    .h_full()
                    .max_h(px(560.))
                    // Clicks inside the card don't close it.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(search)
                    .child(body)
                    .child(footer),
            )
            .sheet_in("conn-manager-in")
            .into_any_element()
    }
}

/// Which folder the connection manager shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FolderPick {
    #[default]
    All,
    Ungrouped,
    Group(String),
    /// Every connection of one kind, whatever its group.
    Kind(Kind),
}

/// What a saved connection connects to; the manager lists them by this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Databases,
    Servers,
    Clusters,
    Storage,
}

impl Kind {
    pub const ALL: [Kind; 4] = [
        Kind::Databases,
        Kind::Servers,
        Kind::Clusters,
        Kind::Storage,
    ];

    pub fn of(engine: crate::engine::Engine) -> Kind {
        match engine {
            crate::engine::Engine::Ssh => Kind::Servers,
            crate::engine::Engine::Kube => Kind::Clusters,
            crate::engine::Engine::S3 => Kind::Storage,
            _ => Kind::Databases,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Databases => "Databases",
            Kind::Servers => "Servers",
            Kind::Clusters => "Clusters",
            Kind::Storage => "Storage",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Kind::Databases => IconName::Database,
            Kind::Servers => IconName::SquareTerminal,
            Kind::Clusters => IconName::Server,
            Kind::Storage => IconName::HardDrive,
        }
    }
}
