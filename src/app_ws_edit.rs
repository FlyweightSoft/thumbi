//! The popup a workspace is changed in (child module of `app`): its name and
//! group, and the connections it uses. What is changed is saved at once;
//! everything else is on the workspace's own page.

use super::launcher_view::{framed, two_lines};
use super::*;
use crate::ui::checkbox::Checkbox;
use crate::ui::menu::PopupMenu;
use crate::workspaces::Workspace;

/// How many connections are listed before "Show All".
const LISTED: usize = 8;
/// With more connections than this there is a search.
const SEARCHED: usize = 5;

/// What the popup remembers while it is open.
pub(super) struct WsEdit {
    /// The connections the workspace had when the popup was opened. They are
    /// listed first, and none moves when it is ticked.
    first: Vec<String>,
    /// Every connection is listed.
    all: bool,
    search: Entity<InputState>,
    _heard: Subscription,
}

impl WsEdit {
    pub(super) fn of(w: &Workspace, search: Entity<InputState>, heard: Subscription) -> Self {
        Self {
            search,
            _heard: heard,
            first: w.connections.clone(),
            all: false,
        }
    }
}

/// How many of `count` connections are listed: a short list whole, and
/// never fewer than are ticked at the start of it (`first`).
fn listed(count: usize, first: usize, all: bool) -> usize {
    match all || count <= LISTED + 1 {
        true => count,
        false => count.min(LISTED.max(first)),
    }
}

/// Which other workspaces use a connection.
fn elsewhere(here: bool, others: &[&str]) -> Option<String> {
    match (others, here) {
        ([], _) => None,
        ([one], true) => Some(format!("Also in {one}")),
        ([one], false) => Some(format!("In {one}")),
        (many, true) => Some(format!("Also in {} workspaces", many.len())),
        (many, false) => Some(format!("In {} workspaces", many.len())),
    }
}

impl ThumbiApp {
    pub(super) fn render_workspace_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ui::SheetIn as _;
        let wix = self.collection_ix()?;
        let edit = self.ws_edit.as_ref()?;
        let w = &self.workspaces[wix];
        let name = w.name.clone();
        let header = crate::ui::sheet_header(
            Icon::new(IconName::Pencil).size(px(16.)),
            "Edit Workspace",
            "Changes are saved as you make them".to_string(),
            crate::ui::APP_TINT,
            cx,
        )
        .child(
            crate::ui::close_button("ws-edit-close")
                .on_click(cx.listener(|this, _, _, cx| this.leave_collection_edit(cx))),
        );
        let footer = crate::ui::footer(
            div().flex().child(
                Button::new("ws-delete")
                    .ghost()
                    .small()
                    .text_color(crate::theme::on_surface(0xE5484D))
                    .label("Delete Workspace…")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.delete_workspace(name.clone(), window, cx)
                    })),
            ),
            cx,
        )
        .child(
            Button::new("ws-done")
                .primary()
                .label("Done")
                .footer()
                .on_click(cx.listener(|this, _, _, cx| this.finish_collection_edit(cx))),
        );
        let sheet = crate::ui::sheet_backdrop(cx)
            .id("ws-edit-sheet")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.leave_collection_edit(cx)),
            )
            .child(
                crate::ui::sheet_card(cx)
                    .id("ws-edit-card")
                    .w_full()
                    .max_w(px(560.))
                    .font_family(crate::settings::ui_font())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(
                        div()
                            .id("ws-edit-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(18.))
                                    .p(px(16.))
                                    .child(self.edit_name(w, cx))
                                    .child(self.edit_connections(wix, edit, cx)),
                            ),
                    )
                    .child(footer),
            )
            .sheet_in("ws-edit-sheet-in");
        Some(sheet.into_any_element())
    }

    /// The name, and the group when there are any to choose from.
    fn edit_name(&self, w: &Workspace, cx: &mut Context<Self>) -> Div {
        let red = cx.theme().red;
        let input = self.collection_edit.as_ref().map(|(input, _)| input);
        // The badge follows the name as it is typed.
        let typed = input.map(|i| i.read(cx).value().trim().to_string());
        let shown = typed
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| w.name.clone());
        let groups = self.ws_group_names();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(14.))
                    .child(crate::icons::workspace_badge(&shown, 48.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::ui::caption("Name", cx))
                            .children(input.map(Input::new)),
                    )
                    .when(!groups.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .w(px(160.))
                                .child(crate::ui::caption("Group", cx))
                                .child(Self::group_picker(w, groups)),
                        )
                    }),
            )
            .children(self.collection_notice.clone().map(|notice| {
                div()
                    .pl(px(62.))
                    .text_size(zrem(12.))
                    .text_color(red)
                    .child(notice)
            }))
    }

    fn group_picker(w: &Workspace, groups: Vec<String>) -> Button {
        let (workspace, current) = (w.name.clone(), w.group.clone());
        crate::ui::select_button(
            "ws-group-pick",
            current.clone().unwrap_or_else(|| "No Group".to_string()),
        )
        .tooltip("The group this workspace is listed under")
        .dropdown_menu(move |mut menu: PopupMenu, _, _| {
            // (New groups are made on the home page, where their name can
            // be typed.)
            for group in groups.iter().cloned().map(Some).chain([None]) {
                let name = workspace.clone();
                let label = group.clone().unwrap_or_else(|| "No Group".to_string());
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(current == group)
                        .on_click(move |_, window, cx| {
                            let to = group.clone();
                            with_app(app_of(window, cx), cx, |this, cx| {
                                this.move_ws_to_group(&name, to, cx)
                            });
                        }),
                );
            }
            menu
        })
    }

    fn edit_connections(&self, wix: usize, edit: &WsEdit, cx: &mut Context<Self>) -> Div {
        let w = &self.workspaces[wix];
        let muted = cx.theme().muted_foreground;
        let count = self.form.saved.len();
        let about = match (count, w.connections.len()) {
            (0, _) => "Connections".to_string(),
            (_, n) => format!("Connections · {n} of {count} chosen"),
        };
        let query = edit.search.read(cx).value().trim().to_lowercase();
        let first = |ix: &usize| edit.first.contains(&self.form.saved[*ix].id);
        let mut found: Vec<usize> = (0..count)
            .filter(|&ix| self.matches_search(ix, &query))
            .collect();
        found.sort_by_key(|ix| !first(ix));
        let chosen = found.iter().filter(|ix| first(ix)).count();
        let shown = listed(found.len(), chosen, edit.all || !query.is_empty());
        let more = found.len() - shown;

        let say = |text: &'static str| {
            div()
                .p(px(16.))
                .text_size(zrem(13.))
                .text_color(muted)
                .child(text)
        };
        let mut list = framed(cx);
        if count == 0 {
            list = list.child(say(
                "No connections saved yet. Make one with Add Connection, on the workspace's page.",
            ));
        } else if found.is_empty() {
            list = list.child(say("No connection matches your search."));
        }
        for (n, ix) in found.into_iter().take(shown).enumerate() {
            list = list.child(self.edit_connection_row(wix, ix, n == 0, cx));
        }
        if more > 0 {
            let border = cx.theme().border;
            list = list.child(
                div()
                    .flex()
                    .px(px(8.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(border.opacity(0.6))
                    .child(
                        Button::new("ws-edit-all")
                            .ghost()
                            .small()
                            .label(format!("Show {more} More"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(edit) = this.ws_edit.as_mut() {
                                    edit.all = true;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(crate::ui::caption(about, cx))
            .when(count > SEARCHED || !query.is_empty(), |d| {
                d.child(crate::ui::search_input(&edit.search, cx))
            })
            .child(list)
    }

    /// A saved connection: a click anywhere on it ticks it.
    fn edit_connection_row(
        &self,
        wix: usize,
        ix: usize,
        top: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let conn = &self.form.saved[ix];
        let t = cx.theme();
        let (muted, border, primary) = (t.muted_foreground, t.border, t.primary);
        let w = &self.workspaces[wix];
        let inside = w.connections.contains(&conn.id);
        let others: Vec<&str> = (self.workspaces.iter())
            .filter(|o| o.id != w.id && o.connections.contains(&conn.id))
            .map(|o| o.name.as_str())
            .collect();
        let toggle = {
            let (workspace, connection) = (w.name.clone(), conn.id.clone());
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.toggle_in_workspace(&workspace, &connection, cx);
            }
        };
        let tick = toggle.clone();
        div()
            .id(("ws-pick-row", ix))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(14.))
            .py(px(8.))
            .when(!top, |d| d.border_t_1().border_color(border.opacity(0.6)))
            .when(inside, |d| d.bg(primary.opacity(0.06)))
            .cursor_pointer()
            .hover(move |d| d.bg(muted.opacity(0.1)))
            .child(
                // (Its click is not one on the row as well.)
                div()
                    .id(("ws-pick-box", ix))
                    .flex_none()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        Checkbox::new(("ws-pick", ix))
                            .checked(inside)
                            .on_click(cx.listener(move |this, _: &bool, _, cx| tick(this, cx))),
                    ),
            )
            .child(crate::icons::engine_badge(conn.engine, 28.))
            .child(two_lines(conn.name.clone(), connection_detail(conn), cx))
            .children(elsewhere(inside, &others).map(|text| {
                div()
                    .flex_none()
                    .max_w(px(150.))
                    .truncate()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(text)
            }))
            .children(conn.tag.map(super::home_view::tag_dot))
            .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{elsewhere, listed};

    #[test]
    fn a_long_list_is_cut_but_not_what_is_chosen() {
        assert_eq!(listed(3, 1, false), 3);
        // (Never "Show 1 More": the row itself takes as much room.)
        assert_eq!(listed(9, 0, false), 9);
        assert_eq!(listed(30, 2, false), 8);
        assert_eq!(listed(30, 12, false), 12);
        assert_eq!(listed(30, 2, true), 30);
    }

    #[test]
    fn says_which_other_workspaces_use_a_connection() {
        assert_eq!(elsewhere(true, &[]), None);
        assert_eq!(elsewhere(true, &["Shop"]).unwrap(), "Also in Shop");
        assert_eq!(elsewhere(false, &["Shop"]).unwrap(), "In Shop");
        assert_eq!(elsewhere(false, &["a", "b"]).unwrap(), "In 2 workspaces");
    }
}
