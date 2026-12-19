//! The windows kept open beside the main one: Connections, Local Services
//! and Installed Tools. Each is a window of its own, so it can go anywhere,
//! a second screen included, and the main window stays usable.
//!
//! They show and change the same [`ThumbiApp`] the main window does: what
//! changes in one shows in the other. Two rules follow from that:
//!
//! - GPUI's `update_in` and `subscribe_in` run in the window that drew an
//!   entity *last*, which with two windows drawing the app is either. Code
//!   of the app that needs the main window says so ([`InMain`]), and an
//!   event goes to the window its subscriber was made in
//!   ([`SubscribeHere`]).
//! - What ends in the main window (connecting, opening a tab, asking about
//!   unsaved work) goes through [`in_main`].

use std::collections::HashMap;

use gpui_kit::component::input::InputState;
use gpui_kit::component::{ActiveTheme as _, Root, TitleBar};
use gpui_kit::*;

use crate::app::{ThumbiApp, ThumbiHandle};

gpui_kit::actions!(tool_window, [CloseToolWindow, ToolEscape]);

const CONTEXT: &str = "ToolWindow";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-w", CloseToolWindow, Some(CONTEXT)),
        // (Doesn't close it: a window kept open shouldn't go by a stray key.)
        KeyBinding::new("escape", ToolEscape, Some(CONTEXT)),
        KeyBinding::new("secondary-n", crate::actions::NewConnection, Some(CONTEXT)),
        KeyBinding::new(
            "secondary-shift-o",
            crate::actions::OpenConnections,
            Some(CONTEXT),
        ),
    ]);
}

/// Which window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolKind {
    Connections,
    Services,
    Installed,
}

impl ToolKind {
    fn title(self) -> &'static str {
        match self {
            ToolKind::Connections => "Connections",
            ToolKind::Services => "Local Services",
            ToolKind::Installed => "Installed Tools",
        }
    }

    /// The size it opens at, and the least it can be made.
    fn sizes(self) -> (Size<Pixels>, Size<Pixels>) {
        let (open, least) = match self {
            ToolKind::Connections => ((780., 580.), (560., 360.)),
            ToolKind::Services => ((760., 520.), (560., 320.)),
            ToolKind::Installed => ((940., 640.), (760., 400.)),
        };
        (size(px(open.0), px(open.1)), size(px(least.0), px(least.1)))
    }
}

/// The ones that are open.
#[derive(Default)]
struct OpenTools(HashMap<ToolKind, AnyWindowHandle>);
impl Global for OpenTools {}

/// Where each was when it was last seen, to open there again.
#[derive(Default)]
struct Places(HashMap<ToolKind, (Option<DisplayId>, Bounds<Pixels>)>);
impl Global for Places {}

// ---- which window code runs in ----

/// Run code of the app in the main window, from a task.
pub trait InMain {
    fn update_main<R>(
        &self,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut ThumbiApp, &mut Window, &mut Context<ThumbiApp>) -> R,
    ) -> Result<R>;
}

impl InMain for WeakEntity<ThumbiApp> {
    fn update_main<R>(
        &self,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut ThumbiApp, &mut Window, &mut Context<ThumbiApp>) -> R,
    ) -> Result<R> {
        let app = self.clone();
        cx.update(|cx| {
            let main = app.read_with(cx, |app, _| app.own_window)?;
            let main = main.ok_or_else(|| anyhow::anyhow!("the app has no window yet"))?;
            main.update(cx, |_, window, cx| {
                app.update(cx, |app, cx| f(app, window, cx))
            })?
        })
    }
}

/// `subscribe_in`, but for good: the handler runs in `window` whichever
/// window draws the subscriber.
pub trait SubscribeHere<T> {
    fn subscribe_here<E, Ev>(
        &mut self,
        entity: &Entity<E>,
        window: &mut Window,
        f: impl FnMut(&mut T, &Entity<E>, &Ev, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        E: EventEmitter<Ev>,
        Ev: 'static;
}

impl<T: 'static> SubscribeHere<T> for Context<'_, T> {
    fn subscribe_here<E, Ev>(
        &mut self,
        entity: &Entity<E>,
        window: &mut Window,
        mut f: impl FnMut(&mut T, &Entity<E>, &Ev, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        E: EventEmitter<Ev>,
        Ev: 'static,
    {
        let this = self.weak_entity();
        window.subscribe(entity, self, move |from, ev: &Ev, window, cx| {
            let _ = this.update(cx, |this, cx| f(this, &from, ev, window, cx));
        })
    }
}

/// Run `f` on the app in the main window, brought forward when it is where
/// the user looks next. Deferred: the caller is usually inside an update of
/// the app, which can't be entered twice.
pub fn in_main(
    cx: &mut App,
    forward: bool,
    f: impl FnOnce(&mut ThumbiApp, &mut Window, &mut Context<ThumbiApp>) + 'static,
) {
    cx.defer(move |cx| {
        let Some((app, main)) = main_window(cx) else {
            return;
        };
        let _ = main.update(cx, |_, window, cx| {
            if forward && !crate::background() {
                window.activate_window();
            }
            app.update(cx, |app, cx| f(app, window, cx));
        });
    });
}

/// The app and its window, while that is open.
fn main_window(cx: &mut App) -> Option<(Entity<ThumbiApp>, AnyWindowHandle)> {
    let app = cx.try_global::<ThumbiHandle>()?.0.clone();
    let main = app.read(cx).own_window?;
    main.update(cx, |_, _, _| ()).ok()?;
    Some((app, main))
}

// ---- opening and closing ----

/// Open a window, or bring it forward.
pub fn open(kind: ToolKind, cx: &mut App) {
    open_with(kind, cx, |_, _, _| {});
}

/// [`open`], then run `f` on the app in that window.
pub fn open_with(
    kind: ToolKind,
    cx: &mut App,
    f: impl FnOnce(&mut ThumbiApp, &mut Window, &mut Context<ThumbiApp>) + 'static,
) {
    // (Opening draws the window, and that the app, which is being updated
    // when one of its buttons asked for this.)
    cx.defer(move |cx| {
        // With the main window closed there is no app to show: open it too.
        if main_window(cx).is_none() {
            crate::show_main_window(cx);
        }
        let Some((app, _)) = main_window(cx) else {
            return;
        };
        let there = cx.default_global::<OpenTools>().0.get(&kind).copied();
        let forward = there.filter(|handle| {
            let raised = handle.update(cx, |_, window, _| {
                if !crate::background() {
                    window.activate_window();
                }
            });
            raised.is_ok()
        });
        let Some(handle) = forward.or_else(|| open_new(kind, app.clone(), cx)) else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            app.update(cx, |app, cx| f(app, window, cx))
        });
    });
}

pub fn is_open(kind: ToolKind, cx: &App) -> bool {
    cx.try_global::<OpenTools>()
        .is_some_and(|open| open.0.contains_key(&kind))
}

/// Close them all: the main window has closed, and its app with it.
pub fn close_all(cx: &mut App) {
    cx.defer(|cx| {
        let open = std::mem::take(&mut cx.default_global::<OpenTools>().0);
        for handle in open.into_values() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    });
}

/// Where a window opens: where it was, else over the main window, each a
/// little lower than the last so none hides another.
fn place(kind: ToolKind, cx: &mut App) -> (Option<DisplayId>, Bounds<Pixels>) {
    let last = cx.default_global::<Places>().0.get(&kind).copied();
    if let Some((display, bounds)) = last
        && display.is_none_or(|id| cx.find_display(id).is_some())
    {
        return (display, bounds);
    }
    let (size, _) = kind.sizes();
    let step = px(28.) * cx.default_global::<OpenTools>().0.len() as f32;
    let main = main_window(cx).and_then(|(_, main)| {
        main.update(cx, |_, window, cx| {
            (window.bounds(), window.display(cx).map(|d| d.id()))
        })
        .ok()
    });
    match main {
        Some((main, display)) => {
            let mut bounds = Bounds::centered_at(main.center(), size);
            bounds.origin.x += step;
            bounds.origin.y = bounds.origin.y.max(main.origin.y) + step;
            (display, bounds)
        }
        None => (None, Bounds::centered(None, size, cx)),
    }
}

fn open_new(kind: ToolKind, app: Entity<ThumbiApp>, cx: &mut App) -> Option<AnyWindowHandle> {
    let (display_id, bounds) = place(kind, cx);
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(kind.sizes().1),
            display_id,
            focus: !crate::background(),
            kind: crate::theme::secondary_window_kind(),
            ..TitleBar::window_options()
        },
        |window, cx| {
            window.set_window_title(kind.title());
            app.update(cx, |app, cx| app.tool_opened(kind, window, cx));
            let view = cx.new(|cx| ToolWindow::new(kind, app, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    match result {
        Ok(handle) => Some(handle.into()),
        Err(e) => {
            log::warn!("{} window failed to open: {e}", kind.title());
            None
        }
    }
}

// ---- the window ----

struct ToolWindow {
    kind: ToolKind,
    app: Entity<ThumbiApp>,
    focus: FocusHandle,
}

impl ToolWindow {
    fn new(
        kind: ToolKind,
        app: Entity<ThumbiApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let handle = window.window_handle();
        cx.default_global::<OpenTools>().0.insert(kind, handle);
        cx.observe_window_bounds(window, move |_, window, cx| {
            if !window.is_fullscreen() && !window.is_maximized() {
                let at = (window.display(cx).map(|d| d.id()), window.bounds());
                cx.default_global::<Places>().0.insert(kind, at);
            }
        })
        .detach();
        // However it was closed. (Not when it has been opened anew since.)
        cx.on_release(move |this, cx| {
            let open = &mut cx.default_global::<OpenTools>().0;
            if open.get(&kind).is_none_or(|h| *h == handle) {
                open.remove(&kind);
                this.app.update(cx, |app, cx| app.tool_closed(kind, cx));
            }
        })
        .detach();
        Self {
            kind,
            app,
            focus: cx.focus_handle(),
        }
    }

    /// The search when it shows, else the window itself.
    fn take_focus(&self, window: &mut Window, cx: &mut App) {
        let search: Option<Entity<InputState>> = self.app.read(cx).tool_search(self.kind);
        let focus = match search {
            Some(search) => search.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        };
        focus.focus(window, cx);
    }
}

impl Render for ToolWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.kind;
        // Nothing focused: ⌘W and typing in the search would do nothing.
        if window.focused(cx).is_none() {
            self.take_focus(window, cx);
        }
        let (toasts, body) = self.app.update(cx, |app, cx| {
            (app.take_tool_toasts(kind), app.render_tool(kind, cx))
        });
        for (ok, msg) in toasts {
            crate::toast::push(window, cx, ok, msg);
        }
        let app = self.app.clone();
        let t = cx.theme();
        div()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(|_: &CloseToolWindow, window, _| window.remove_window())
            .on_action(move |_: &ToolEscape, window, cx| {
                app.update(cx, |app, cx| app.tool_escape(kind, window, cx));
            })
            .on_action(|_: &crate::actions::NewConnection, _, cx| {
                crate::dialog::ConnDialog::open(cx)
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(t.background)
            .text_color(t.foreground)
            .font_family(crate::settings::ui_font())
            .child(crate::ui::window_title_bar(kind.title(), cx))
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .children(Root::render_notification_layer(window, cx))
    }
}
