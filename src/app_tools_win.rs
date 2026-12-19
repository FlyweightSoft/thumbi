//! What the app does for the windows beside the main one (child module of
//! `app`; the windows themselves are [`crate::tool_window`]).

use super::*;
use crate::tool_window::{self, ToolKind};

impl ThumbiApp {
    /// A window opened: make what it keeps. `window` is the new one, which
    /// its text boxes belong to.
    pub(crate) fn tool_opened(
        &mut self,
        kind: ToolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ToolKind::Connections => self.connections_opened(window, cx),
            ToolKind::Services => self.services_opened(cx),
            ToolKind::Installed => self.installed_opened(window, cx),
        }
    }

    pub(crate) fn tool_closed(&mut self, kind: ToolKind, cx: &mut Context<Self>) {
        match kind {
            ToolKind::Connections => self.connections_closed(cx),
            ToolKind::Services => self.services_closed(cx),
            ToolKind::Installed => self.installed_closed(),
        }
        cx.notify();
    }

    pub(crate) fn render_tool(&mut self, kind: ToolKind, cx: &mut Context<Self>) -> AnyElement {
        match kind {
            ToolKind::Connections => self.render_connections(cx),
            ToolKind::Services => self.render_services(cx),
            ToolKind::Installed => self.render_installed(cx),
        }
    }

    /// The window's search box, while it shows.
    pub(crate) fn tool_search(&self, kind: ToolKind) -> Option<Entity<InputState>> {
        match kind {
            ToolKind::Connections => self.conn_find.as_ref().map(|(input, _)| input.clone()),
            ToolKind::Services => None,
            ToolKind::Installed => self.installed_search(),
        }
    }

    /// Escape: stop renaming, else empty the search.
    pub(crate) fn tool_escape(
        &mut self,
        kind: ToolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = match kind {
            ToolKind::Connections => self.group_renaming.take().is_some(),
            ToolKind::Services => self.stop_port_edit(),
            ToolKind::Installed => false,
        };
        if !editing && let Some(search) = self.tool_search(kind) {
            search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    /// A toast in the window it is about, or the main one when that has
    /// been closed.
    pub(super) fn toast_in(
        &mut self,
        kind: ToolKind,
        ok: bool,
        msg: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        if tool_window::is_open(kind, cx.entity_id(), cx) {
            self.tool_toasts.push((kind, Some(ok), msg.into()));
        } else {
            self.toast(ok, msg);
        }
        cx.notify();
    }

    /// What went wrong with a connection's row. The main window and the
    /// Connections window have the same menus, so both say it.
    pub(super) fn toast_about_connections(&mut self, why: String, cx: &mut Context<Self>) {
        if tool_window::is_open(ToolKind::Connections, cx.entity_id(), cx) {
            self.toast_in(ToolKind::Connections, false, why.clone(), cx);
        }
        self.toast(false, why);
        cx.notify();
    }

    pub(crate) fn take_tool_toasts(&mut self, kind: ToolKind) -> Vec<(Option<bool>, String)> {
        let (mine, rest) = std::mem::take(&mut self.tool_toasts)
            .into_iter()
            .partition(|(k, _, _)| *k == kind);
        self.tool_toasts = rest;
        let mine: Vec<(ToolKind, Option<bool>, String)> = mine;
        mine.into_iter().map(|(_, ok, msg)| (ok, msg)).collect()
    }

    /// The window can't be handed to another app now: it shows work of this
    /// one that is under way.
    pub(crate) fn tool_busy(&self, kind: ToolKind) -> bool {
        match kind {
            ToolKind::Connections => false,
            ToolKind::Services => self.services_busy(),
            ToolKind::Installed => self.uninstalling(),
        }
    }

    /// What this app's window is called where several are open: its
    /// connection or workspace.
    pub(crate) fn window_label(&self) -> String {
        if !self.active_name.is_empty() {
            return self.active_name.clone();
        }
        self.collection
            .clone()
            .unwrap_or_else(|| "Home".to_string())
    }

    /// Open a saved connection, chosen in another window, in this app's main
    /// one: it comes forward, and asks first when unsaved work would go. The
    /// one that is open already is only brought forward.
    pub(super) fn open_in_main(id: String, cx: &mut Context<Self>) {
        tool_window::in_main(cx.entity(), cx, true, move |this, window, cx| {
            if id == this.active_id || this.form.busy {
                return;
            }
            if let Some(ix) = this.form.saved.iter().position(|c| c.id == id) {
                this.open_saved(ix, window, cx);
            }
        });
    }
}
