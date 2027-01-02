//! Which GitHub account the workspace in front uses (child module of
//! `app`): the shared one or its own, chosen from one menu that its board,
//! pull requests and reviews all have. See [`crate::github::account`].

use std::rc::Rc;

use super::*;
use crate::github::Problem;
use crate::github::account::{self, Account};
use crate::github_sign_in::SignInWindow;
use crate::settings::SettingsWindow;
use crate::workspaces::Workspace;

/// "alice (shared)": the account a workspace uses, in a few words.
fn account_name(w: &Workspace) -> String {
    match account::of(w) {
        Ok(account) if w.github.account.is_some() => account.login,
        Ok(account) => format!("{} (shared)", account.login),
        Err(Problem::Unchosen) => "choose an account".into(),
        Err(_) => "not signed in".into(),
    }
}

/// Sign in an account for this workspace alone.
fn sign_in_for(app: WeakEntity<ThumbiApp>, id: String, name: &str, cx: &mut App) {
    let done = move |account: Account, cx: &mut App| {
        let _ = app.update(cx, |this, cx| this.set_account(&id, Some(account.id), cx));
    };
    SignInWindow::open(
        format!("Only for {name}. Other workspaces keep the account they use.").into(),
        false,
        Rc::new(done),
        cx,
    );
}

impl ThumbiApp {
    /// Have a workspace use this account (by id), or the shared one, from
    /// now on.
    fn use_account(&mut self, workspace: &str, account: Option<String>, cx: &mut Context<Self>) {
        self.set_account(workspace, account, cx);
        self.github_changed(cx);
    }

    /// The same, with nothing read again yet.
    fn set_account(&mut self, workspace: &str, account: Option<String>, cx: &mut Context<Self>) {
        let Some(w) = self.workspaces.iter_mut().find(|w| w.id == workspace) else {
            return;
        };
        w.github = crate::github::Logins {
            account,
            profile: None,
        };
        // (Chosen now: what a profile's `gh` was no longer counts.)
        if let Some(board) = &mut w.board {
            board.profile = String::new();
        }
        let earlier = self.collection_notice.take();
        self.persist_workspaces(cx);
        if let Some(notice) = std::mem::replace(&mut self.collection_notice, earlier) {
            self.toast(false, notice);
        }
    }

    /// Another account reads GitHub now, or one was signed out: nothing
    /// that an earlier one saw stays on the screen.
    pub(super) fn github_changed(&mut self, cx: &mut Context<Self>) {
        self.pull_counts.clear();
        self.open_branches.clear();
        self.card_repos.clear();
        self.review_anew(cx);
        self.board_anew(cx);
        self.pulls_anew(cx);
        cx.notify();
    }

    /// The menu that says which account a workspace uses, and changes it.
    pub(super) fn account_button(
        &self,
        id: &'static str,
        w: &Workspace,
        cx: &mut Context<Self>,
    ) -> Button {
        let (app, w) = (cx.weak_entity(), w.clone());
        Button::new(id)
            .toolbar()
            .outline()
            .label(format!("GitHub: {}", account_name(&w)))
            .tooltip("The GitHub account this workspace uses")
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let own = w.github.account.clone();
                let usable = account::of(&w).is_ok();
                let shared = account::shared();
                let (to, of) = (app.clone(), w.id.clone());
                let signed_in = shared.is_some();
                menu = menu.label("All workspaces").item(
                    PopupMenuItem::new(match &shared {
                        Some(a) => format!("Shared Account: {}", a.login),
                        None => "Sign In the Shared Account…".to_string(),
                    })
                    .checked(own.is_none() && usable)
                    .on_click(move |_, _, cx| match signed_in {
                        true => {
                            let _ = to.update(cx, |this, cx| this.use_account(&of, None, cx));
                        }
                        // (It keeps the one it has until this one is there.)
                        false => {
                            let (to, of) = (to.clone(), of.clone());
                            SignInWindow::open_shared(
                                move |cx| {
                                    let _ =
                                        to.update(cx, |this, cx| this.set_account(&of, None, cx));
                                },
                                cx,
                            )
                        }
                    }),
                );
                menu = menu.separator().label(format!("Only {}", w.name));
                for account in account::all() {
                    let (to, of) = (app.clone(), w.id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(account.login.clone())
                            .checked(own.as_ref() == Some(&account.id))
                            .on_click(move |_, _, cx| {
                                let id = Some(account.id.clone());
                                let _ = to.update(cx, |this, cx| this.use_account(&of, id, cx));
                            }),
                    );
                }
                let (to, of, name) = (app.clone(), w.id.clone(), w.name.clone());
                menu.item(
                    PopupMenuItem::new("Sign In Another Account…")
                        .on_click(move |_, _, cx| sign_in_for(to.clone(), of.clone(), &name, cx)),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Manage Accounts…")
                        .on_click(|_, _, cx| SettingsWindow::open_at("GitHub", cx)),
                )
            })
    }

    /// The button that puts a sign-in right: the same account's again, or
    /// the one that is missing.
    pub(super) fn sign_in_button(
        &self,
        id: &'static str,
        w: &Workspace,
        problem: &Problem,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        if !problem.fixable() || *problem == Problem::Unchosen {
            return None;
        }
        let own = w.github.account.is_some();
        let (app, of, name) = (cx.weak_entity(), w.id.clone(), w.name.clone());
        Some(
            Button::new(id)
                .small()
                .primary()
                .label(match problem {
                    Problem::SignedOut => "Sign In to GitHub",
                    _ => "Sign In Again",
                })
                .on_click(move |_, _, cx| match own {
                    true => sign_in_for(app.clone(), of.clone(), &name, cx),
                    false => SignInWindow::open_shared(|_| {}, cx),
                }),
        )
    }

    /// What went wrong, in place of what would show, and the ways to put it
    /// right.
    pub(super) fn github_problem(
        &self,
        w: &Workspace,
        problem: &Problem,
        retry: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = cx.theme().muted_foreground;
        let icon = match problem.fixable() {
            true => IconName::User,
            false => IconName::TriangleAlert,
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .px(px(24.))
            .py(px(40.))
            .child(Icon::new(icon).size(px(28.)).text_color(muted))
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child(problem.explain()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(!problem.fixable(), |d| {
                        d.child(
                            Button::new("github-retry")
                                .small()
                                .outline()
                                .label("Try Again")
                                .on_click(cx.listener(move |this, _, _, cx| retry(this, cx))),
                        )
                    })
                    .when(problem.fixable(), |d| {
                        d.child(self.account_button("github-problem-account", w, cx))
                    })
                    .children(self.sign_in_button("github-sign-in", w, problem, cx)),
            )
    }
}
