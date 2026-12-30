//! Asking before work is thrown away (child module of `app`): quitting,
//! switching database, discarding changes. One rule for all of them — say
//! what would be lost, and let Esc keep it.

use super::*;

impl ThumbiApp {
    /// A query tab whose text exists nowhere else: never saved to a file, or
    /// changed since its file was read or written.
    pub(super) fn query_unsaved(&self, ix: usize, cx: &App) -> bool {
        match self.tabs.get(ix) {
            Some(WorkspaceTab::Sql(t)) if t.view_draft.is_none() => {
                let text = t.editor.read(cx).text().to_string();
                match &t.file {
                    None => !text.trim().is_empty(),
                    Some(_) => t.saved_text.as_deref() != Some(text.as_str()),
                }
            }
            _ => false,
        }
    }

    /// A query tab opened from (or saved to) a file, changed since. Closing
    /// a tab asks only about these: a scratch query closes without a word.
    pub(super) fn file_unsaved(&self, ix: usize, cx: &App) -> bool {
        matches!(self.tabs.get(ix), Some(WorkspaceTab::Sql(t)) if t.file.is_some())
            && self.query_unsaved(ix, cx)
    }

    /// What a tab is called in a question about it.
    pub(super) fn tab_name(&self, ix: usize) -> String {
        match self.tabs.get(ix) {
            Some(WorkspaceTab::Sql(t)) => t.title.clone(),
            Some(WorkspaceTab::Grid(g)) => g.table.name.clone(),
            Some(WorkspaceTab::Erd(e)) => e.title(),
            None => String::new(),
        }
    }

    /// Database menu / ⌘K: switching closes every tab, so ask first when
    /// that would throw work away.
    pub fn switch_database_guarded(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_conn
            .as_ref()
            .is_none_or(|(c, _)| c.database == name)
        {
            return;
        }
        let Some(lost) = self.lost_work(cx) else {
            self.switch_database(name, window, cx);
            return;
        };
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            &format!("Switch to “{name}”?"),
            Some(&format!("{lost} will be discarded.")),
            "Switch",
            cx,
        );
        cx.spawn_in(window, async move |weak, cx| {
            if !answer.await {
                return;
            }
            let _ = weak.update_main(cx, |this: &mut ThumbiApp, window, cx| {
                this.switch_database(name, window, cx);
            });
        })
        .detach();
    }

    /// ⇧⌘⌫: discarding can't be taken back, so it says how much goes.
    pub(super) fn discard_changes_guarded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(summary) = self.pending_summary(cx) else {
            self.toast_info("No changes to discard");
            cx.notify();
            return;
        };
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            "Discard changes?",
            Some(&format!(
                "{summary} will be discarded. This can’t be undone."
            )),
            "Discard",
            cx,
        );
        cx.spawn_in(window, async move |weak, cx| {
            if !answer.await {
                return;
            }
            let _ = weak.update_main(cx, |this: &mut ThumbiApp, window, cx| {
                this.discard_changes(window, cx);
            });
        })
        .detach();
    }
}

impl ThumbiApp {
    /// ⌘.: stop waiting for the active tab's query, and ask the server to
    /// cancel the statement where the engine can.
    pub(super) fn stop_query(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active_tab else { return };
        let Some(WorkspaceTab::Sql(tab)) = self.tabs.get_mut(ix) else {
            return;
        };
        if !tab.running {
            return;
        }
        let waited = tab
            .run_started
            .take()
            .map_or_else(Default::default, |t| t.elapsed());
        let secs = waited.as_secs();
        tab.run = None;
        tab.running = false;
        tab.output = crate::sql::QueryOutput {
            message: Some(format!("Stopped after {secs} s")),
            ms: waited.as_millis(),
            ..crate::sql::QueryOutput::empty()
        };
        let sql = tab.last_sql.clone().unwrap_or_default();
        cx.notify();
        let Some(pool) = self.pool.clone() else {
            return;
        };
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let cancelled = db::cancel_statements(&pool, &sql).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                match cancelled {
                    Ok(n) if n > 0 => this.toast_info("Query stopped"),
                    _ => this
                        .toast_info("Stopped waiting — the server may still finish the statement"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// ⌘Q: quit, asking in the main window first when unsaved changes or
/// queries would go with it.
pub fn quit_guarded(cx: &mut App) {
    leave_guarded(cx, "Quit Thumbi?", "Quit", |cx| cx.quit());
}

/// Restart to Update: install the downloaded update and relaunch, asking
/// first the same way.
pub fn restart_to_update_guarded(cx: &mut App) {
    // A system package (Linux) is updated by its package manager: show where
    // the new version is, nothing closes.
    if crate::updater::manual(cx) {
        if let Some(version) = crate::updater::ready(cx) {
            cx.open_url(&crate::whats_new::release_notes_url(&version));
        }
        return;
    }
    leave_guarded(
        cx,
        "Restart to Update?",
        "Restart",
        crate::updater::restart_to_update,
    );
}

/// Run `then`, which ends this run of the app, once the user agrees to lose
/// any unsaved changes, queries or a running uninstall, in whichever window
/// (asked in one that has some).
fn leave_guarded(cx: &mut App, title: &'static str, button: &'static str, then: fn(&mut App)) {
    // Deferred: the action arrives while a window is being updated, when
    // neither it nor its app can be reached from here.
    cx.defer(move |cx| {
        let mains = windows::mains(cx);
        let several = mains.len() > 1;
        let mut lost = Vec::new();
        let mut ask_in = Vec::new();
        for (window, entity) in &mains {
            let app = entity.read(cx);
            let work = app.lost_work(cx).map(|l| format!("{l} will be discarded."));
            // (Its terminal goes with the app, halfway through.)
            let cut = app
                .uninstalling()
                .then(|| "The uninstall that is running will be stopped.".to_string());
            let profile = (app.profile_unsaved(cx))
                .then(|| "What you changed on the profile's page will be discarded.".to_string());
            let forms = windows::losses(entity.entity_id(), cx);
            let here: Vec<String> = (work.into_iter().chain(profile))
                .chain(forms)
                .chain(cut)
                .collect();
            if here.is_empty() {
                continue;
            }
            ask_in.push(*window);
            lost.push(match several {
                true => format!("{}: {}", app.window_label(), here.join(" ")),
                false => here.join(" "),
            });
        }
        if lost.is_empty() {
            then(cx);
            return;
        }
        let lost = lost.join("\n");
        for window in ask_in {
            let asked = window.update(cx, |_, window, cx| {
                window.activate_window();
                let answer = crate::dialog_keys::confirm(
                    window,
                    PromptLevel::Warning,
                    title,
                    Some(&lost),
                    button,
                    cx,
                );
                cx.spawn(async move |cx| {
                    if answer.await {
                        cx.update(then);
                    }
                })
                .detach();
            });
            if asked.is_ok() {
                return;
            }
        }
        // (Nobody could be asked: the work stays, and so does the app.)
    });
}
