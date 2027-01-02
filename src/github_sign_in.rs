//! "Sign In to GitHub": a small window with the code to enter on GitHub, or
//! a box for a token made there. The account is kept by
//! [`crate::github::account`]; what it is for, the opener says.

use std::rc::Rc;
use std::time::Instant;

use gpui::*;

use crate::db;
use crate::github::account::{self, Account, Code, Look};
use crate::theme::TextCaption as _;
use crate::ui::button::Button;
use crate::ui::input::{Input, InputEvent, InputState};
use crate::ui::spinner::Spinner;
use crate::ui::theme::ActiveTheme as _;

#[derive(Default)]
struct OpenSignIn(Option<AnyWindowHandle>);
impl Global for OpenSignIn {}

/// Set whenever an account came, went or became the shared one: the main
/// windows read GitHub again then.
#[derive(Default)]
pub struct AccountsChanged;
impl Global for AccountsChanged {}

pub fn changed(cx: &mut App) {
    cx.set_global(AccountsChanged);
    cx.refresh_windows();
}

/// What is done with the account once it is signed in.
type Done = Rc<dyn Fn(Account, &mut App)>;

enum Step {
    /// A code is asked for.
    Asking,
    /// The code is shown until it is entered on GitHub.
    Shown(Code),
    /// A token is pasted in place of it.
    Pasting,
    /// The token is being looked at and kept.
    Keeping,
    Failed(String),
}

pub struct SignInWindow {
    focus: FocusHandle,
    /// Whose sign-in this is to be, in a sentence.
    purpose: SharedString,
    /// The account is for every workspace without one of its own.
    shared: bool,
    done: Done,
    step: Step,
    token: Entity<InputState>,
    /// Why the token wasn't taken.
    refused: Option<String>,
    copied: bool,
    /// Asking and waiting; ends with the window, or another try.
    work: Option<Task<()>>,
    _sub: Subscription,
}

impl SignInWindow {
    /// Sign in the account of every workspace without one of its own.
    pub fn open_shared(done: impl Fn(&mut App) + 'static, cx: &mut App) {
        Self::open(
            "For every workspace that doesn't have an account of its own.".into(),
            true,
            Rc::new(move |_, cx| done(cx)),
            cx,
        );
    }

    /// Sign in an account. `done` is called with it before anything is read
    /// with it.
    pub fn open(purpose: SharedString, shared: bool, done: Done, cx: &mut App) {
        // (One at a time; an open one may be for another workspace.)
        if let Some(handle) = cx.default_global::<OpenSignIn>().0.take() {
            let _ = cx.update_window(handle, |_, window, _| window.remove_window());
        }
        let bounds = Bounds::centered(None, size(px(440.), px(340.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                is_resizable: false,
                is_minimizable: false,
                focus: !crate::background(),
                kind: crate::theme::secondary_window_kind(),
                ..crate::ui::titlebar::window_options()
            },
            |window, cx| {
                let view = cx.new(|cx| SignInWindow::new(purpose, shared, done, window, cx));
                view.read(cx).focus.clone().focus(window, cx);
                view.update(cx, |this, cx| match account::has_browser_sign_in() {
                    true => this.ask_for_code(window, cx),
                    false => this.paste(window, cx),
                });
                cx.new(|_| crate::ui::frame::Frame::new(view))
            },
        );
        match result {
            Ok(handle) => cx.set_global(OpenSignIn(Some(handle.into()))),
            Err(e) => log::warn!("GitHub sign-in window failed to open: {e}"),
        }
    }

    fn new(
        purpose: SharedString,
        shared: bool,
        done: Done,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("ghp_… or github_pat_…")
        });
        let _sub = cx.subscribe_in(
            &token,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.take_pasted(window, cx),
                InputEvent::Change => {
                    this.refused = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        Self {
            focus: cx.focus_handle(),
            purpose,
            shared,
            done,
            step: Step::Asking,
            token,
            refused: None,
            copied: false,
            work: None,
            _sub,
        }
    }

    fn ask_for_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::Asking;
        self.copied = false;
        cx.notify();
        self.work = Some(cx.spawn_in(window, async move |weak, cx| {
            let token = match db::run_db(account::begin()).await {
                Ok(code) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.step = Step::Shown(code.clone());
                        cx.notify();
                    });
                    wait_for(code, cx).await
                }
                Err(why) => Err(why),
            };
            let _ = weak.update_in(cx, |this, window, cx| match token {
                Ok(token) => this.keep(token, false, window, cx),
                Err(why) => {
                    this.step = Step::Failed(why);
                    cx.notify();
                }
            });
        }));
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (The code, if one was shown, is no longer waited for.)
        self.work = None;
        self.step = Step::Pasting;
        self.token.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn take_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let token = self.token.read(cx).value().trim().to_string();
        if !matches!(self.step, Step::Pasting) {
            return;
        }
        if token.is_empty() {
            self.refused = Some("Paste the token first.".into());
            cx.notify();
            return;
        }
        self.keep(token, true, window, cx);
    }

    /// See whose token it is, keep it, and close.
    fn keep(&mut self, token: String, pasted: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::Keeping;
        self.refused = None;
        cx.notify();
        let (shared, done) = (self.shared, self.done.clone());
        // (Not in `work`: this may be called from there.)
        cx.spawn_in(window, async move |weak, cx| {
            let kept = db::run_db(account::sign_in(token, pasted, shared)).await;
            match kept {
                Ok(account) => {
                    let _ = cx.update(|window, cx| {
                        done(account, cx);
                        changed(cx);
                        window.remove_window();
                    });
                }
                Err(why) => {
                    let _ = weak.update(cx, |this, cx| {
                        match pasted {
                            true => {
                                this.step = Step::Pasting;
                                this.refused = Some(why);
                            }
                            false => this.step = Step::Failed(why),
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.step {
            Step::Shown(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code.shown.clone()));
                cx.open_url(&code.page);
                self.copied = true;
                cx.notify();
            }
            Step::Pasting => self.take_pasted(window, cx),
            Step::Failed(_) => self.ask_for_code(window, cx),
            Step::Asking | Step::Keeping => {}
        }
    }
}

/// Look until the code was entered on GitHub, as often as it allows.
async fn wait_for(code: Code, cx: &mut AsyncWindowContext) -> Result<String, String> {
    let until = Instant::now() + code.lasts;
    let mut every = code.every;
    // (A moment without the network doesn't end it.)
    let mut missed = 0;
    while Instant::now() < until {
        cx.background_executor().timer(every).await;
        let asked = code.clone();
        // What GitHub refuses comes as the inner error.
        let looked = db::run_db(async move { Ok(account::look(&asked).await) }).await?;
        match looked {
            Ok(Look::Token(token)) => return Ok(token),
            Ok(Look::Waiting { slower }) => {
                missed = 0;
                if slower {
                    every += std::time::Duration::from_secs(5);
                }
            }
            Err(why) if why.starts_with("GitHub couldn't be reached") && missed < 5 => missed += 1,
            Err(why) => return Err(why),
        }
    }
    Err("The code ran out before it was entered on GitHub.".into())
}

impl Render for SignInWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, red, border, fg) = (t.muted_foreground, t.red, t.border, t.foreground);
        let words = |text: SharedString| div().text_sm().text_color(muted).child(text);
        let waiting = |text: &'static str| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(Spinner::new().small())
                .child(div().text_sm().text_color(muted).child(text))
        };
        let body = div().flex().flex_col().gap_3();
        let body = match &self.step {
            Step::Asking => body.child(waiting("Asking GitHub for a code…")),
            Step::Keeping => body.child(waiting("Signing in…")),
            Step::Failed(why) => body.child(div().text_sm().text_color(red).child(why.clone())),
            Step::Shown(code) => body
                .child(words(
                    "Enter this code on GitHub. To use another account, switch to it there first."
                        .into(),
                ))
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .py(px(12.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(border)
                        .text_size(px(26.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_family(crate::settings::editor_font())
                        .text_color(fg)
                        .child(code.shown.clone()),
                )
                .child(waiting(match self.copied {
                    true => "The code is copied. Waiting for GitHub…",
                    false => "Waiting for GitHub…",
                })),
            Step::Pasting => body
                .child(words(
                    "Paste a token made on GitHub. It needs the repo, read:org and project scopes."
                        .into(),
                ))
                .child(Input::new(&self.token).mask_toggle())
                .children(
                    (self.refused.as_ref())
                        .map(|why| div().text_sm().text_color(red).child(why.clone())),
                )
                .child(
                    div().flex().child(
                        Button::new("github-new-token")
                            .small()
                            .outline()
                            .label("Make a Token on GitHub")
                            .on_click(|_, _, cx| cx.open_url(account::NEW_TOKEN)),
                    ),
                ),
        };
        let (label, off) = match &self.step {
            Step::Pasting => ("Sign In", false),
            Step::Keeping => ("Sign In", true),
            Step::Failed(_) => ("Try Again", false),
            Step::Shown(_) => ("Copy Code and Open GitHub", false),
            Step::Asking => ("Copy Code and Open GitHub", true),
        };
        // The other way in.
        let other = match &self.step {
            Step::Pasting if account::has_browser_sign_in() => Some("Use the Browser"),
            Step::Pasting | Step::Keeping => None,
            _ => Some("Use a Token"),
        };
        let pasting = matches!(self.step, Step::Pasting);
        div()
            .track_focus(&self.focus)
            .key_context(crate::dialog_keys::CONTEXT)
            .on_action(crate::dialog_keys::close)
            .on_action(
                cx.listener(|this, _: &crate::dialog_keys::DialogConfirm, window, cx| {
                    // (Return in the box is taken there.)
                    if !matches!(this.step, Step::Pasting) {
                        this.confirm(window, cx)
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(t.background)
            .text_color(fg)
            .font_family(crate::settings::ui_font())
            .child(crate::ui::window_title_bar("Sign In to GitHub", cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px(px(20.))
                    .py(px(16.))
                    .child(div().text_sm().child(self.purpose.clone()))
                    .child(body)
                    .child(div().flex_1())
                    .child(div().text_caption().text_color(muted).child(format!(
                        "The sign-in is kept in the {}, and sent only to GitHub.",
                        db::CREDENTIAL_STORE
                    ))),
            )
            .child(
                crate::ui::footer("", cx)
                    .children(other.map(|label| {
                        Button::new("github-other-way")
                            .ghost()
                            .small()
                            .label(label)
                            .on_click(cx.listener(move |this, _, window, cx| match pasting {
                                true => this.ask_for_code(window, cx),
                                false => this.paste(window, cx),
                            }))
                    }))
                    .child(
                        Button::new("github-go")
                            .primary()
                            .small()
                            .label(label)
                            .disabled(off)
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            )
    }
}
