//! Command palette (cmd+shift+p) + table quick-open (cmd+p).
//!
//! Both are a [`CommandList`]: it tells which row was picked, and that is
//! mapped back to a `RunFn` on the app of the window it is in.

use crate::ui::SheetIn as _;
use crate::ui::command::{CommandItem, CommandList};
use crate::ui::icon::IconName;
use crate::ui::theme::ActiveTheme as _;
use gpui::*;

use crate::actions::*;
use crate::app::{TableRef, ThumbiApp};
use crate::windows::{app_of, with_app};

#[derive(Clone, Copy, PartialEq)]
pub enum PaletteMode {
    Commands,
    Tables,
    /// ⌘K: open another database of the connection.
    Databases,
    /// ⇧⌘K: open another saved connection.
    Connections,
    /// ⇧⌘\: jump to an open tab.
    Tabs,
}

/// What a confirmed palette row runs.
pub type RunFn = std::rc::Rc<dyn Fn(&mut ThumbiApp, &mut Window, &mut Context<ThumbiApp>)>;

/// Snapshot of app state the palette needs to build dynamic rows.
/// A palette row's action before it is shared (see [`RunFn`]).
type BoxedRun = Box<dyn Fn(&mut ThumbiApp, &mut Window, &mut Context<ThumbiApp>)>;

pub struct PaletteContext {
    pub connected: bool,
    /// Every saved connection: its id and label (two can share a label).
    pub saved: Vec<(String, String)>,
    /// The id of the open one.
    pub active_connection: String,
    pub databases: Vec<String>,
    pub current_database: String,
    pub schemas: Vec<String>,
    pub current_schema: String,
    /// The table / view the object actions apply to: the active tab's, else
    /// the sidebar selection.
    pub focus_object: Option<(crate::app::TableKind, String)>,
    pub sql_tab_active: bool,
}

pub struct PaletteOverlay {
    pub mode: PaletteMode,
    pub list: Entity<CommandList>,
    pub table_rows: Vec<TableRef>,
    /// Databases mode: the names listed, in order.
    pub names: Vec<String>,
    /// Connections mode: their ids.
    pub ids: Vec<String>,
}

/// Command-palette rows. Static commands
/// carry their `Action`, whose live keybinding shows next to
/// them; dynamic rows (switch database / schema / connection) run closures.
/// Returns (items, runs) in the same order.
pub fn command_rows(app: &ThumbiApp) -> (Vec<CommandItem>, Vec<RunFn>) {
    let ctx = app.palette_context();
    let mut items = Vec::new();
    let mut runs: Vec<RunFn> = Vec::new();
    let mut action = |label: &str, icon: IconName, action: Box<dyn Action>, keywords: &[&str]| {
        items.push(
            CommandItem::new(label.to_string(), icon)
                .keywords(keywords.iter().copied())
                .action(action.boxed_clone()),
        );
        runs.push(dispatch(action));
    };

    // ---- connection ----
    action(
        "connection: new…",
        IconName::Plus,
        Box::new(NewConnection),
        &["add", "create"],
    );
    action(
        "connection: connections…",
        IconName::FolderOpen,
        Box::new(OpenConnections),
        &["manager", "groups", "saved"],
    );
    action(
        "window: new window",
        IconName::AppWindow,
        Box::new(NewWindow),
        &["open", "second", "side by side"],
    );
    action(
        "connection: import from Docker Compose…",
        IconName::ArrowDownToLine,
        Box::new(ImportDockerCompose),
        &["docker", "compose", "yaml", "container"],
    );
    action(
        "workspace: new workspace",
        IconName::Layers,
        Box::new(NewWorkspace),
        &["workspace", "group", "code", "vscode", "vscodium", "folder"],
    );
    action(
        "connection: import servers from ~/.ssh/config",
        IconName::ArrowDownToLine,
        Box::new(ImportSshConfig),
        &["ssh", "sftp", "hosts", "server"],
    );
    action(
        "tools: local services…",
        IconName::Server,
        Box::new(LocalServices),
        &[
            "server", "database", "postgres", "mysql", "redis", "mongodb", "mailpit", "start",
            "stop",
        ],
    );
    action(
        "tools: installed tools…",
        IconName::Wrench,
        Box::new(InstalledTools),
        &[
            "cli", "path", "terminal", "commands", "homebrew", "npm", "config", "which",
        ],
    );
    if ctx.connected {
        action(
            "connection: disconnect",
            IconName::LogOut,
            Box::new(Disconnect),
            &["close"],
        );
    } else {
        action(
            "connection: quick connect",
            IconName::Zap,
            Box::new(QuickConnect),
            &["docker"],
        );
    }
    // Backup / Restore work from anywhere (the window picks the database).
    action(
        "database: back up…",
        IconName::HardDriveDownload,
        Box::new(BackupDatabase),
        &["dump", "pg_dump", "export"],
    );
    action(
        "database: restore…",
        IconName::HardDriveUpload,
        Box::new(RestoreDatabase),
        &["pg_restore", "import", "load"],
    );
    let mut dynamic: Vec<(String, IconName, RunFn)> = Vec::new();
    if crate::migrate::available() {
        dynamic.push((
            "connection: migrate from TablePlus…".into(),
            IconName::ArrowDownToLine,
            std::rc::Rc::new(
                |this: &mut ThumbiApp, w: &mut Window, cx: &mut Context<ThumbiApp>| {
                    this.migrate_from_tableplus(w, cx)
                },
            ),
        ));
    }
    for (id, name) in &ctx.saved {
        let target = id.clone();
        dynamic.push((
            format!("window: open {name} in new window"),
            IconName::AppWindow,
            std::rc::Rc::new(
                move |_: &mut ThumbiApp, _: &mut Window, cx: &mut Context<ThumbiApp>| {
                    crate::open_in_new_window(target.clone(), cx)
                },
            ),
        ));
        if ctx.connected && *id == ctx.active_connection {
            continue;
        }
        let target = id.clone();
        dynamic.push((
            format!("connection: connect to {name}"),
            IconName::Plug,
            std::rc::Rc::new(
                move |this: &mut ThumbiApp, w: &mut Window, cx: &mut Context<ThumbiApp>| {
                    this.palette_switch_connection(&target, w, cx)
                },
            ),
        ));
    }

    if ctx.connected {
        // ---- query / tabs ----
        action(
            "query: new query",
            IconName::SquareTerminal,
            Box::new(NewSqlTab),
            &["editor", "sql"],
        );
        action(
            "query: run current",
            IconName::Play,
            Box::new(RunCurrent),
            &["execute", "statement"],
        );
        action(
            "query: run all",
            IconName::ListVideo,
            Box::new(RunAll),
            &["execute", "script"],
        );
        action(
            "query: stop",
            IconName::X,
            Box::new(StopQuery),
            &["cancel", "kill", "abort"],
        );
        action(
            "table: open…",
            IconName::Table,
            Box::new(QuickOpenTables),
            &["quick", "find", "go"],
        );
        action("tab: close", IconName::X, Box::new(CloseTab), &[]);
        action(
            "tab: refresh",
            IconName::RefreshCw,
            Box::new(RefreshActive),
            &["reload"],
        );
        // ---- edits ----
        action(
            "changes: save changes",
            IconName::Save,
            Box::new(SaveChanges),
            &["commit", "write"],
        );
        action(
            "changes: delete selection",
            IconName::Delete,
            Box::new(DeleteSelection),
            &["remove", "drop"],
        );
        action(
            "editor: toggle line comment",
            IconName::Hash,
            Box::new(ToggleLineComment),
            &["comment"],
        );
        action(
            "editor: toggle block comment",
            IconName::Hash,
            Box::new(ToggleBlockComment),
            &["comment"],
        );
        action(
            "editor: make upper case",
            IconName::CaseUpper,
            Box::new(MakeUpperCase),
            &["transform"],
        );
        action(
            "editor: make lower case",
            IconName::CaseLower,
            Box::new(MakeLowerCase),
            &["transform"],
        );
        action(
            "editor: capitalize",
            IconName::CaseSensitive,
            Box::new(Capitalize),
            &["transform"],
        );
        action(
            "view: increase text size",
            IconName::ZoomIn,
            Box::new(IncreaseFontSize),
            &["font", "bigger"],
        );
        action(
            "view: decrease text size",
            IconName::ZoomOut,
            Box::new(DecreaseFontSize),
            &["font", "smaller"],
        );
        action(
            "view: reset text size",
            IconName::RotateCcw,
            Box::new(ResetFontSize),
            &["font"],
        );
        action(
            "grid: copy selected cells",
            IconName::Copy,
            Box::new(GridCopyCells),
            &["clipboard"],
        );
        action(
            "grid: paste to selected cells",
            IconName::ClipboardPaste,
            Box::new(GridPaste),
            &["clipboard"],
        );
        action(
            "file: open .sql file…",
            IconName::FolderOpen,
            Box::new(OpenSqlFile),
            &["load"],
        );
        action(
            "file: save query as…",
            IconName::Save,
            Box::new(SaveQueryAs),
            &["export", "sql"],
        );
        action(
            "export: tables…",
            IconName::Download,
            Box::new(ExportTables),
            &["csv", "json", "sql"],
        );
        action(
            "export: this table (column selection)…",
            IconName::Download,
            Box::new(ExportActiveTable),
            &["csv", "json", "sql", "columns"],
        );
        action(
            "import: from CSV…",
            IconName::FileSpreadsheet,
            Box::new(ImportCsv),
            &["load"],
        );
        action(
            "import: from JSON…",
            IconName::Braces,
            Box::new(ImportJson),
            &["load"],
        );
        action(
            "import: from SQL dump…",
            IconName::FileCode,
            Box::new(ImportSqlDump),
            &["load", "restore", "psql"],
        );
        action(
            "tools: user management",
            IconName::Users,
            Box::new(UserManagement),
            &["roles", "grant", "password"],
        );
        action(
            "view: toggle query results pane",
            IconName::PanelBottom,
            Box::new(ToggleResultsPane),
            &["result", "editor", "full"],
        );
        action(
            "view: split pane right",
            IconName::Columns2,
            Box::new(SplitPaneRight),
            &["side by side", "pane"],
        );
        action(
            "view: select next pane",
            IconName::ArrowRightLeft,
            Box::new(NextPane),
            &["pane"],
        );
        action(
            "view: show all tabs",
            IconName::PanelTop,
            Box::new(ShowAllTabs),
            &["tabs", "switch"],
        );
        action(
            "database: script to move audit columns last",
            IconName::Columns3,
            Box::new(AuditColumnsLastAll),
            &["created_at", "updated_at", "reorder", "order", "script"],
        );
        action(
            "database: audit columns for this database…",
            IconName::Columns3,
            Box::new(AuditColumnsList),
            &["created_at", "updated_at", "order", "list"],
        );
        action(
            "tools: search in database…",
            IconName::Search,
            Box::new(SearchInDatabase),
            &["find", "grep", "text"],
        );
        action(
            "database: diagram",
            IconName::Workflow,
            Box::new(ShowDiagram),
            &[
                "erd",
                "er",
                "entity",
                "relationship",
                "relations",
                "schema",
                "foreign keys",
            ],
        );
        action(
            "tools: process list",
            IconName::Activity,
            Box::new(ProcessList),
            &["sessions", "kill", "pg_stat_activity"],
        );
        action(
            "changes: preview changes…",
            IconName::Eye,
            Box::new(PreviewChanges),
            &["review", "sql"],
        );
        action(
            "changes: discard changes…",
            IconName::Undo2,
            Box::new(DiscardChanges),
            &["revert", "cancel"],
        );
        action(
            "connection: switch database…",
            IconName::Database,
            Box::new(OpenDatabase),
            &["switch"],
        );
        action(
            "connection: switch connection…",
            IconName::Server,
            Box::new(OpenConnection),
            &["switch"],
        );
        action(
            "view: refresh",
            IconName::RefreshCw,
            Box::new(ReloadWorkspace),
            &["refresh"],
        );
        action(
            "connection: reconnect",
            IconName::RefreshCw,
            Box::new(Reconnect),
            &[],
        );
        action("tab: next", IconName::ChevronRight, Box::new(NextTab), &[]);
        action(
            "tab: previous",
            IconName::ChevronLeft,
            Box::new(PrevTab),
            &[],
        );
        action("tab: close all", IconName::X, Box::new(CloseAllTabs), &[]);
        action(
            "view: toggle ai chat",
            IconName::Sparkles,
            Box::new(ToggleAiPanel),
            &[
                "ai",
                "agent",
                "assistant",
                "claude",
                "codex",
                "gemini",
                "acp",
                "chat",
            ],
        );
        action(
            "ai: send to chat",
            IconName::Sparkles,
            Box::new(SendToChat),
            &["context", "attach", "selection", "query", "row", "agent"],
        );
        action(
            "view: toggle row detail",
            IconName::PanelRight,
            Box::new(ToggleRowDetail),
            &["row", "record", "json", "form", "right sidebar"],
        );
        action(
            "view: toggle console",
            IconName::SquareTerminal,
            Box::new(ToggleConsole),
            &["log", "debug", "queries"],
        );
        action(
            "view: toggle problems",
            IconName::TriangleAlert,
            Box::new(ToggleProblems),
            &["lint", "errors", "warnings", "diagnostics"],
        );
        action(
            "view: query history",
            IconName::Clock,
            Box::new(ShowHistory),
            &["recent", "queries", "log"],
        );
        action(
            "grid: toggle filters",
            IconName::ListFilter,
            Box::new(ToggleFilters),
            &["where", "search"],
        );
        action(
            "grid: show data",
            IconName::Table,
            Box::new(ShowData),
            &["rows"],
        );
        action(
            "grid: show structure",
            IconName::Columns3,
            Box::new(ShowStructure),
            &["columns", "schema", "ddl"],
        );
        // ---- view ----
        action(
            "view: toggle sidebar",
            IconName::PanelLeft,
            Box::new(ToggleSidebar),
            &["hide", "show"],
        );
        action(
            "view: tables",
            IconName::Table,
            Box::new(ShowTablesPanel),
            &["panel"],
        );
        action(
            "view: views",
            IconName::Eye,
            Box::new(ShowViewsPanel),
            &["panel"],
        );
        action(
            "view: functions",
            IconName::Code,
            Box::new(ShowFunctionsPanel),
            &["panel"],
        );
        // ---- database / schema switching ----
        for db in &ctx.databases {
            if *db == ctx.current_database {
                continue;
            }
            let go = db.clone();
            dynamic.push((
                format!("database: switch to {db}"),
                IconName::Database,
                std::rc::Rc::new(
                    move |this: &mut ThumbiApp, w: &mut Window, cx: &mut Context<ThumbiApp>| {
                        this.switch_database_guarded(go.clone(), w, cx)
                    },
                ),
            ));
        }
        for schema in &ctx.schemas {
            if *schema == ctx.current_schema {
                continue;
            }
            let go = schema.clone();
            dynamic.push((
                format!("schema: switch to {schema}"),
                IconName::Layers,
                std::rc::Rc::new(
                    move |this: &mut ThumbiApp, _w: &mut Window, cx: &mut Context<ThumbiApp>| {
                        this.switch_schema(go.clone(), cx)
                    },
                ),
            ));
        }
    }
    // ---- the focused table / view (active tab or sidebar selection) ----
    if ctx.connected {
        type Run = RunFn;
        let rc = |f: BoxedRun| -> Run { std::rc::Rc::from(f) };
        if let Some((kind, name)) = ctx.focus_object.clone() {
            use crate::app::TableKind;
            use crate::objects::Script;
            let is_table = kind == TableKind::Table;
            let noun = if is_table { "table" } else { "view" };
            let mut add = |label: String, icon: IconName, f: BoxedRun| {
                dynamic.push((label, icon, rc(f)));
            };
            let (k, n) = (kind.clone(), name.clone());
            add(
                format!("{noun}: open structure of {name}"),
                IconName::Columns3,
                Box::new(move |a, w, cx| a.open_structure(k.clone(), n.clone(), w, cx)),
            );
            let (k, n) = (kind.clone(), name.clone());
            add(
                format!("{noun}: export {name}…"),
                IconName::Download,
                Box::new(move |a, w, cx| a.export_object(k.clone(), n.clone(), w, cx)),
            );
            let (k, n) = (kind.clone(), name.clone());
            add(
                format!("{noun}: copy CREATE script of {name}"),
                IconName::Copy,
                Box::new(move |a, _, cx| a.copy_script(k.clone(), n.clone(), Script::Create, cx)),
            );
            let (k, n) = (kind.clone(), name.clone());
            add(
                format!("{noun}: open SELECT script of {name}"),
                IconName::SquareTerminal,
                Box::new(move |a, w, cx| {
                    a.script_to_editor(k.clone(), n.clone(), Script::Select, w, cx)
                }),
            );
            let (k, n) = (kind.clone(), name.clone());
            add(
                format!("{noun}: rename {name}…"),
                IconName::Pencil,
                Box::new(move |a, w, cx| a.start_rename(k.clone(), n.clone(), w, cx)),
            );
            let (k, n) = (kind.clone(), name.clone());
            add(
                format!("{noun}: delete {name}"),
                IconName::Trash,
                Box::new(move |a, _, cx| a.toggle_drop(k.clone(), n.clone(), cx)),
            );
            if is_table {
                let n = name.clone();
                add(
                    format!("table: import CSV into {name}…"),
                    IconName::Upload,
                    Box::new(move |a, w, cx| a.import_csv_into(n.clone(), w, cx)),
                );
                let n = name.clone();
                add(
                    format!("table: duplicate {name} (structure)"),
                    IconName::CopyPlus,
                    Box::new(move |a, _, cx| a.duplicate_object(n.clone(), false, cx)),
                );
                let n = name.clone();
                add(
                    format!("table: duplicate {name} (structure + data)"),
                    IconName::CopyPlus,
                    Box::new(move |a, _, cx| a.duplicate_object(n.clone(), true, cx)),
                );
                let n = name.clone();
                add(
                    format!("table: truncate {name}…"),
                    IconName::Eraser,
                    Box::new(move |a, w, cx| a.truncate_object(n.clone(), false, w, cx)),
                );
                if app.truncates_cascade() {
                    let n = name.clone();
                    add(
                        format!("table: truncate {name} cascade…"),
                        IconName::Eraser,
                        Box::new(move |a, w, cx| a.truncate_object(n.clone(), true, w, cx)),
                    );
                }
            }
        }
        dynamic.push((
            "table: new table…".into(),
            IconName::Plus,
            rc(Box::new(|a, w, cx| a.new_table_editor(w, cx))),
        ));
        dynamic.push((
            "view: new view…".into(),
            IconName::Plus,
            rc(Box::new(|a, w, cx| a.new_view_editor(w, cx))),
        ));
        dynamic.push((
            "sidebar: new group…".into(),
            IconName::FolderPlus,
            rc(Box::new(|a, w, cx| a.new_obj_group(None, w, cx))),
        ));
        dynamic.push((
            "sidebar: refresh".into(),
            IconName::RefreshCw,
            rc(Box::new(|a, _, cx| {
                let schema = a.palette_context().current_schema;
                a.fetch_objects_for(&schema, cx);
            })),
        ));
        if ctx.sql_tab_active {
            dynamic.push((
                "query: export result…".into(),
                IconName::Download,
                rc(Box::new(|a, _, cx| a.export_result(cx))),
            ));
        }
    }
    // ---- theme ----
    let current_theme = crate::settings::get();
    for light in [false, true] {
        for name in crate::themes::names(light) {
            let current = if light {
                &current_theme.light_theme
            } else {
                &current_theme.dark_theme
            };
            if name == current {
                continue;
            }
            let mode = if light { "light" } else { "dark" };
            dynamic.push((
                format!("theme: {name} ({mode})"),
                IconName::Palette,
                std::rc::Rc::new(
                    move |_: &mut ThumbiApp, _: &mut Window, cx: &mut Context<ThumbiApp>| {
                        crate::settings::choose_theme(cx, name)
                    },
                ),
            ));
        }
    }
    for mode in crate::settings::Appearance::available() {
        if mode == current_theme.appearance {
            continue;
        }
        dynamic.push((
            format!("theme: appearance {}", mode.label().to_lowercase()),
            match mode {
                crate::settings::Appearance::Light => IconName::Sun,
                crate::settings::Appearance::Omarchy => IconName::Palette,
                _ => IconName::Moon,
            },
            std::rc::Rc::new(
                move |_: &mut ThumbiApp, _: &mut Window, cx: &mut Context<ThumbiApp>| {
                    crate::settings::update(cx, |p| p.appearance = mode)
                },
            ),
        ));
    }
    for (label, icon, run) in dynamic {
        items.push(CommandItem::new(label, icon));
        runs.push(run);
    }
    // ---- app ----
    let mut action = |label: &str, icon: IconName, action: Box<dyn Action>| {
        items.push(CommandItem::new(label.to_string(), icon).action(action.boxed_clone()));
        runs.push(dispatch(action));
    };
    action("app: settings", IconName::Settings, Box::new(OpenSettings));
    action(
        "app: check for updates…",
        IconName::ArrowDownToLine,
        Box::new(CheckForUpdates),
    );
    action("app: about thumbi", IconName::Info, Box::new(ShowAbout));
    action(
        "app: release notes",
        IconName::ExternalLink,
        Box::new(ShowReleaseNotes),
    );
    action("app: hide", IconName::EyeOff, Box::new(HideApp));
    action("app: quit", IconName::Power, Box::new(Quit));
    (items, runs)
}

fn dispatch(action: Box<dyn Action>) -> RunFn {
    std::rc::Rc::new(
        move |_: &mut ThumbiApp, window: &mut Window, cx: &mut Context<ThumbiApp>| {
            window.dispatch_action(action.boxed_clone(), cx)
        },
    )
}

/// Table rows for quick-open. Order matches `table_rows` stored on the overlay.
pub fn table_items(tables: &[TableRef]) -> Vec<CommandItem> {
    tables
        .iter()
        .map(|t| {
            let icon = match t.kind {
                crate::app::TableKind::Table => IconName::Table,
                crate::app::TableKind::View => IconName::Eye,
                crate::app::TableKind::MaterializedView => IconName::Eye,
                crate::app::TableKind::Function => IconName::Code,
            };
            CommandItem::new(format!("{}.{}", t.schema, t.name), icon).keywords([t.kind.label()])
        })
        .collect()
}

/// Plain name rows (databases / connections); the current one is marked.
fn name_items(names: &[String], icon: IconName, current: Option<usize>) -> Vec<CommandItem> {
    names
        .iter()
        .enumerate()
        .map(|(ix, n)| {
            let label = if Some(ix) == current {
                format!("{n}  (current)")
            } else {
                n.clone()
            };
            CommandItem::new(label, icon)
        })
        .collect()
}

impl ThumbiApp {
    pub fn open_palette(&mut self, mode: PaletteMode, window: &mut Window, cx: &mut Context<Self>) {
        let (mut table_rows, mut names, mut ids) = (Vec::new(), Vec::new(), Vec::new());
        self.palette_runs.clear();
        let (hint, items) = match mode {
            PaletteMode::Commands => {
                let (items, runs) = command_rows(self);
                self.palette_runs = runs;
                ("Type a command…", items)
            }
            PaletteMode::Tables => {
                table_rows = self.tables.clone();
                ("Search tables…", table_items(&table_rows))
            }
            PaletteMode::Databases => {
                let ctx = self.palette_context();
                names = ctx.databases;
                let current = names.iter().position(|n| *n == ctx.current_database);
                let items = name_items(&names, IconName::Database, current);
                ("Open a database…", items)
            }
            PaletteMode::Connections => {
                let ctx = self.palette_context();
                let labels: Vec<String>;
                (ids, labels) = ctx.saved.into_iter().unzip();
                let current = ids.iter().position(|id| *id == ctx.active_connection);
                let items = name_items(&labels, IconName::Server, current);
                ("Open a connection…", items)
            }
            PaletteMode::Tabs => {
                let labels = self.tab_labels();
                ("Go to tab…", name_items(&labels, IconName::PanelTop, None))
            }
        };
        let list = cx.new(|cx| {
            CommandList::new(
                hint,
                items,
                |row, window, cx| {
                    with_app(app_of(window, cx), cx, |this, cx| {
                        this.palette_confirm(row, window, cx)
                    });
                },
                |window, cx| {
                    with_app(app_of(window, cx), cx, |this, cx| {
                        this.close_palette(window, cx)
                    });
                },
                window,
                cx,
            )
        });
        self.palette = Some(PaletteOverlay {
            mode,
            list,
            table_rows,
            names,
            ids,
        });
        cx.notify();
    }

    /// Render the floating palette overlay (top-centered,).
    pub fn render_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = self.palette.as_ref().expect("palette open");
        let elevated = cx.theme().popover;
        let border = cx.theme().border;

        div()
            // Full-window backdrop: a click outside the palette closes it.
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .bg(crate::theme::scrim(cx.theme()))
            .pt(px(48.))
            .items_start()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    this.close_palette(window, cx)
                });
            })
            .flex()
            .flex_row()
            .justify_center()
            .child(crate::ui::sheet_drag_tracker())
            .child(
                div()
                    .id("palette-card")
                    // (Where it has been dragged to by its grip.)
                    .relative()
                    .left(crate::ui::sheet_offset().x)
                    .top(crate::ui::sheet_offset().y)
                    .w(px(560.))
                    // Clicks inside stay inside.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .rounded(crate::theme::RADIUS_LG)
                    .border_1()
                    .border_color(border)
                    .bg(elevated)
                    .shadow_lg()
                    // Its top is a search box, so a grip above it is
                    // what the palette is dragged by.
                    .child(crate::ui::sheet_grip(cx))
                    .child(overlay.list.clone()),
            )
            .sheet_in("palette-in")
    }
}
