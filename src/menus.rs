//! macOS menu bar. Every item is an action that also has a keybinding
//! (actions.rs), so the menu shows the shortcut next to it.

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::*;

use crate::actions::*;
use crate::tool_window::{self, ToolKind};

/// The project's repository: Help, Report Issue and the release-notes link open it.
pub const REPO: &str = "https://github.com/flyweightsoft/thumbi";

/// Window-menu commands act on the key window (a main or a secondary one).
/// On macOS they go through AppKit's own responder actions, the path the
/// system's View ▸ Enter Full Screen takes: GPUI's minimize / zoom /
/// fullscreen calls were ignored when sent from a menu or shortcut.
#[cfg(target_os = "macos")]
fn window_command(cx: &mut App, selector: &'static str, _fallback: fn(&Window)) {
    cx.defer(move |_| {
        use objc2::runtime::{AnyObject, Sel};
        use objc2::{MainThreadMarker, msg_send};
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        let sel = Sel::register(&std::ffi::CString::new(selector).unwrap());
        let nil: *const AnyObject = std::ptr::null();
        // Target nil: the first responder chain, i.e. the key window.
        let _: bool = unsafe { msg_send![&*app, sendAction: sel, to: nil, from: nil] };
    });
}

#[cfg(not(target_os = "macos"))]
fn window_command(cx: &mut App, _selector: &'static str, f: fn(&Window)) {
    cx.defer(move |cx| {
        if let Some(w) = cx.active_window() {
            let _ = w.update(cx, |_, window, _| f(window));
        }
    });
}

pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| crate::app::quit_guarded(cx));
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &OpenSettings, cx| crate::settings::SettingsWindow::open(cx));
    cx.on_action(|_: &ShowAbout, cx| crate::about::AboutWindow::open(cx));
    cx.on_action(|_: &ShowReleaseNotes, cx| crate::whats_new::open_release_notes(cx));
    cx.on_action(|_: &CheckForUpdates, cx| crate::updater::check_for_updates(cx));
    cx.on_action(|_: &RestartToUpdate, cx| crate::app::restart_to_update_guarded(cx));
    cx.on_action(|_: &MinimizeWindow, cx| {
        window_command(cx, "performMiniaturize:", Window::minimize_window)
    });
    cx.on_action(|_: &ZoomWindow, cx| window_command(cx, "performZoom:", Window::zoom_window));
    cx.on_action(|_: &ToggleFullScreen, cx| {
        window_command(cx, "toggleFullScreen:", Window::toggle_fullscreen)
    });
    cx.on_action(|_: &BringAllToFront, cx| {
        for w in cx.windows() {
            let _ = w.update(cx, |_, window, _| window.activate_window());
        }
        cx.activate(true);
    });
    // AppKit's own commands, sent down the responder chain like the
    // Window-menu ones.
    cx.on_action(|_: &HideOthers, cx| window_command(cx, "hideOtherApplications:", |_| {}));
    cx.on_action(|_: &ShowAllApps, cx| window_command(cx, "unhideAllApplications:", |_| {}));
    cx.on_action(|_: &CloseWindow, cx| window_command(cx, "performClose:", |_| {}));
    // (Later: the window in front, which may be the one, is busy with this.)
    cx.on_action(|_: &ShowMainWindow, cx| cx.defer(crate::show_main_window));
    cx.on_action(|_: &NewWindow, cx| crate::new_window(cx));
    // (Whichever window is in front.)
    cx.on_action(|_: &OpenConnections, cx| tool_window::open(ToolKind::Connections, None, cx));
    cx.on_action(|_: &LocalServices, cx| tool_window::open(ToolKind::Services, None, cx));
    cx.on_action(|_: &InstalledTools, cx| tool_window::open(ToolKind::Installed, None, cx));
    cx.on_action(|_: &OpenHelp, cx| cx.open_url(REPO));
    cx.on_action(|_: &ReportIssue, cx| cx.open_url(&format!("{REPO}/issues/new")));
    // The standard macOS Window-menu shortcuts.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ]);
    refresh(cx);
}

/// (Re)build the menu bar; the app menu's update item follows the updater.
pub fn refresh(cx: &mut App) {
    let update = if let Some(version) = crate::updater::ready(cx) {
        // (A Linux system package: the same command opens the release page.)
        let label = if crate::updater::manual(cx) {
            format!("Download Thumbi {version}…")
        } else {
            "Restart to Update…".to_string()
        };
        Some(MenuItem::action(label, RestartToUpdate))
    } else if crate::updater::enabled(cx) {
        Some(MenuItem::action("Check for Updates…", CheckForUpdates))
    } else {
        None
    };
    // One entry per command, in the places a Mac user looks for them.
    let mut app_menu = vec![
        MenuItem::action("About Thumbi", ShowAbout),
        MenuItem::separator(),
        MenuItem::action("Settings…", OpenSettings),
    ];
    app_menu.extend(update);
    // Help links only once a real repository is set.
    let mut help = vec![MenuItem::action("Release Notes", ShowReleaseNotes)];
    if !REPO.contains("your-org") {
        help.extend([
            MenuItem::separator(),
            MenuItem::action("Thumbi on GitHub", OpenHelp),
            MenuItem::action("Report an Issue…", ReportIssue),
        ]);
    }
    cx.set_menus([
        Menu::new("Thumbi").items(app_menu.into_iter().chain([
            MenuItem::separator(),
            MenuItem::action("Hide Thumbi", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAllApps),
            MenuItem::separator(),
            MenuItem::action("Quit Thumbi", Quit),
        ])),
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("New Connection…", NewConnection),
            MenuItem::action("New Workspace", NewWorkspace),
            MenuItem::action("Connections…", OpenConnections),
            MenuItem::separator(),
            MenuItem::action("New Query", NewSqlTab),
            MenuItem::action("Open Query File…", OpenSqlFile),
            MenuItem::action("Open Table…", QuickOpenTables),
            MenuItem::separator(),
            MenuItem::action("Save Changes", SaveChanges),
            MenuItem::action("Save Query As…", SaveQueryAs),
            MenuItem::action("Preview Changes…", PreviewChanges),
            MenuItem::action("Discard Changes…", DiscardChanges),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new("Import").items([
                MenuItem::action("From CSV…", ImportCsv),
                MenuItem::action("From JSON…", ImportJson),
                MenuItem::action("From SQL Dump…", ImportSqlDump),
                MenuItem::separator(),
                MenuItem::action("Connections from Docker Compose…", ImportDockerCompose),
                MenuItem::action("Servers from ~/.ssh/config", ImportSshConfig),
            ])),
            MenuItem::submenu(Menu::new("Export").items([
                MenuItem::action("Tables…", ExportTables),
                MenuItem::action("This Table, Choosing Columns…", ExportActiveTable),
            ])),
            MenuItem::action("Back Up Database…", BackupDatabase),
            MenuItem::action("Restore Database…", RestoreDatabase),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Close All Tabs", CloseAllTabs),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::action("Paste into Selected Cells", GridPaste),
            MenuItem::action("Delete", DeleteSelection),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Add Row", GridInsertRow),
            MenuItem::action("Duplicate Row", GridDuplicateRow),
            MenuItem::action("Filter Rows…", ToggleFilters),
            MenuItem::separator(),
            MenuItem::action("Toggle Line Comment", ToggleLineComment),
            MenuItem::action("Toggle Block Comment", ToggleBlockComment),
            MenuItem::submenu(Menu::new("Transformations").items([
                MenuItem::action("Make Upper Case", MakeUpperCase),
                MenuItem::action("Make Lower Case", MakeLowerCase),
                MenuItem::action("Capitalize", Capitalize),
            ])),
        ]),
        Menu::new("View").items([
            MenuItem::action("Tables", ShowTablesPanel),
            MenuItem::action("Views", ShowViewsPanel),
            MenuItem::action("Functions", ShowFunctionsPanel),
            MenuItem::separator(),
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Row Detail", ToggleRowDetail),
            MenuItem::action("Toggle Query Results", ToggleResultsPane),
            MenuItem::action("Toggle Console", ToggleConsole),
            MenuItem::action("Toggle Problems", ToggleProblems),
            MenuItem::action("Toggle AI Chat", ToggleAiPanel),
            MenuItem::separator(),
            MenuItem::action("Refresh", ReloadWorkspace),
            MenuItem::action("Refresh Current Tab", RefreshActive),
            MenuItem::separator(),
            MenuItem::action("Increase Text Size", IncreaseFontSize),
            MenuItem::action("Decrease Text Size", DecreaseFontSize),
            MenuItem::separator(),
            MenuItem::action("Command Palette…", TogglePalette),
            MenuItem::action("Show All Tabs", ShowAllTabs),
        ]),
        Menu::new("Query").items([
            MenuItem::action("Run Current Query", RunCurrent),
            MenuItem::action("Run All Queries", RunAll),
            MenuItem::action("Stop Query", StopQuery),
            MenuItem::separator(),
            MenuItem::action("Query History", ShowHistory),
            MenuItem::action("Send to AI Chat", SendToChat),
        ]),
        Menu::new("Connection").items([
            MenuItem::action("Switch Connection…", OpenConnection),
            MenuItem::action("Switch Database…", OpenDatabase),
            MenuItem::separator(),
            MenuItem::action("Reconnect", Reconnect),
            MenuItem::action("Disconnect", Disconnect),
        ]),
        Menu::new("Tools").items([
            MenuItem::action("Local Services", LocalServices),
            MenuItem::action("Installed Tools", InstalledTools),
            MenuItem::separator(),
            MenuItem::action("Process List", ProcessList),
            MenuItem::action("User Management", UserManagement),
            MenuItem::action("Search in Database…", SearchInDatabase),
            MenuItem::action("Database Diagram", ShowDiagram),
            MenuItem::separator(),
            MenuItem::action(
                "Script to Move Audit Columns Last (Every Table)",
                AuditColumnsLastAll,
            ),
            MenuItem::action("Audit Columns for This Database…", AuditColumnsList),
        ]),
        Menu::new("Navigate").items([
            MenuItem::action("Go Back", GoBack),
            MenuItem::action("Go Forward", GoForward),
            MenuItem::action("Select Next Tab", NextTab),
            MenuItem::action("Select Previous Tab", PrevTab),
            MenuItem::separator(),
            MenuItem::action("Show Table Data", ShowData),
            MenuItem::action("Show Table Structure", ShowStructure),
            MenuItem::separator(),
            MenuItem::action("Split Pane Right", SplitPaneRight),
            MenuItem::action("Select Next Pane", NextPane),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", MinimizeWindow),
            MenuItem::action("Zoom", ZoomWindow),
            // "Enter Full Screen" is in View: macOS adds it there itself.
            MenuItem::separator(),
            MenuItem::action("Bring All to Front", BringAllToFront),
            MenuItem::separator(),
            MenuItem::action("Thumbi", ShowMainWindow),
            MenuItem::action("Connections", OpenConnections),
            MenuItem::action("Local Services", LocalServices),
            MenuItem::action("Installed Tools", InstalledTools),
        ]),
        Menu::new("Help").items(help),
    ]);
}
