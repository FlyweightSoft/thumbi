//! What every main window shows the same of (child module of `app`): saved
//! connections, groups, workspaces, local services and what scripts did.
//! Each app keeps its own copy and writes it whole, so a copy that fell
//! behind would undo what another window saved. Whoever changes a list hands
//! it to the others before anything else can happen: no copy falls behind.

use std::collections::HashMap;

use super::*;
use crate::workspaces::Workspace;

/// The lists as one window has them.
struct Lists {
    saved: Vec<SavedConnection>,
    groups: Vec<String>,
    workspaces: Vec<Workspace>,
    ws_groups: Vec<String>,
    servers: Vec<crate::servers::Server>,
    scripts: HashMap<String, crate::workspaces::scripts::State>,
}

impl ThumbiApp {
    /// Give the other windows these lists, after a change to any of them.
    /// Deferred, as another app may be what is being updated now; that still
    /// runs before the next click or finished task.
    pub(super) fn share_lists(&self, cx: &mut Context<Self>) {
        let me = cx.entity_id();
        let others = windows::others(me, cx);
        if others.is_empty() {
            return;
        }
        // (A "New Workspace" page nothing was put in is this window's own.)
        let draft = self.draft_id();
        let lists = std::rc::Rc::new(Lists {
            saved: self.form.saved.clone(),
            groups: self.groups.clone(),
            workspaces: (self.workspaces.iter())
                .filter(|w| Some(&w.id) != draft.as_ref())
                .cloned()
                .collect(),
            ws_groups: self.ws_groups.clone(),
            servers: self.servers.list().to_vec(),
            scripts: self.scripts.states().clone(),
        });
        for app in others {
            let lists = lists.clone();
            cx.defer(move |cx| app.update(cx, |app, cx| app.take_lists(&lists, cx)));
        }
    }

    fn take_lists(&mut self, lists: &Lists, cx: &mut Context<Self>) {
        self.take_workspaces(lists.workspaces.clone(), cx);
        self.take_saved(lists.saved.clone(), cx);
        self.groups = lists.groups.clone();
        self.ws_groups = lists.ws_groups.clone();
        self.servers.set_list(lists.servers.clone());
        self.scripts.set_states(lists.scripts.clone());
        cx.notify();
    }

    /// Show `saved` from now on. What this window remembers by its place in
    /// the list follows its connection there.
    pub(super) fn take_saved(&mut self, saved: Vec<SavedConnection>, _cx: &mut Context<Self>) {
        let picked = self
            .form
            .selected
            .and_then(|ix| self.form.saved.get(ix))
            .map(|c| c.id.clone());
        self.form.saved = saved;
        self.form.selected = picked.and_then(|id| self.saved_ix(&id));
        // (Renamed, or moved to another workspace.)
        if let Some(conn) = self.form.saved.iter().find(|c| c.id == self.active_id) {
            self.active_name = crate::workspaces::qualified_name(&self.workspaces, conn);
        }
    }

    /// Show `workspaces` from now on. The open one is kept open by its id,
    /// whatever it is called now; its page closes when it is gone.
    pub(super) fn take_workspaces(
        &mut self,
        mut workspaces: Vec<Workspace>,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.draft_id()
            && !workspaces.iter().any(|w| w.id == id)
            && let Some(draft) = self.workspaces.iter().find(|w| w.id == id)
        {
            workspaces.push(draft.clone());
        }
        let open = self
            .collection_ix()
            .and_then(|ix| self.workspaces.get(ix))
            .map(|w| w.id.clone());
        self.workspaces = workspaces;
        let Some(id) = open else { return };
        match self.workspaces.iter().find(|w| w.id == id) {
            Some(w) => self.collection = Some(w.name.clone()),
            None => {
                // (Its name being typed goes with it.)
                self.collection_edit = None;
                self.close_collection(cx);
                self.toast_info("That workspace was deleted in another window");
            }
        }
    }

    pub(crate) fn saved_ix(&self, id: &str) -> Option<usize> {
        self.form.saved.iter().position(|c| c.id == id)
    }

    /// The connection open here is no longer what the next launch reopens;
    /// another window's is, when there is one.
    pub(super) fn forget_last(&self, cx: &mut Context<Self>) {
        let others = windows::others(cx.entity_id(), cx);
        if others.is_empty() {
            // (Closing the one window on the home screen changes nothing.)
            if self.screen != AppScreen::Connection {
                db::forget_last_connection();
            }
            return;
        }
        if db::last_connection().is_some_and(|last| last.id != self.active_id) {
            return;
        }
        let next = others
            .iter()
            .find_map(|app| app.read(cx).active_conn.as_ref().map(|(c, _)| c.clone()));
        match next {
            Some(conn) => db::remember_last_connection(&conn),
            None => db::forget_last_connection(),
        }
    }

    /// What closing this window ends, as a sentence each; None when nothing
    /// would be lost.
    pub(super) fn ends_with_window(&self, cx: &Context<Self>) -> Option<String> {
        let mut ends = Vec::new();
        ends.extend(
            self.lost_work(cx)
                .map(|lost| format!("{lost} will be discarded.")),
        );
        if self.profile_unsaved(cx) {
            ends.push("What you changed on the profile's page will be discarded.".to_string());
        }
        ends.extend(windows::losses(cx.entity_id(), cx));
        let (pods, ports) = (self.cluster.as_ref()).map_or((0, 0), |c| c.read(cx).open_work());
        let server = self.server.as_ref().map(|s| s.read(cx));
        let there = server.map_or(0, |s| s.terminals());
        let tunnels = ports + server.map_or(0, |s| s.tunnels_open(cx));
        let moving = self.storage.as_ref().map_or(0, |s| s.read(cx).moving());
        let mut count = |n: usize, one: &str, what: &str| match n {
            0 => {}
            1 => ends.push(format!("1 {one}")),
            n => ends.push(format!("{n} {what}")),
        };
        count(
            self.local_count(cx) + there + pods,
            "open terminal will be closed.",
            "open terminals will be closed.",
        );
        count(
            tunnels,
            "open tunnel will be closed.",
            "open tunnels will be closed.",
        );
        count(
            moving,
            "transfer goes on, but won't say how it ended.",
            "transfers go on, but won't say how they ended.",
        );
        (!ends.is_empty()).then(|| ends.join(" "))
    }

    /// Open a window beside this one, or bring it forward.
    pub(super) fn open_tool(&mut self, kind: crate::tool_window::ToolKind, cx: &mut Context<Self>) {
        crate::tool_window::open(kind, Some(cx.entity()), cx);
    }
}
