//! Which window belongs to which [`ThumbiApp`].
//!
//! Every main window has an app of its own: its connection, tabs and unsaved
//! work. The windows opened from it (Connections, a connection's form) belong
//! to that app too. So there is no "the app" to reach from a menu or a
//! dialog: a click asks [`app_of`] the window it happened in, and work that
//! ends later keeps the app it started from. Nothing that touches a
//! connection may fall back to another window's app; [`front`] is only for
//! what any window can do (a toast, coming forward, opening a page).

use std::collections::HashMap;

use gpui_kit::*;

use crate::app::ThumbiApp;

#[derive(Default)]
struct Windows {
    /// The main windows, the one used last first.
    mains: Vec<(AnyWindowHandle, WeakEntity<ThumbiApp>)>,
    /// The windows opened from a main window that go with it.
    with_main: HashMap<WindowId, (AnyWindowHandle, WeakEntity<ThumbiApp>)>,
    /// The windows that do one job for an app (export, backup, import), by
    /// job: each app has at most one of each.
    jobs: HashMap<(&'static str, EntityId), AnyWindowHandle>,
    /// What would be lost with one of those windows, asked when its main
    /// window is closed.
    loses: HashMap<WindowId, Loses>,
    /// Whether one of those windows is in the middle of its job.
    busy: HashMap<WindowId, Busy>,
}

/// A sentence saying what closing a window loses; None when nothing.
type Loses = std::rc::Rc<dyn Fn(&App) -> Option<String>>;
type Busy = std::rc::Rc<dyn Fn(&App) -> bool>;
impl Global for Windows {}

/// A main window opened, showing `app`.
pub fn main_opened(window: &mut Window, app: &Entity<ThumbiApp>, cx: &mut App) {
    let handle = window.window_handle();
    let mains = &mut cx.default_global::<Windows>().mains;
    mains.insert(0, (handle, app.downgrade()));
    app.update(cx, |_, cx| {
        cx.observe_window_activation(window, move |this, window, cx| {
            if window.is_window_active() {
                let mains = &mut cx.default_global::<Windows>().mains;
                if let Some(at) = mains.iter().position(|(h, _)| *h == handle) {
                    mains[..=at].rotate_right(1);
                }
                this.back_in_front(cx);
            }
        })
        .detach();
    });
}

/// `window` belongs to `app` from now on, and closes with its main window.
pub fn attach(handle: AnyWindowHandle, app: &Entity<ThumbiApp>, cx: &mut App) {
    let app = app.downgrade();
    cx.default_global::<Windows>()
        .with_main
        .insert(handle.window_id(), (handle, app));
}

/// Say what closing `window` would lose.
pub fn on_loss(window: &Window, loses: impl Fn(&App) -> Option<String> + 'static, cx: &mut App) {
    cx.default_global::<Windows>()
        .loses
        .insert(window.window_handle().window_id(), std::rc::Rc::new(loses));
}

/// Say whether `window` is in the middle of its job. Its main window, whose
/// connection it uses, stays open until that has ended.
pub fn on_busy(window: &Window, busy: impl Fn(&App) -> bool + 'static, cx: &mut App) {
    cx.default_global::<Windows>()
        .busy
        .insert(window.window_handle().window_id(), std::rc::Rc::new(busy));
}

/// A window of `app` that is in the middle of its job.
pub fn busy(app: EntityId, cx: &App) -> Option<AnyWindowHandle> {
    let all = cx.try_global::<Windows>()?;
    (all.with_main.iter())
        .filter(|(_, (_, owner))| owner.entity_id() == app)
        .find(|(id, _)| all.busy.get(id).is_some_and(|busy| busy(cx)))
        .map(|(_, (handle, _))| *handle)
}

/// What would be lost with the windows that close with `app`'s main one.
pub fn losses(app: EntityId, cx: &App) -> Vec<String> {
    let Some(all) = cx.try_global::<Windows>() else {
        return Vec::new();
    };
    (all.with_main.iter())
        .filter(|(_, (_, owner))| owner.entity_id() == app)
        .filter_map(|(id, _)| all.loses.get(id)?(cx))
        .collect()
}

/// A window has closed: when it was a main one, those that go with it close.
pub fn closed(id: WindowId, cx: &mut App) {
    let all = cx.default_global::<Windows>();
    all.with_main.remove(&id);
    all.loses.remove(&id);
    all.busy.remove(&id);
    all.jobs.retain(|_, handle| handle.window_id() != id);
    let Some(at) = all.mains.iter().position(|(h, _)| h.window_id() == id) else {
        return;
    };
    let (_, app) = all.mains.remove(at);
    let gone: Vec<AnyWindowHandle> = all
        .with_main
        .values()
        .filter(|(_, owner)| *owner == app)
        .map(|(handle, _)| *handle)
        .collect();
    cx.defer(move |cx| {
        for handle in gone {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    });
}

/// The app `window` belongs to: its own when it is a main window, else that
/// of the main window it was opened from. None for a window that belongs to
/// no app, and once that app's main window has closed.
pub fn app_of(window: &Window, cx: &App) -> Option<Entity<ThumbiApp>> {
    owner(window.window_handle().window_id(), cx)
}

/// [`app_of`] by the window's id.
pub fn owner(id: WindowId, cx: &App) -> Option<Entity<ThumbiApp>> {
    let all = cx.try_global::<Windows>()?;
    all.mains
        .iter()
        .find(|(h, _)| h.window_id() == id)
        .map(|(_, app)| app)
        .or_else(|| all.with_main.get(&id).map(|(_, app)| app))?
        .upgrade()
}

/// Run `f` on an app found with [`app_of`]; nothing when there is none.
pub fn with_app(
    app: Option<Entity<ThumbiApp>>,
    cx: &mut App,
    f: impl FnOnce(&mut ThumbiApp, &mut Context<ThumbiApp>),
) {
    if let Some(app) = app {
        app.update(cx, f);
    }
}

/// Every main window and its app, the one used last first.
pub fn mains(cx: &App) -> Vec<(AnyWindowHandle, Entity<ThumbiApp>)> {
    cx.try_global::<Windows>()
        .map(|all| {
            all.mains
                .iter()
                .filter_map(|(handle, app)| Some((*handle, app.upgrade()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The apps of the other main windows.
pub fn others(me: EntityId, cx: &App) -> Vec<Entity<ThumbiApp>> {
    mains(cx)
        .into_iter()
        .map(|(_, app)| app)
        .filter(|app| app.entity_id() != me)
        .collect()
}

/// Whether more than one main window is open.
pub fn several(cx: &App) -> bool {
    cx.try_global::<Windows>()
        .is_some_and(|all| all.mains.len() > 1)
}

/// The app of the window in front, else of the main window used last. For
/// menu commands any window can carry out, never to find a connection.
pub fn front(cx: &App) -> Option<(AnyWindowHandle, Entity<ThumbiApp>)> {
    let mains = mains(cx);
    let active = cx
        .active_window()
        .and_then(|window| owner(window.window_id(), cx));
    if let Some(app) = active
        && let Some(found) = mains.iter().find(|(_, a)| *a == app)
    {
        return Some(found.clone());
    }
    mains.into_iter().next()
}

/// The main window of `app`, while it is open.
pub fn main_of(app: &Entity<ThumbiApp>, cx: &App) -> Option<AnyWindowHandle> {
    mains(cx)
        .into_iter()
        .find(|(_, a)| a == app)
        .map(|(handle, _)| handle)
}

/// Make room for a new window doing `job` for `app`: the one it has closes.
pub fn close_job(job: &'static str, app: EntityId, cx: &mut App) {
    if let Some(handle) = cx.default_global::<Windows>().jobs.remove(&(job, app)) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// The window doing `job` for `app`.
pub fn set_job(job: &'static str, app: EntityId, handle: AnyWindowHandle, cx: &mut App) {
    cx.default_global::<Windows>()
        .jobs
        .insert((job, app), handle);
}

/// [`close_job`]'s window, when it is open.
pub fn job(job: &'static str, app: EntityId, cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<Windows>()?.jobs.get(&(job, app)).copied()
}

/// The saved connections were changed on disk by something that is no app's
/// (a server's page, a form): every window reads them again.
pub fn reload_connections(cx: &mut App) {
    cx.defer(|cx| {
        for (_, app) in mains(cx) {
            app.update(cx, |app, cx| app.read_saved_connections(cx));
        }
    });
}
