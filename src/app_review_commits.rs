//! Reading a pull request's changes commit by commit (child module of the
//! review page): all of them, one commit's, or those since the login's
//! last review. Comments go on all of them only: a commit's lines aren't
//! the pull request's.

use super::*;
use crate::github::pull::Commit;

/// Which of the changes are shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Scope {
    #[default]
    All,
    /// One commit's, by its id.
    Commit(String),
    /// From the commit last reviewed to the newest.
    Since(String),
}

impl Scope {
    /// What the menu says it is.
    fn label(&self, pull: &Pull) -> String {
        match self {
            Scope::All => "All Changes".to_string(),
            Scope::Since(_) => "Since Your Review".to_string(),
            Scope::Commit(oid) => match pull.history.iter().find(|c| c.oid == *oid) {
                Some(c) => format!("{} {}", c.short, c.title),
                None => "A Commit".to_string(),
            },
        }
    }
}

/// The commits after the one last reviewed; `None` when that isn't one of
/// them (pushed over since).
pub(super) fn new_since(pull: &Pull, reviewed: &str) -> Option<usize> {
    let at = pull.history.iter().position(|c| c.oid == reviewed)?;
    Some(pull.history.len() - at - 1)
}

/// The discussions fit the lines shown: those of the newest version.
pub(super) fn threads_fit(scope: &Scope, pull: &Pull) -> bool {
    match scope {
        Scope::All | Scope::Since(_) => true,
        Scope::Commit(oid) => *oid == pull.head,
    }
}

impl ThumbiApp {
    pub(super) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut() else {
            return;
        };
        let (Some(pull), Some(profile)) = (page.pull.clone(), page.profile.clone()) else {
            return;
        };
        if page.scope == scope && !page.scope_loading {
            return;
        }
        page.scope = scope.clone();
        let (from, to) = match &scope {
            Scope::All => {
                page.scope_loading = false;
                if let Some(files) = page.pr_files.clone() {
                    page.put_files(files, cx);
                }
                cx.notify();
                return;
            }
            Scope::Commit(oid) => (None, oid.clone()),
            Scope::Since(oid) => (Some(oid.clone()), pull.head.clone()),
        };
        page.scope_loading = true;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        let place = pull.place.clone();
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let found = cx
                .background_executor()
                .spawn(async move { pull::files_between(&source, &place, from.as_deref(), &to) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                // (Another was picked since.)
                if page.scope != scope {
                    return;
                }
                page.scope_loading = false;
                match found {
                    Ok(files) => page.put_files(Arc::new(files), cx),
                    Err(problem) => {
                        page.scope = Scope::All;
                        if let Some(files) = page.pr_files.clone() {
                            page.put_files(files, cx);
                        }
                        this.toast(
                            false,
                            format!("Its changes couldn't be read. {}", problem.explain()),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The commit after the one shown (or before it); from all of them,
    /// the first (or the last).
    pub(super) fn step_commit(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(page) = &self.review else {
            return;
        };
        let Some(pull) = &page.pull else {
            return;
        };
        let n = pull.history.len();
        if n == 0 {
            return;
        }
        let at = match &page.scope {
            Scope::Commit(oid) => pull.history.iter().position(|c| c.oid == *oid),
            _ => None,
        };
        let next = match (at, forward) {
            (None, true) => Some(0),
            (None, false) => Some(n - 1),
            (Some(i), true) => (i + 1 < n).then_some(i + 1),
            (Some(i), false) => i.checked_sub(1),
        };
        let scope = match next {
            Some(i) => Scope::Commit(pull.history[i].oid.clone()),
            // (Past either end: all of them again.)
            None => Scope::All,
        };
        self.set_scope(scope, cx);
    }

    /// The menu of what is shown, with steps from commit to commit.
    pub(super) fn scope_menu(&self, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Div {
        let label = page.scope.label(pull);
        let scope = page.scope.clone();
        let history: Vec<Commit> = pull.history.iter().rev().cloned().collect();
        let total = pull.history.len();
        let since = pull
            .reviewed_at
            .clone()
            .map(|oid| (new_since(pull, &oid), oid))
            .filter(|_| pull.reviewed_at.as_deref() != Some(pull.head.as_str()));
        let reviewed_head = pull.reviewed_at.as_deref() == Some(pull.head.as_str());
        let now = chrono::Utc::now();
        let menu = Button::new("review-scope")
            .toolbar()
            .icon(Icon::new(IconName::GitCommitHorizontal).size(px(13.)))
            .label(label)
            .tooltip("All the changes, one commit's, or those since your last review")
            .loading(page.scope_loading)
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.max_h(px(420.)).scrollable(true).min_w(px(320.));
                let pick = |scope: Scope| {
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let scope = scope.clone();
                        with_app(app_of(window, cx), cx, move |this, cx| {
                            this.set_scope(scope, cx)
                        });
                    }
                };
                menu = menu.item(
                    PopupMenuItem::new(format!("All Changes · {}", count(total, "commit")))
                        .checked(scope == Scope::All)
                        .on_click(pick(Scope::All)),
                );
                match &since {
                    Some((Some(n), oid)) => {
                        menu = menu.item(
                            PopupMenuItem::new(format!(
                                "Since Your Review · {}",
                                count(*n, "new commit")
                            ))
                            .checked(matches!(scope, Scope::Since(_)))
                            .on_click(pick(Scope::Since(oid.clone()))),
                        );
                    }
                    // (Its commits were pushed over: compared all the same.)
                    Some((None, oid)) => {
                        menu = menu.item(
                            PopupMenuItem::new("Since Your Review · pushed over since")
                                .checked(matches!(scope, Scope::Since(_)))
                                .on_click(pick(Scope::Since(oid.clone()))),
                        );
                    }
                    None if reviewed_head => {
                        menu = menu.item(
                            PopupMenuItem::new("Nothing new since your review").disabled(true),
                        );
                    }
                    None => {}
                }
                if !history.is_empty() {
                    menu = menu.separator().label("Commits, the newest first");
                }
                for c in &history {
                    let when = github::ago(&c.when, now);
                    menu = menu.item(
                        PopupMenuItem::new(format!(
                            "{}  {} · {}, {when}",
                            c.short, c.title, c.author
                        ))
                        .checked(scope == Scope::Commit(c.oid.clone()))
                        .on_click(pick(Scope::Commit(c.oid.clone()))),
                    );
                }
                menu
            });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .child(menu)
            .when(total > 1, |d| {
                d.child(
                    crate::ui::icon_button(
                        "review-commit-prev",
                        IconName::ChevronLeft,
                        "Previous Commit ([)",
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.step_commit(false, cx))),
                )
                .child(
                    crate::ui::icon_button(
                        "review-commit-next",
                        IconName::ChevronRight,
                        "Next Commit (])",
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.step_commit(true, cx))),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Scope, new_since};

    #[test]
    fn counts_the_commits_since_a_review() {
        let pull = crate::github::pull::tests::sample_with_commits(&["a1", "b2", "c3"]);
        assert_eq!(new_since(&pull, "a1"), Some(2));
        assert_eq!(new_since(&pull, "c3"), Some(0));
        assert_eq!(new_since(&pull, "zz"), None);
        assert_eq!(Scope::Commit("b2".into()).label(&pull), "b2 Commit b2");
        assert_eq!(Scope::All.label(&pull), "All Changes");
    }
}
