// A GUI app on Windows: no console window behind it (release builds only, so
// `cargo run` still shows logs). `--mcp-bridge` keeps working over its pipes.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use gpui_kit::assets::AllAssets;
use gpui_kit::component::Root;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

mod about;
mod acp;
mod acp_registry;
mod actions;
mod agent;
mod app;
mod audit;
mod backup;
mod cell_edit;
mod combo;
mod complete;
mod compose;
mod conn;
mod conn_kube;
mod conn_mongo;
mod console;
mod copy_as;
mod db;
mod ddl;
mod dialog;
mod dialog_keys;
mod dock;
mod drivers;
mod engine;
mod env;
mod erd;
mod erd_view;
mod export;
mod filter;
mod github;
mod grid;
mod hints;
mod icons;
mod indexes;
mod installed;
mod kbd;
mod kube;
mod local;
mod lsp;
mod mcp_bridge;
mod menus;
mod migrate;
mod mongo_uri;
mod mongo_users;
mod mysql_users;
mod nested;
mod notices;
mod objects;
mod omarchy;
mod palette;
mod s3;
mod server;
mod servers;
mod settings;
mod speech;
mod sql;
mod ssh;
mod structure;
mod term;
mod theme;
mod themes;
mod toast;
mod tool_window;
mod ui;
mod undo;
mod update_feed;
mod updater;
mod whats_new;
mod widths;
mod window_size;
mod windows;
mod workspaces;

/// What a main window starts with.
enum Start {
    /// The app was started: the last connection, when that is wanted.
    Launch,
    Home,
    /// The saved connection of this id.
    Connection(String),
}

fn main() {
    // Started by an AI agent as its MCP server: relay to the running app.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(mcp_bridge::FLAG) {
        if let Some(sock) = args.get(2) {
            mcp_bridge::run(std::path::Path::new(sock));
        }
        return;
    }
    // Several dependencies build rustls with both the ring and aws-lc-rs
    // backends, so rustls cannot pick one on its own and the clients that
    // use the process default (kube, among others) panic on connect. Choose
    // one before anything opens a TLS connection.
    let _ = rustls::crypto::ring::default_provider().install_default();
    #[cfg(target_os = "linux")]
    settings::apply_gpu_preference();
    let app = gpui_kit::application().with_assets(AllAssets);
    // Dock click / relaunch while running: bring the main window back, or
    // reopen it on the welcome screen if it was closed.
    app.on_reopen(show_main_window);
    dock::set_process_name();
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        actions::bind_keys(cx);
        dialog_keys::bind_keys(cx);
        term::bind_keys(cx);
        tool_window::bind_keys(cx);
        ui::bind_keys(cx);
        updater::init(cx);
        // A notification clicked: open what it was about.
        if let Some(mut clicked) = notices::start() {
            cx.spawn(async move |cx: &mut AsyncApp| {
                while let Some(id) = clicked.recv().await {
                    cx.update(|cx| app::open_notice(id, true, cx));
                }
            })
            .detach();
        }
        menus::install(cx);

        if let Err(e) = theme::load_embedded_fonts(cx) {
            eprintln!("font load error: {e:#}");
        }
        theme::apply(cx);
        omarchy::watch(cx);
        themes::watch(cx);
        dock::set_icon();
        // The windows beside a main one show its app: they go with it.
        cx.on_window_closed(|cx, id| windows::closed(id, cx))
            .detach();
        open_main_window(cx, Start::Launch);
        // Automated UI checks run the app without taking focus.
        if !background() {
            cx.activate(true);
        }
    });
}

/// `THUMBI_BACKGROUND=1`: never activate the app or focus new windows.
pub fn background() -> bool {
    crate::env::var_os("BACKGROUND").is_some()
}

/// Bring the main window used last forward, or open one on the home screen
/// if all were closed (Dock click, Window ▸ Thumbi).
pub fn show_main_window(cx: &mut App) {
    if let Some((handle, _)) = windows::front(cx)
        && cx
            .update_window(handle, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    open_main_window(cx, Start::Home);
    cx.activate(true);
}

/// Another main window, on the home screen: a second connection beside the
/// first.
pub(crate) fn new_window(cx: &mut App) {
    // (Opening draws it: not in the middle of another window's work.)
    cx.defer(|cx| open_main_window(cx, Start::Home));
}

/// Another main window, connecting to the saved connection `id`.
pub(crate) fn open_in_new_window(id: String, cx: &mut App) {
    cx.defer(move |cx| open_main_window(cx, Start::Connection(id)));
}

fn open_main_window(cx: &mut App, start: Start) {
    // Small like a launcher on the welcome screen; full size when a
    // connection is about to open.
    let reopening = match start {
        Start::Launch => settings::get().reopen_last && db::last_connection().is_some(),
        Start::Home => false,
        Start::Connection(_) => true,
    };
    let (w, h) = if reopening {
        window_size::WORKSPACE
    } else {
        window_size::WELCOME
    };
    // Beside another one: a little lower, so that both show.
    let beside = windows::front(cx).and_then(|(handle, _)| {
        handle
            .update(cx, |_, window, cx| {
                (window.bounds().origin, window.display(cx).map(|d| d.id()))
            })
            .ok()
    });
    let (display_id, bounds) = match beside {
        Some((at, display)) => {
            let at = at + point(px(32.), px(32.));
            (display, Bounds::new(at, size(px(w), px(h))))
        }
        None => (None, Bounds::centered(None, size(px(w), px(h)), cx)),
    };
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(440.))),
            focus: !crate::background(),
            display_id,
            ..TitleBar::window_options()
        },
        |window, cx| {
            let initial = db::load_connections()
                .into_iter()
                .next()
                .unwrap_or_else(db::dev_default);
            let form = conn::ConnectionForm::new(window, cx, &initial);
            let filter = cx.new(|cx| {
                gpui_kit::component::input::InputState::new(window, cx).placeholder("Filter…")
            });
            let conn_search = cx.new(|cx| {
                gpui_kit::component::input::InputState::new(window, cx).placeholder("Search…")
            });
            let history_search = cx.new(|cx| {
                gpui_kit::component::input::InputState::new(window, cx)
                    .placeholder("Search history…")
            });
            let view =
                cx.new(|cx| app::ThumbiApp::new(form, filter, conn_search, history_search, cx));
            windows::main_opened(window, &view, cx);
            let own = window.window_handle();
            view.update(cx, |app, _| app.own_window = Some(own));
            if reopening {
                view.update(cx, |app, _| app.opened_at_workspace_size());
            }
            view.read(cx).focus_handle().focus(window, cx);
            // Mode "System" (or "Omarchy" without a readable theme):
            // re-theme when the OS switches light / dark.
            window
                .observe_window_appearance(|_, cx| {
                    let mode = settings::get().appearance;
                    if mode == settings::Appearance::System
                        || (mode == settings::Appearance::Omarchy && omarchy::palette().is_none())
                    {
                        theme::apply(cx);
                        cx.refresh_windows();
                    }
                })
                .detach();
            let close_view = view.clone();
            window.on_window_should_close(cx, move |window, cx| {
                close_view.update(cx, |app, cx| app.on_close_request(window, cx))
            });
            match start {
                Start::Launch => {
                    // ⌘Q and relaunch lands straight back in the last
                    // connection.
                    view.update(cx, |app, cx| app.auto_connect(cx));
                    whats_new::announce(window, cx);
                }
                Start::Home => {}
                Start::Connection(id) => view.update(cx, |app, cx| {
                    if let Some(ix) = app.saved_ix(&id) {
                        app.open_saved(ix, window, cx);
                    }
                }),
            }
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    match result {
        // (What shows differently with several windows open.)
        Ok(_) => cx.refresh_windows(),
        Err(e) => eprintln!("failed to open window: {e}"),
    }
}
