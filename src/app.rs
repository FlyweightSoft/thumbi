//! App shell: Connection vs Workspace state machine + layout skeleton.
//!
//! - `AppState::Connection`: baglanti yok — ortada baglanti paneli (form Phase 4'te).
//! - `AppState::Workspace`: sol sidebar (240px, 180..400 arasi suruklenebilir) +
//!   ana alan (tab bar + icerik) + alt durum cubugu.

use crate::theme::TextCaption as _;
use crate::ui::ButtonPresets as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu, PopupMenuItem};
use gpui_kit::component::table::{TableEvent, TableState};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_resizable, resizable_panel};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::*;
use crate::conn::ConnectionForm;
use crate::db::{self, ObjectTree, SavedConnection, Stmt};
use crate::filter::{FilterBar, FilterRow};
use crate::grid::{self, GridDelegate};
use crate::icons::DbIcon;
use crate::palette::{PaletteMode, PaletteOverlay};
use crate::structure::{self, StructureDelegate};

#[path = "app_agent.rs"]
mod agent_panel;
#[path = "app_audit.rs"]
mod audit_view;
#[path = "app_board.rs"]
mod board_view;
#[path = "app_conns.rs"]
mod conns;
#[path = "app_ddl.rs"]
mod ddl_view;
#[path = "app_docs.rs"]
mod docs_view;
#[path = "app_edit.rs"]
mod edit;
#[path = "app_editor.rs"]
mod editor_cmds;
#[path = "app_envs.rs"]
mod envs_view;
#[path = "app_import.rs"]
mod file_import;
#[path = "app_files.rs"]
mod files;
#[path = "app_fsimport.rs"]
mod firestore_import;
#[path = "app_firestore.rs"]
mod firestore_view;
#[path = "app_guard.rs"]
mod guard;
pub use guard::{quit_guarded, restart_to_update_guarded};
#[path = "app_installed.rs"]
mod installed_view;
#[path = "app_migrate.rs"]
pub mod migrate_sheet;
#[path = "app_nav.rs"]
mod nav;
#[path = "app_nested.rs"]
mod nested_view;
#[path = "app_objects.rs"]
mod objects_menu;
#[path = "app_panels.rs"]
mod panels;
#[path = "app_review.rs"]
mod review_view;
#[path = "app_rowdetail.rs"]
mod rowdetail;
#[path = "app_scripts.rs"]
mod scripts_view;
#[path = "app_servers.rs"]
mod servers_view;
#[path = "app_tools.rs"]
mod tools;
#[path = "app_topbar.rs"]
mod topbar;
#[path = "app_tree.rs"]
mod tree;
#[path = "app_users.rs"]
mod users_view;
#[path = "app_workspaces.rs"]
mod workspaces_view;

/// Global handle so `&mut App`-only callbacks (palette confirm/cancel,
/// menu items) can reach the app view. Set once in `main`.
#[derive(Clone)]
pub struct ThumbiHandle(pub Entity<ThumbiApp>);
impl Global for ThumbiHandle {}

#[allow(dead_code)] // palette confirm/cancel callbacks use this via cx.global
pub fn thumbi_handle(cx: &App) -> Entity<ThumbiApp> {
    cx.global::<ThumbiHandle>().0.clone()
}

#[derive(Clone, Copy, PartialEq)]
pub enum AppScreen {
    Connection,
    Workspace,
    /// An SSH server's terminals ([`crate::server::ServerView`]).
    Server,
}

/// A row of the objects sidebar, before it is drawn. All rows are one
/// height, so the list only builds the ones on screen.
enum SideRow {
    /// A folder: its index in `obj_groups` and how many members show.
    Group(usize, usize),
    /// A folder made from a name prefix: the prefix and how many show.
    AutoGroup(String, usize),
    /// An object; true when it sits inside a folder (indented).
    Object(TableKind, String, bool),
    /// A table being designed, by tab index.
    Draft(usize),
}

/// A folder of the objects sidebar while it is being built: its name, its
/// row, its members, and whether it is open.
type SideFolder = (String, SideRow, Vec<usize>, bool);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TableKind {
    Table,
    View,
    MaterializedView,
    Function,
}

impl TableKind {
    pub fn label(&self) -> &'static str {
        match self {
            TableKind::Table => "table",
            TableKind::View => "view",
            TableKind::MaterializedView => "matview",
            TableKind::Function => "function",
        }
    }

    /// DDL keyword for DROP / ALTER … RENAME.
    fn ddl_keyword(&self) -> &'static str {
        match self {
            TableKind::Table => "TABLE",
            TableKind::View => "VIEW",
            TableKind::MaterializedView => "MATERIALIZED VIEW",
            TableKind::Function => "FUNCTION",
        }
    }

    fn icon(&self) -> gpui_kit::Img {
        match self {
            TableKind::Table => DbIcon::Table.icon(),
            TableKind::View | TableKind::MaterializedView => DbIcon::View.icon(),
            TableKind::Function => DbIcon::Sql.icon(),
        }
    }
}

/// Which object list the sidebar shows — switched from the panel
/// icons at the left of the status bar.
#[derive(Clone, Copy, PartialEq)]
pub enum SidebarPanel {
    Tables,
    Views,
    Functions,
}

impl SidebarPanel {
    const ALL: [SidebarPanel; 3] = [
        SidebarPanel::Tables,
        SidebarPanel::Views,
        SidebarPanel::Functions,
    ];

    fn title(self) -> &'static str {
        match self {
            SidebarPanel::Tables => "Tables",
            SidebarPanel::Views => "Views",
            SidebarPanel::Functions => "Functions",
        }
    }

    /// Monochrome Lucide line icon for the status-bar toggles
    /// (tinted via text color's panel buttons).
    fn mono_icon(self) -> Icon {
        let bytes: &[u8] = match self {
            SidebarPanel::Tables => include_bytes!("../assets/icons/ui/table.svg"),
            SidebarPanel::Views => include_bytes!("../assets/icons/ui/eye.svg"),
            SidebarPanel::Functions => include_bytes!("../assets/icons/ui/function.svg"),
        };
        Icon::default().data(bytes)
    }
}

/// Inline rename editor in the sidebar (right-click → Rename).
struct RenameState {
    kind: TableKind,
    name: String,
    input: Entity<InputState>,
    _sub: Subscription,
}

/// Data grid or Structure view of a table tab (bottom-bar switch).
#[derive(Clone, Copy, PartialEq)]
pub enum TabView {
    Data,
    Structure,
    Index,
    Triggers,
    Ddl,
}

#[derive(Clone)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
    pub kind: TableKind,
}

/// Which tabs a tab's menu closes, relative to that tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabsToClose {
    This,
    Others,
    Right,
    Left,
    All,
}

impl TabsToClose {
    /// Tab `i` is closed when the menu was opened on tab `on`.
    pub fn takes(self, i: usize, on: usize) -> bool {
        match self {
            TabsToClose::This => i == on,
            TabsToClose::Others => i != on,
            TabsToClose::Right => i > on,
            TabsToClose::Left => i < on,
            TabsToClose::All => true,
        }
    }
}

/// An open grid tab: the table identity + its live DataTable state.
pub struct DataTab {
    pub table: TableRef,
    pub state: Entity<TableState<GridDelegate>>,
    pub view: TabView,
    pub structure: Option<Entity<TableState<StructureDelegate>>>,
    pub filters: FilterBar,
    subs: Vec<Subscription>,
    /// New Table being designed: its name field (⌘S creates it).
    pub draft: Option<Entity<InputState>>,
    /// Structure / Index header "Name" field of an existing table (a
    /// different name is renamed on ⌘S).
    pub rename: Option<Entity<InputState>>,
    /// Index tab: the table's indexes (editable grid) once opened.
    pub indexes: Option<Entity<TableState<crate::indexes::IndexDelegate>>>,
    pub index_count: Option<usize>,
    /// Triggers view grid (read-only) once opened, and its row count.
    pub triggers: Option<Entity<TableState<crate::sql::QueryDelegate>>>,
    pub trigger_count: Option<usize>,
    /// DDL view: the table's CREATE statement (read-only editor).
    pub ddl: Option<Entity<gpui_kit::component::input::EditorState>>,
    /// Page popover fields (Limit / Offset).
    pub page_limit_input: Entity<InputState>,
    pub page_offset_input: Entity<InputState>,
    /// The tables this tab showed before the current one (the path bar's
    /// Back; Firestore and MongoDB).
    pub trail: Vec<String>,
    /// The Data view shows documents as JSON instead of the grid (see
    /// `app_docs`), in this read-only editor once it was read.
    pub as_json: bool,
    pub json: Option<Entity<gpui_kit::component::input::EditorState>>,
    json_key: Option<Box<docs_view::DocsKey>>,
    /// The page the JSON view was given, to tell what was edited since.
    json_base: Option<Box<docs_view::Loaded>>,
}

pub enum WorkspaceTab {
    Grid(DataTab),
    Sql(crate::sql::SqlTab),
}

impl WorkspaceTab {
    fn label(&self) -> String {
        match self {
            WorkspaceTab::Grid(t) => format!("{}.{}", t.table.schema, t.table.name),
            WorkspaceTab::Sql(t) => t.title.clone(),
        }
    }
}

/// Pending sidebar changes (drops, renames) as an undo snapshot.
type SidebarPending = (Vec<(TableKind, String)>, Vec<((TableKind, String), String)>);

pub struct ThumbiApp {
    screen: AppScreen,
    status_line: String,
    /// Toasts waiting for the next frame (pushed where a `Window` is at hand).
    toasts: Vec<(Option<bool>, String)>,
    form: ConnectionForm,
    pool: Option<crate::db::Db>,
    /// SSH tunnel of the active connection (kept alive with the pool).
    tunnel: Option<std::sync::Arc<crate::ssh::Tunnel>>,
    /// SQL language server for the active connection (completions, diagnostics).
    lsp: Option<std::sync::Arc<crate::lsp::LspClient>>,
    /// Bumped per language-server start / disconnect, so a server that
    /// finishes starting after the user moved on isn't installed.
    lsp_epoch: u64,
    /// Catalog completion for engines without a language server.
    completer: Option<crate::complete::SchemaCompletion>,
    /// The open connection's name, as the title bar shows it (with its
    /// workspace: "Shop › Database").
    active_name: String,
    /// The open connection's id: what settings kept for it are under.
    active_id: String,
    /// Right-side status label, e.g. "PostgreSQL 17 · name @ host:port".
    /// None while disconnected (right side stays empty).
    server_label: Option<String>,
    focus: FocusHandle,
    /// Floating command palette / quick-open.
    pub palette: Option<PaletteOverlay>,
    /// The saved-connections manager (groups, tags, search) is open.
    pub conn_manager: bool,
    /// Which screen the window is currently sized for (small welcome window
    /// or large workspace); `render` resizes when the screen changes.
    sized_for: AppScreen,
    /// The open SSH server, while `screen` is [`AppScreen::Server`].
    server: Option<Entity<crate::server::ServerView>>,
    /// The open Kubernetes cluster (also on [`AppScreen::Server`]).
    cluster: Option<Entity<crate::kube::view::ClusterView>>,
    /// The open S3 store (also on [`AppScreen::Server`]).
    storage: Option<Entity<crate::s3::view::StoreView>>,
    /// The workspace window's size when it was last left, to return to.
    workspace_size: Option<Size<Pixels>>,
    /// The workspace was full screen when the welcome window took over.
    workspace_fullscreen: bool,
    /// Leaving full screen for the welcome window; a watcher is running.
    leaving_fullscreen: bool,
    /// Set on connect: the next render empties the connection search, which
    /// the manager and the connections-tree sidebar share.
    clear_conn_search: bool,
    /// Connections tree: the connected connection's objects are folded away
    /// (clicking its row toggles this; a new connection starts unfolded).
    pub(super) active_conn_folded: bool,
    /// Set when the connection manager opens: the next render focuses its search.
    pub(super) focus_conn_search: bool,
    /// Runs parallel to the currently rendered command items.
    pub palette_runs: Vec<crate::palette::RunFn>,
    /// Known tables for quick-open (filled in Phase 5).
    pub tables: Vec<TableRef>,
    /// Table picked from quick-open before the grid exists (Phase 6 consumes).
    pub pending_table: Option<TableRef>,
    // ---- sidebar (Phase 5) ----
    filter: Entity<InputState>,
    schemas: Vec<String>,
    current_schema: String,
    objects: ObjectTree,
    objects_loading: bool,
    selected_object: Option<(TableKind, String)>,
    /// The active tab's table when `selected_object` was last synced to it:
    /// switching / closing tabs moves the sidebar highlight along.
    synced_tab: Option<(TableKind, String)>,
    sidebar_panel: SidebarPanel,
    sidebar_open: bool,
    sidebar_focus: FocusHandle,
    /// Objects marked for DROP (red until ⌘S).
    pending_drops: Vec<(TableKind, String)>,
    /// Pending renames old → new (orange until ⌘S).
    pending_renames: Vec<((TableKind, String), String)>,
    /// Undo history of the two lists above.
    sidebar_history: crate::undo::History<SidebarPending>,
    /// Safe mode's "Confirm Before Saving" was answered for this ⌘S.
    save_confirmed: bool,
    /// "Save" in the close-tab question: the tab to close once ⌘S succeeds.
    close_after_save: Option<usize>,
    /// The title last given to the window (set again only when it changes).
    window_title: String,
    /// The search box's placeholder as last set.
    search_hint: &'static str,
    /// "Migrate from TablePlus" sheet, while open.
    pub(crate) migrate: Option<migrate_sheet::MigrateSheet>,
    /// Dragging the SQL editor split: (pointer y at start, height at start).
    split_drag: Option<(f32, f32)>,
    /// Console / Problems panel under the tabs (status-bar buttons).
    bottom_panel: Option<panels::BottomPanel>,
    bottom_h: f32,
    bottom_drag: Option<(f32, f32)>,
    /// Row detail panel on the right (the selected row as a form).
    row_panel: rowdetail::RowDetailState,
    /// Firestore: the document the path bar and the panel show.
    fs: firestore_view::FsState,
    /// The AI chat panel (right side).
    ai: agent_panel::AiPanel,
    /// ⌥⌘P sheet: the pending SQL of the active tab.
    preview: Option<Entity<gpui_kit::component::input::EditorState>>,
    /// ⌘. sheet: the server's sessions.
    processes: Option<Entity<TableState<crate::sql::QueryDelegate>>>,
    /// Tools ▸ Search in Database sheet.
    db_search: Option<tools::DbSearch>,
    /// Sheet: the audit columns kept for this database.
    audit_list: Option<(Entity<InputState>, Subscription)>,
    /// Tools ▸ User Management sheet.
    users: Option<users_view::UserMgmt>,
    /// View ▸ Toggle Query Results Pane: the SQL editor takes the whole tab.
    results_hidden: bool,
    /// ⇧⌘D: two tabs side by side (left, right) and which pane has focus.
    split: Option<(usize, usize)>,
    split_focus: usize,
    /// Slide animation: bumped per open/close; `bottom_closing` while it slides out.
    bottom_anim: usize,
    bottom_closing: bool,
    /// Console filter: None = everything, else data / meta statements.
    console_filter: Option<crate::console::Source>,
    console_seen: u64,
    history_search: Entity<InputState>,
    console_scroll: panels::ConsoleScroll,
    /// Editor settings the open SQL tabs were last given (line numbers,
    /// soft wrap, tab size) — Settings changes apply to them live.
    editor_prefs: (bool, bool, u32),
    /// Filtered Console / History lists, rebuilt only when the log or the
    /// filter changes (not on every frame).
    console_cache: std::cell::RefCell<Option<panels::ConsoleCache>>,
    history_cache: std::cell::RefCell<Option<panels::HistoryCache>>,
    /// Latest diagnostics per SQL document (the Problems panel).
    problems: Vec<(String, Vec<lsp_types::Diagnostic>)>,
    renaming: Option<RenameState>,
    filter_open: bool,
    /// The connected profile + its password (memory only) — reconnecting to
    /// another database reuses them.
    active_conn: Option<(SavedConnection, String)>,
    /// Where Postgres is reachable from here (SSH tunnel's local end) — for
    /// pg_dump / pg_restore / psql.
    reach: Option<(String, u16)>,
    databases: Vec<String>,
    saving: bool,
    // ---- grid tabs (Phase 6) ----
    /// Folders collapsed in the welcome connection list.
    conn_pick: conns::FolderPick,
    /// Sidebar folders of the current connection/database/schema.
    obj_groups: Vec<crate::objects::ObjectGroup>,
    obj_groups_collapsed: std::collections::HashSet<String>,
    /// The folder order the user dragged into place, saved per
    /// connection/database/schema (see `objects::order_groups`).
    obj_group_order: Vec<String>,
    /// Every folder of the panel in the order last drawn: what a drop
    /// reorders.
    obj_group_order_shown: std::cell::RefCell<Vec<String>>,
    obj_group_renaming: Option<(String, Entity<InputState>, Subscription)>,
    /// "Search for connection…" on the welcome list.
    conn_search: Entity<InputState>,
    /// Explicit (possibly empty) groups — `groups.json`.
    groups: Vec<String>,
    /// Named sets of connections with their code — `workspaces.json`.
    workspaces: Vec<crate::workspaces::Workspace>,
    /// The workspace whose page stands in for the connection list.
    collection: Option<String>,
    /// That page is being edited: its name field.
    collection_edit: Option<(Entity<InputState>, Subscription)>,
    /// "New Workspace" before it is one: its id and starting name. It is
    /// only saved once named or given something (`persist_workspaces`).
    ws_draft: Option<(String, String)>,
    /// The "New Workspace" popup, while it is open.
    ws_new: Option<workspaces_view::NewWorkspace>,
    /// Workspace groups, in the order made (`workspace_groups.json`); a
    /// workspace says which one it is in.
    ws_groups: Vec<String>,
    /// A workspace group's name being edited on the home screen.
    ws_group_renaming: Option<(String, Entity<InputState>, Subscription)>,
    /// What went wrong on that page (a missing folder or editor).
    collection_notice: Option<String>,
    /// The environment a workspace's page is narrowed to (`None`: all).
    env_filter: Option<db::ConnTag>,
    /// Database servers run on this computer, and their page.
    servers: servers_view::ServersState,
    installed: installed_view::InstalledState,
    /// The open workspace's scripts and what their runs ended with.
    scripts: scripts_view::ScriptsState,
    /// The environment being edited on that page.
    env_edit: Option<envs_view::EnvEdit>,
    /// The open workspace's GitHub project, while its page shows.
    board: Option<board_view::BoardPage>,
    /// A pull request of the open workspace, while its page shows.
    review: Option<review_view::ReviewPage>,
    /// The local terminals (they keep running while another screen shows).
    local: Option<Entity<crate::local::LocalView>>,
    /// The last local terminal closed: return to the workspaces on the
    /// next frame.
    leave_local: bool,
    /// Inline group-name editor: (current name, input).
    group_renaming: Option<(String, Entity<InputState>, Subscription)>,
    tabs: Vec<WorkspaceTab>,
    active_tab: Option<usize>,
    /// Tab activation history for the ← → buttons.
    nav_back: Vec<usize>,
    nav_fwd: Vec<usize>,
}

impl ThumbiApp {
    pub fn new(
        form: ConnectionForm,
        filter: Entity<InputState>,
        conn_search: Entity<InputState>,
        history_search: Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::watch_console(cx);
        Self {
            screen: AppScreen::Connection,
            status_line: "Not connected".to_string(),
            // A connections.json that couldn't be read was set aside at load.
            toasts: db::take_load_notice()
                .map(|m| (Some(false), m))
                .into_iter()
                .collect(),
            form,
            pool: None,
            tunnel: None,
            lsp: None,
            lsp_epoch: 0,
            completer: None,
            active_name: String::new(),
            active_id: String::new(),
            server_label: None,
            focus: cx.focus_handle(),
            palette: None,
            conn_manager: false,
            sized_for: AppScreen::Connection,
            server: None,
            cluster: None,
            storage: None,
            workspace_size: None,
            workspace_fullscreen: false,
            leaving_fullscreen: false,
            clear_conn_search: false,
            active_conn_folded: false,
            focus_conn_search: false,
            palette_runs: Vec::new(),
            tables: Vec::new(),
            pending_table: None,
            filter,
            schemas: Vec::new(),
            current_schema: "public".to_string(),
            objects: ObjectTree::default(),
            objects_loading: false,
            selected_object: None,
            synced_tab: None,
            sidebar_panel: SidebarPanel::Tables,
            sidebar_open: true,
            sidebar_focus: cx.focus_handle(),
            pending_drops: Vec::new(),
            pending_renames: Vec::new(),
            sidebar_history: Default::default(),
            save_confirmed: false,
            close_after_save: None,
            window_title: String::new(),
            search_hint: "",
            split_drag: None,
            bottom_panel: None,
            bottom_h: 220.,
            bottom_drag: None,
            row_panel: Default::default(),
            fs: Default::default(),
            ai: Default::default(),
            preview: None,
            processes: None,
            db_search: None,
            audit_list: None,
            users: None,
            results_hidden: false,
            split: None,
            split_focus: 0,
            bottom_anim: 0,
            bottom_closing: false,
            console_filter: None,
            console_seen: 0,
            history_search,
            console_scroll: Default::default(),
            editor_prefs: {
                let p = crate::settings::get();
                (p.editor_line_numbers, p.editor_soft_wrap, p.editor_tab_size)
            },
            console_cache: Default::default(),
            history_cache: Default::default(),
            problems: Vec::new(),
            migrate: None,
            renaming: None,
            filter_open: false,
            active_conn: None,
            reach: None,
            databases: Vec::new(),
            saving: false,
            conn_pick: Default::default(),
            obj_groups: Vec::new(),
            obj_groups_collapsed: Default::default(),
            obj_group_order: Vec::new(),
            obj_group_order_shown: Default::default(),
            obj_group_renaming: None,
            conn_search,
            groups: db::load_groups(),
            workspaces: crate::workspaces::load(),
            collection: None,
            collection_edit: None,
            ws_draft: None,
            ws_new: None,
            ws_groups: crate::workspaces::load_groups(),
            ws_group_renaming: None,
            collection_notice: None,
            env_filter: None,
            env_edit: None,
            board: None,
            review: None,
            servers: servers_view::ServersState::load(),
            installed: Default::default(),
            scripts: scripts_view::ScriptsState::load(),
            local: None,
            leave_local: false,
            group_renaming: None,
            tabs: Vec::new(),
            active_tab: None,
            nav_back: Vec::new(),
            nav_fwd: Vec::new(),
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Top bar, in the theme's colours with a wash of the connection's
    /// colour. Left: the connection as a badge and
    /// name (switch connection, new connection, disconnect), then
    /// `⛁ database ▾ / ◫ schema ▾` like an editor's branch widget. Right:
    /// where the connection points and the quick actions.
    /// The colour this window's glass is washed with: the open
    /// connection's, else the app's own.
    pub(crate) fn tint(&self) -> u32 {
        if self.screen == AppScreen::Connection || self.active_conn.is_none() {
            return crate::ui::APP_TINT;
        }
        let status = self.active_conn.as_ref().and_then(|(c, _)| c.status_rgb());
        topbar::tint_of(&self.active_name, status)
    }

    /// What the home screen's title bar says: the page in front (or that
    /// a connection is being opened).
    fn home_place(&self) -> &'static str {
        if self.form.busy {
            "Connecting…"
        } else if self.installed.shown() {
            "Installed Tools"
        } else if self.servers.shown() {
            "Local Services"
        } else if self.conn_manager {
            "Connections"
        } else if self.ws_new.is_some() {
            "New Workspace"
        } else {
            "Workspaces"
        }
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use topbar::BarItem;
        let (fg, muted) = topbar::colors(cx);
        if self.screen == AppScreen::Server {
            return self.render_server_title_bar(cx);
        }
        let settings =
            topbar::icon_button("bar-settings", IconName::Settings, "Settings", "cmd-,", cx)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
        if self.screen != AppScreen::Workspace {
            return topbar::bar(0x4F7CF7, cx)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .font_family(crate::settings::ui_font())
                        .child(DbIcon::App.icon_px(20.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child("Thumbi"),
                        )
                        .child(div().text_color(muted).child(self.home_place())),
                )
                .child(
                    div()
                        .pr_2()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(
                            crate::updater::ready(cx).map(|v| Self::render_update_button(v, cx)),
                        )
                        .child(settings),
                );
        }
        let crumb = |id: &'static str, bytes: &'static [u8], text: String| {
            BarItem::new(id)
                .child(Icon::default().data(bytes).size(px(13.)).text_color(muted))
                .child(text)
                .child(topbar::chevron(cx))
        };
        // The menus read their lists when opened (not cloned every frame).
        let current_db = self.current_database();
        let db_menu = crumb(
            "title-db",
            include_bytes!("../assets/icons/ui/database.svg"),
            current_db.clone(),
        )
        .dropdown_menu(move |menu, _, cx| {
            let mut menu = menu.max_h(px(360.)).scrollable(true);
            let app = cx.global::<ThumbiHandle>().0.clone();
            let dbs = app.read(cx).databases.clone();
            for name in &dbs {
                let go = name.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(*name == current_db)
                        .on_click(move |_, window, cx| {
                            let view = cx.global::<ThumbiHandle>().0.clone();
                            view.update(cx, |this, cx| {
                                this.switch_database_guarded(go.clone(), window, cx)
                            });
                        }),
                );
            }
            menu
        });
        let current_schema = self.current_schema.clone();
        // Blank between connecting and the schema list arriving.
        let has_schema = !current_schema.is_empty();
        let schema_menu = crumb(
            "title-schema",
            include_bytes!("../assets/icons/ui/layers.svg"),
            current_schema.clone(),
        )
        .dropdown_menu(move |menu, _, cx| {
            let mut menu = menu.max_h(px(360.)).scrollable(true);
            let app = cx.global::<ThumbiHandle>().0.clone();
            let schemas = app.read(cx).schemas.clone();
            for name in &schemas {
                let go = name.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(*name == current_schema)
                        .on_click(move |_, _, cx| {
                            let view = cx.global::<ThumbiHandle>().0.clone();
                            view.update(cx, |this, cx| this.switch_schema(go.clone(), cx));
                        }),
                );
            }
            menu
        });

        // The connection widget (left), as an editor shows its project.
        let endpoint = self
            .active_conn
            .as_ref()
            .map(|(c, _)| match &c.ssh {
                Some(ssh) => format!("{} via ssh {}", c.endpoint(), ssh.host),
                None => c.endpoint(),
            })
            .unwrap_or_default();
        let active = self.active_name.clone();
        let status = self.active_conn.as_ref().and_then(|(c, _)| c.status_rgb());
        let tint = topbar::tint_of(&active, status);
        let conn_widget = BarItem::new("title-conn")
            .child(topbar::badge(&active, status))
            .child(
                div()
                    .max_w(px(260.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(active.clone()),
            )
            // The environment in words, so production can't be mistaken
            // for anything else.
            .children(
                self.active_conn
                    .as_ref()
                    .and_then(|(c, _)| c.tag)
                    .map(|tag| {
                        let color: gpui::Hsla = rgb(tag.color()).into();
                        let loud = tag == db::ConnTag::Production;
                        div()
                            .px_1()
                            .rounded(crate::theme::RADIUS_SM)
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .when(loud, |d| d.bg(color).text_color(gpui::white()))
                            .when(!loud, |d| d.bg(fg.opacity(0.08)).text_color(fg))
                            .child(tag.label().to_uppercase())
                    }),
            )
            .child(topbar::chevron(cx))
            .dropdown_menu(move |menu, _, cx| {
                let mut menu = menu;
                let app = cx.global::<ThumbiHandle>().0.clone();
                let names: Vec<String> = app.read(cx).connection_labels();
                for (ix, name) in names.into_iter().enumerate() {
                    let checked = name == active;
                    menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                        move |_, window, cx| {
                            let view = cx.global::<ThumbiHandle>().0.clone();
                            view.update(cx, |this, cx| {
                                this.switch_connection_guarded(ix, window, cx)
                            });
                        },
                    ));
                }
                menu.separator()
                    .item(
                        PopupMenuItem::new("New Connection…").on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(NewConnection), cx);
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Backup Database…").on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(BackupDatabase), cx);
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Restore Database…").on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(RestoreDatabase), cx);
                        }),
                    )
                    .separator()
                    .item(PopupMenuItem::new("Disconnect").on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(Disconnect), cx);
                    }))
            });

        topbar::bar(tint, cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(conn_widget)
                    // One picker where a database and a schema are the same thing.
                    .when(
                        !self
                            .pool
                            .as_ref()
                            .is_some_and(|p| p.engine().databases_are_schemas()),
                        |d| {
                            d.child(db_menu).when(has_schema, |d| {
                                d.child(div().text_color(muted.opacity(0.6)).child("/"))
                            })
                        },
                    )
                    .when(has_schema, |d| d.child(schema_menu)),
            )
            .child(
                div()
                    .pr_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(crate::updater::ready(cx).map(|v| Self::render_update_button(v, cx)))
                    .child(
                        div()
                            .pr_2()
                            .text_caption()
                            .font_family(crate::settings::ui_font())
                            .text_color(muted)
                            .child(endpoint),
                    )
                    .child(
                        topbar::icon_button(
                            "bar-new-query",
                            IconName::SquareTerminal,
                            "New query",
                            "cmd-t",
                            cx,
                        )
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewSqlTab), cx)),
                    )
                    .child(
                        topbar::icon_button(
                            "bar-search",
                            IconName::Search,
                            "Open a table",
                            "cmd-p",
                            cx,
                        )
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(QuickOpenTables), cx)
                        }),
                    )
                    .child(settings),
            )
    }

    /// Title bar, right (left of the connection): a downloaded update waiting
    /// for a restart.
    pub(crate) fn render_update_button(version: String, cx: &App) -> AnyElement {
        let t = cx.theme();
        let accent = t.accent;
        let manual = crate::updater::manual(cx);
        let tip = if manual {
            "Install it with your package manager: opens the release page".to_string()
        } else if version.is_empty() {
            "Install the update and relaunch".to_string()
        } else {
            format!("Thumbi {version} is ready: install and relaunch")
        };
        let label = if manual {
            format!("Thumbi {version} Available")
        } else {
            "Restart to Update".to_string()
        };
        div()
            .id("status-update")
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(20.))
            .rounded(crate::theme::RADIUS_SM)
            .text_caption()
            .font_family(crate::settings::ui_font())
            .font_weight(FontWeight::MEDIUM)
            .text_color(accent)
            .bg(accent.opacity(0.14))
            .hover(|d| d.bg(accent.opacity(0.24)))
            .child(Icon::new(IconName::ArrowDownToLine).size(px(12.)))
            .child(label)
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(|_, _, cx| crate::app::restart_to_update_guarded(cx))
            .into_any_element()
    }

    /// Title bar of an SSH server: who and where, and a way out.
    fn render_server_title_bar(&self, cx: &mut Context<Self>) -> TitleBar {
        use topbar::BarItem;
        let (fg, muted) = topbar::colors(cx);
        let conn = self.active_conn.as_ref().map(|(c, _)| c);
        let place = conn
            .map(|c| match (&c.kube, &c.s3) {
                (Some(kube), _) => kube.server.clone(),
                (_, Some(s3)) if s3.endpoint.is_empty() => format!("Amazon S3 · {}", s3.region),
                (_, Some(s3)) => s3.endpoint.clone(),
                _ => format!("{}@{}", c.user, c.endpoint()),
            })
            .unwrap_or_default();
        topbar::bar(
            topbar::tint_of(&self.active_name, conn.and_then(|c| c.status_rgb())),
            cx,
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .font_family(crate::settings::ui_font())
                .child(topbar::badge(
                    &self.active_name,
                    conn.and_then(|c| c.status_rgb()),
                ))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(self.active_name.clone()),
                )
                .child(div().text_color(muted).child(place)),
        )
        .child(
            div()
                .pr_2()
                .flex()
                .items_center()
                .gap_2()
                .children(crate::updater::ready(cx).map(|v| Self::render_update_button(v, cx)))
                .child(
                    BarItem::new("server-disconnect")
                        .child(if self.local_shown() {
                            "Workspaces"
                        } else {
                            "Disconnect"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.disconnect_guarded(window, cx);
                        })),
                ),
        )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // "SQL" only where the editor takes SQL.
        let query_glyph = if self.words().query_tab == "SQL" {
            "SQL"
        } else {
            "QRY"
        };
        let toggles = self.render_panel_toggles(cx);
        let workspace = self.screen == AppScreen::Workspace;
        // Lint counts only matter while a query tab is open.
        let has_query = self.tabs.iter().any(|t| matches!(t, WorkspaceTab::Sql(_)));
        let problems = (workspace && has_query).then(|| self.render_problems_button(cx));
        let console = self.render_console_button(cx);
        let history = self.render_history_button(cx);
        let row_detail = self.render_row_detail_button(cx);
        let ai_button = self.render_ai_button(cx);
        let t = cx.theme().clone();
        // (Row counts live in each tab's own footer; connection identity in
        // the title bar — the status bar only carries transient messages.)
        // Layout: [toggles · message] | centered pending changes | [spacer].
        // ⌘S saves the tab in front (and the sidebar); edits waiting in
        // other tabs are named so the count never looks like "everything".
        let elsewhere: usize = (0..self.tabs.len())
            .filter(|&i| Some(i) != self.active_tab)
            .map(|i| self.tab_pending(i, cx))
            .sum();
        let elsewhere_note = match elsewhere {
            0 => String::new(),
            n => format!("  ·  {n} more in other tabs"),
        };
        let pending = match (self.pending_summary(cx), elsewhere) {
            (Some(p), _) => Some(format!("{p} — [cmd-s] to save{elsewhere_note}")),
            (None, 0) => None,
            (None, n) => Some(format!(
                "{n} unsaved change{} in other tabs",
                if n == 1 { "" } else { "s" }
            )),
        }
        .map(|p| {
            div()
                .text_caption()
                .font_family(crate::settings::ui_font())
                .text_color(crate::theme::Change::Edited.color())
                .child(crate::kbd::rich_colored(
                    &p,
                    crate::theme::Change::Edited.color(),
                ))
        });
        div()
            .h(px(crate::settings::bar_h()))
            .flex()
            .flex_row()
            .items_center()
            .px_3()
            .gap_2()
            .border_t_1()
            .border_color(t.colors.border)
            .bg(t.colors.status_bar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(toggles)
                    .children(problems)
                    .child(
                        div()
                            .text_caption()
                            .font_family(crate::settings::ui_font())
                            .text_color(t.colors.muted_foreground)
                            .truncate()
                            .child(self.status_line.clone()),
                    ),
            )
            .children(pending)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .justify_end()
                    .when(self.screen == AppScreen::Workspace, |this| {
                        // Always-visible way into the SQL editor (also ⌘T
                        // and the tab bar's "+").
                        this.gap_1()
                            .child(history)
                            .child(console)
                            .child(
                                div()
                                    .id("status-sql")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px_1()
                                    // Same box as the panel toggles on the left.
                                    .h(px(20.))
                                    .rounded(crate::theme::RADIUS_SM)
                                    .text_color(t.colors.muted_foreground)
                                    .hover(|this| {
                                        this.bg(t.colors.muted_foreground.opacity(0.12))
                                            .text_color(t.colors.foreground)
                                    })
                                    // Mono "SQL" glyph, same weight as the panel icons.
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .line_height(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .font_family(crate::settings::editor_font())
                                            .child(query_glyph),
                                    )
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new("New Query")
                                            .key_binding(crate::kbd::tip("cmd-t"))
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_sql_tab(window, cx)
                                    })),
                            )
                            .child(ai_button)
                            // The right-sidebar toggle stays rightmost.
                            .child(row_detail)
                    }),
            )
    }

    /// Panel toggles at the left of the status bar: pick the
    /// sidebar list; clicking the active one hides / shows the sidebar.
    fn render_panel_toggles(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.screen != AppScreen::Workspace {
            return DbIcon::Database.icon().into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        // bare line icons, muted; the open panel's icon is tinted blue.
        let active_tint = cx.theme().accent;
        let mut row = div().flex().items_center().gap_1();
        // Only the object kinds the engine has (no Functions for Redis…).
        let caps = self.pool.as_ref().map(|p| p.caps());
        for panel in SidebarPanel::ALL {
            let shown = match (panel, caps) {
                (SidebarPanel::Views, Some(c)) => c.views,
                (SidebarPanel::Functions, Some(c)) => c.functions,
                _ => true,
            };
            if !shown {
                continue;
            }
            let active = self.sidebar_open && self.sidebar_panel == panel;
            row = row.child(
                div()
                    .id(SharedString::from(format!("panel-{}", panel.title())))
                    .w(px(22.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::theme::RADIUS_SM)
                    .text_color(if active { active_tint } else { muted })
                    .hover(|this| {
                        this.bg(muted.opacity(0.12)).text_color(if active {
                            active_tint
                        } else {
                            fg
                        })
                    })
                    .child(panel.mono_icon().size(px(14.)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(panel.title()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.sidebar_panel == panel {
                            this.sidebar_open = !this.sidebar_open;
                        } else {
                            this.sidebar_panel = panel;
                            this.sidebar_open = true;
                        }
                        cx.notify();
                    })),
            );
        }
        row.child(div().w(px(1.)).h(px(14.)).mx_1().bg(cx.theme().border))
            .into_any_element()
    }

    // ---------- connection screen ----------

    fn on_pick_saved(
        &mut self,
        ix: usize,
        double: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(conn) = self.form.saved.get(ix).cloned() {
            self.form.selected = Some(ix);
            self.form.load(&conn, window, cx);
            cx.notify();
            if double {
                self.conn_manager = false;
                self.connect_now(window, cx);
            }
        }
    }

    /// The form as a profile plus the typed password (empty: use the saved
    /// one, looked up off the UI thread), or None after showing what's wrong.
    fn read_form_or_notice(&mut self, cx: &mut Context<Self>) -> Option<(SavedConnection, String)> {
        let (conn, typed) = self.form.read_form(cx);
        if !conn.is_valid() {
            self.form.notice = Some((
                false,
                "The saved connection is incomplete — edit it and fill in its fields.".to_string(),
            ));
            cx.notify();
            return None;
        }
        // No password is fine: a local Redis / MongoDB needs none, and a
        // server that does says so itself.
        Some((conn, typed))
    }

    fn on_test(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, typed)) = self.read_form_or_notice(cx) else {
            return;
        };
        self.form.busy = true;
        self.form.notice = Some((true, "Testing connection…".to_string()));
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let password =
                crate::conn::ConnectionForm::password_in_background(cx, &conn.id, typed).await;
            let result = db::test_connect(conn, password, None).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.form.busy = false;
                this.form.notice = Some(match result {
                    Ok(v) => (true, format!("OK — {}", short_version(&v))),
                    Err(e) => (false, e),
                });
                cx.notify();
            });
        })
        .detach();
        let _ = window;
    }

    fn on_save(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, typed)) = self.read_form_or_notice(cx) else {
            return;
        };
        let password = crate::conn::ConnectionForm::password_or_keychain(&conn.id, typed);
        match db::save_password(&conn.id, &password) {
            Ok(()) => {}
            Err(e) => {
                self.form.notice = Some((false, format!("{} error: {e}", db::CREDENTIAL_STORE)));
                cx.notify();
                return;
            }
        }
        // Verify the write by reading back (see dialog.rs: environments that
        // silently drop Keychain writes must not get a false "Saved").
        let keychain_warning = match db::load_password(&conn.id) {
            Ok(back) if back == password => None,
            Ok(_) => Some(format!(
                "the {} gave back a different password",
                db::CREDENTIAL_STORE
            )),
            Err(e) => Some(format!(
                "the password can't be read back from the {} ({e})",
                db::CREDENTIAL_STORE
            )),
        };
        match db::upsert_connection(conn.clone()) {
            Ok((list, ix)) => {
                self.form.saved = list;
                self.form.selected = Some(ix);
                self.form.notice = Some(match keychain_warning {
                    Some(w) => (
                        false,
                        format!(
                            "Saved “{}” — but {w}; it won't survive a restart.",
                            conn.name
                        ),
                    ),
                    None => (true, format!("Saved “{}”.", conn.name)),
                });
            }
            Err(e) => {
                self.form.notice = Some((false, format!("Save failed: {e:#}")));
            }
        }
        cx.notify();
    }

    fn connect_now(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, typed)) = self.read_form_or_notice(cx) else {
            return;
        };
        self.form.busy = true;
        self.form.notice = Some((true, format!("Connecting to {}…", conn.name)));
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let password =
                crate::conn::ConnectionForm::password_in_background(cx, &conn.id, typed).await;
            let result = db::open(conn.clone(), password.clone(), None).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.form.busy = false;
                match result {
                    Ok(c) => this.opened_with(c, &conn, &password, cx),
                    Err(e) => {
                        // Outside the dialog (welcome list, ⌘1…) only a toast is
                        // seen: render turns the error notice into one.
                        log::warn!("connect {}: {e}", conn.name);
                        this.form.notice = Some((
                            false,
                            format!("{}: {}", conn.name, crate::hints::explain(&e)),
                        ));
                        // No / wrong saved password: open the form to type it.
                        if Self::wants_password(&password, &e) {
                            crate::dialog::ConnDialog::open_edit(conn.clone(), false, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---------- sidebar (Phase 5) ----------

    /// After a successful connect: fetch schemas, pick default, load objects.
    fn load_sidebar_after_connect(&mut self, cx: &mut Context<Self>) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        // A panel this engine doesn't have (Functions on MongoDB) → Tables.
        let caps = pool.caps();
        if (self.sidebar_panel == SidebarPanel::Views && !caps.views)
            || (self.sidebar_panel == SidebarPanel::Functions && !caps.functions)
        {
            self.sidebar_panel = SidebarPanel::Tables;
        }
        self.objects_loading = true;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let schemas = db::fetch_schemas(&pool).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| match schemas {
                Ok(list) if !list.is_empty() => {
                    this.schemas = list;
                    let preferred = pool.driver().default_schema();
                    let def = match preferred {
                        Some(p) if this.schemas.contains(&p) => p,
                        _ if this.schemas.iter().any(|s| s == "public") => "public".to_string(),
                        _ => this.schemas[0].clone(),
                    };
                    this.current_schema = def.clone();
                    this.fetch_objects_for(&def, cx);
                }
                Ok(_) => {
                    this.objects_loading = false;
                    this.toast(false, "Connected — no schemas found");
                    cx.notify();
                }
                Err(e) => {
                    this.objects_loading = false;
                    this.toast(false, format!("Connected, but schema list failed: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn fetch_objects_for(&mut self, schema: &str, cx: &mut Context<Self>) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        let schema = schema.to_string();
        if let Some(c) = &self.completer {
            c.set_schema(&schema);
        }
        self.objects_loading = true;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = db::fetch_objects(&pool, &schema).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.objects_loading = false;
                match result {
                    Ok(tree) => {
                        let counts = tree.tables.len() + tree.views.len() + tree.matviews.len();
                        this.objects = tree;
                        this.reload_obj_groups();
                        this.refresh_quick_open_tables();
                        let _ = counts;
                        this.status_line.clear();
                    }
                    Err(e) => {
                        this.toast(false, format!("Object list failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Switch schema from the bottom selector.
    pub fn switch_schema(&mut self, schema: String, cx: &mut Context<Self>) {
        if schema == self.current_schema || self.pool.is_none() {
            return;
        }
        self.current_schema = schema.clone();
        self.selected_object = None;
        self.fetch_objects_for(&schema, cx);
    }

    /// Keep cmd+p in sync with the sidebar.
    fn refresh_quick_open_tables(&mut self) {
        let schema = self.current_schema.clone();
        let mut tables = Vec::new();
        for name in &self.objects.tables {
            tables.push(TableRef {
                schema: schema.clone(),
                name: name.clone(),
                kind: TableKind::Table,
            });
        }
        for name in &self.objects.views {
            tables.push(TableRef {
                schema: schema.clone(),
                name: name.clone(),
                kind: TableKind::View,
            });
        }
        for name in &self.objects.matviews {
            tables.push(TableRef {
                schema: schema.clone(),
                name: name.clone(),
                kind: TableKind::MaterializedView,
            });
        }
        self.tables = tables;
    }

    fn on_pick_object(
        &mut self,
        kind: TableKind,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_object = Some((kind.clone(), name.clone()));
        match kind {
            // A function opens as its definition, ready to read or change.
            TableKind::Function => {
                self.script_to_editor(kind, name, crate::objects::Script::Create, window, cx);
            }
            kind => {
                let table = TableRef {
                    schema: self.current_schema.clone(),
                    name,
                    kind,
                };
                self.open_grid_tab(table, window, cx);
            }
        }
    }

    /// Open a table grid tab (or activate it if already open).
    pub fn open_grid_tab(&mut self, table: TableRef, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Workspace || self.pool.is_none() {
            return;
        }
        if let Some(ix) = self.tabs.iter().position(|t| {
            matches!(t, WorkspaceTab::Grid(g) if g.table.schema == table.schema && g.table.name == table.name)
        }) {
            self.activate_tab(ix, cx);
            self.pending_table = Some(table);
            return;
        }
        let tab = self.make_grid_tab(table.clone(), window, cx);
        let state = tab.state.clone();
        self.tabs.push(WorkspaceTab::Grid(tab));
        self.activate_tab(self.tabs.len() - 1, cx);
        self.pending_table = Some(table.clone());
        cx.notify();
        // Initial metadata + count + first window off the UI thread.
        grid::reload(&state, cx);
    }

    /// A grid tab for `table` (not loaded yet: see [`grid::reload`]).
    pub(super) fn make_grid_tab(
        &mut self,
        table: TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DataTab {
        let pool = self.pool.clone().unwrap();
        let editable = table.kind == TableKind::Table && pool.caps().edit_rows;
        let mut delegate =
            GridDelegate::new(pool, table.schema.clone(), table.name.clone(), editable);
        delegate.width_key = Some(format!(
            "{}/{}/{}.{}",
            self.active_id,
            self.current_database(),
            table.schema,
            table.name
        ));
        let state = grid::new_state(delegate, window, cx);
        // Double-click a cell → in-place editor (row turns orange).
        let sub = cx.subscribe_in(
            &state,
            window,
            |this, state, ev: &TableEvent, window, cx| match ev {
                TableEvent::DoubleClickedCell(r, c) => {
                    let (r, c) = (*r, *c);
                    // A document, object or array opens as a table (once
                    // this event is done: the tab's grid is replaced).
                    if let Some(to) = this.drill_target(state, r, c, cx) {
                        let id = state.entity_id();
                        cx.spawn_in(window, async move |weak, cx| {
                            let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                                this.drill_open_from(id, to, window, cx)
                            });
                        })
                        .detach();
                        return;
                    }
                    state.update(cx, |st, cx| st.delegate_mut().begin_edit(r, c, window, cx));
                }
                TableEvent::ColumnWidthsChanged(widths) => {
                    let widths = widths.clone();
                    state.update(cx, |st, _| st.delegate_mut().remember_widths(&widths));
                }
                _ => {}
            },
        );
        DataTab {
            table: table.clone(),
            state: state.clone(),
            view: TabView::Data,
            structure: None,
            filters: FilterBar::default(),
            subs: vec![sub],
            draft: None,
            rename: None,
            indexes: None,
            index_count: None,
            triggers: None,
            trigger_count: None,
            ddl: None,
            page_limit_input: Self::page_input(grid::PAGE_LIMIT, window, cx),
            page_offset_input: Self::page_input(0, window, cx),
            trail: Vec::new(),
            as_json: false,
            json: None,
            json_key: None,
            json_base: None,
        }
    }

    /// Run `f` on the active tab's data grid (Data view only).
    fn with_active_grid(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(
            &mut TableState<GridDelegate>,
            &mut Window,
            &mut Context<TableState<GridDelegate>>,
        ),
    ) {
        let Some(WorkspaceTab::Grid(g)) = self.active_tab.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        if g.view != TabView::Data {
            return;
        }
        let st = g.state.clone();
        st.update(cx, |s, cx| f(s, window, cx));
        cx.notify();
    }

    pub(super) fn page_input(
        v: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value(v.to_string(), window, cx);
            st
        })
    }

    pub fn open_table_ref(&mut self, table: TableRef, window: &mut Window, cx: &mut Context<Self>) {
        self.open_grid_tab(table, window, cx);
    }

    pub(super) fn close_tab_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.tabs.remove(ix);
        // A pane showing the closed tab closes the split; others shift down.
        self.split = self.split.and_then(|(l, r)| {
            if l == ix || r == ix {
                None
            } else {
                Some((l - usize::from(l > ix), r - usize::from(r > ix)))
            }
        });
        // Keep the ← → history pointing at the same tabs.
        for stack in [&mut self.nav_back, &mut self.nav_fwd] {
            stack.retain(|&i| i != ix);
            for i in stack.iter_mut() {
                if *i > ix {
                    *i -= 1;
                }
            }
            stack.dedup();
        }
        self.active_tab = match self.active_tab {
            Some(a) if a == ix => {
                if self.tabs.is_empty() {
                    None
                } else {
                    Some(ix.min(self.tabs.len() - 1))
                }
            }
            Some(a) if a > ix => Some(a - 1),
            other => other,
        };
        cx.notify();
    }

    /// Right-click on a tab: close it, the others, or those on one side.
    fn tab_menu(
        ix: usize,
        count: usize,
        menu: gpui_kit::component::menu::PopupMenu,
    ) -> gpui_kit::component::menu::PopupMenu {
        let app = |cx: &mut App| cx.global::<ThumbiHandle>().0.clone();
        let close = |label: &'static str, which: TabsToClose| {
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                app(cx).update(cx, |this, cx| this.close_tabs(ix, which, window, cx));
            })
        };
        menu.item(close("Close Tab", TabsToClose::This).action(Box::new(CloseTab)))
            .item(close("Close Other Tabs", TabsToClose::Others).disabled(count < 2))
            .item(close("Close Tabs to the Right", TabsToClose::Right).disabled(ix + 1 >= count))
            .item(close("Close Tabs to the Left", TabsToClose::Left).disabled(ix == 0))
            .separator()
            .item(close("Close All Tabs", TabsToClose::All))
    }

    /// Close several tabs at once, counted from the tab `ix` the menu was
    /// opened on. Unsaved changes in any of them ask once, for all.
    fn close_tabs(
        &mut self,
        ix: usize,
        which: TabsToClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if which == TabsToClose::This {
            return self.close_tab_guarded(ix, window, cx);
        }
        let going: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| which.takes(i, ix))
            .collect();
        if going.is_empty() {
            return;
        }
        let unsaved = going
            .iter()
            .filter(|&&i| self.tab_pending(i, cx) > 0 || self.file_unsaved(i, cx))
            .count();
        if unsaved == 0 {
            self.close_tabs_now(ix, which, cx);
            self.focus.focus(window, cx);
            return;
        }
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            &format!("Close {} tabs?", going.len()),
            Some(&format!(
                "{unsaved} of them {} unsaved work, which will be discarded.",
                if unsaved == 1 { "has" } else { "have" }
            )),
            "Discard and Close",
            cx,
        );
        let before = self.tabs.len();
        cx.spawn_in(window, async move |weak, cx| {
            if !answer.await {
                return;
            }
            let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                // (Only if the tabs are still the ones that were asked about.)
                if this.tabs.len() == before {
                    this.close_tabs_now(ix, which, cx);
                    this.focus.focus(window, cx);
                }
            });
        })
        .detach();
    }

    fn close_tabs_now(&mut self, ix: usize, which: TabsToClose, cx: &mut Context<Self>) {
        // The tab the menu was on stays (unless everything goes) and is shown.
        if which != TabsToClose::All && ix < self.tabs.len() {
            self.activate_tab(ix, cx);
        }
        // From the end, so the indexes still to close don't move.
        for i in (0..self.tabs.len()).rev() {
            if which.takes(i, ix) {
                self.close_tab_at(i, cx);
            }
        }
        if self.tabs.is_empty() {
            self.row_panel.detail = None;
        }
        cx.notify();
    }

    /// ⌘W: a tab with unsaved changes (or a New Table draft) asks first.
    pub(super) fn close_tab_guarded(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let n = self.tab_pending(ix, cx);
        let query = self.file_unsaved(ix, cx);
        if n == 0 && !query {
            self.close_tab_at(ix, cx);
            self.focus.focus(window, cx);
            return;
        }
        let name = self.tab_name(ix);
        // A New Table draft has nothing to keep but the design itself.
        if matches!(self.tabs.get(ix), Some(WorkspaceTab::Grid(g)) if g.draft.is_some()) {
            let answer = crate::dialog_keys::confirm(
                window,
                PromptLevel::Warning,
                "Close this tab?",
                Some("The new table hasn’t been created yet."),
                "Discard",
                cx,
            );
            cx.spawn_in(window, async move |weak, cx| {
                if !answer.await {
                    return;
                }
                let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                    if ix < this.tabs.len() {
                        this.close_tab_at(ix, cx);
                        this.focus.focus(window, cx);
                    }
                });
            })
            .detach();
            return;
        }
        // The macOS question: Save (Return) / Cancel (Esc) / Don't Save.
        let (message, detail) = if n > 0 {
            (
                format!("Save changes to “{name}” before closing?"),
                format!(
                    "{n} unsaved change{} will be lost if you don’t save.",
                    if n == 1 { "" } else { "s" }
                ),
            )
        } else {
            (
                format!("Save “{name}” before closing?"),
                "Your changes to the file will be lost if you don’t save them.".to_string(),
            )
        };
        let answer = window.prompt(
            PromptLevel::Info,
            &message,
            Some(&detail),
            &[
                PromptButton::new("Save"),
                PromptButton::Cancel("Cancel".into()),
                PromptButton::new("Don’t Save"),
            ],
            cx,
        );
        let before = self.tabs.len();
        cx.spawn_in(window, async move |weak, cx| {
            let answer = answer.await;
            let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                // (Only if the tab is still the one that was asked about.)
                if this.tabs.len() != before {
                    return;
                }
                match answer {
                    Ok(0) if n > 0 => {
                        this.activate_tab(ix, cx);
                        this.close_after_save = Some(ix);
                        this.save_changes(window, cx);
                    }
                    Ok(0) => this.save_query(ix, false, true, window, cx),
                    Ok(2) => {
                        this.close_tab_at(ix, cx);
                        this.focus.focus(window, cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn refresh_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active_tab else { return };
        let is_sql = matches!(self.tabs.get(ix), Some(WorkspaceTab::Sql(_)));
        if is_sql {
            self.run_sql_in_tab(ix, crate::sql::RunScope::Last, cx);
            return;
        }
        let Some(WorkspaceTab::Grid(g)) = self.tabs.get(ix) else {
            return;
        };
        let state = g.state.clone();
        // Pending edits survive a refresh (keyed by ctid).
        grid::reload(&state, cx);
    }

    // ---------- SQL tabs (Phase 7) ----------

    pub fn open_sql_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sql_tab_with(None, window, cx);
    }

    /// New query tab, prefilled with `text` (scripts from the object menu)
    /// or a SELECT on the first table of the schema.
    pub fn open_sql_tab_with(
        &mut self,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen != AppScreen::Workspace || self.pool.is_none() {
            return;
        }
        let n = self
            .tabs
            .iter()
            .filter(|t| matches!(t, WorkspaceTab::Sql(_)))
            .count()
            + 1;
        // A plain ⌘T starts from a SELECT on the open table (or the
        // schema's first one), selected so typing replaces it.
        let starter = text.is_none();
        let initial = text.unwrap_or_else(|| {
            let open = self.active_tab.and_then(|ix| match self.tabs.get(ix) {
                Some(WorkspaceTab::Grid(g)) if g.draft.is_none() => {
                    Some((g.table.schema.clone(), g.table.name.clone()))
                }
                _ => None,
            });
            match open {
                Some((schema, table)) => {
                    crate::ddl::starter_query(db::engine(), &schema, Some(table.as_str()))
                }
                None => crate::ddl::starter_query(
                    db::engine(),
                    &self.current_schema,
                    self.objects.tables.first().map(String::as_str),
                ),
            }
        });
        let editor = cx.new(|cx| {
            gpui_kit::component::input::EditorState::new(window, cx)
                .language("sql")
                .line_number(crate::settings::get().editor_line_numbers)
                .soft_wrap(crate::settings::get().editor_soft_wrap)
                .tab_size(gpui_kit::component::input::TabSize {
                    tab_size: crate::settings::get().editor_tab_size as usize,
                    hard_tabs: false,
                })
                .default_value(initial)
                .placeholder(self.words().query_hint)
        });
        let result = crate::sql::new_result_state(window, cx);
        let mut tab = crate::sql::SqlTab::new(
            format!("{}-{n}", self.words().query_tab),
            editor.clone(),
            result.clone(),
        );
        // Double-click an editable result cell → in-place editor.
        tab.subs.push(cx.subscribe_in(
            &result,
            window,
            |_this, st, ev: &TableEvent, window, cx| {
                if let TableEvent::DoubleClickedCell(r, c) = ev {
                    let (r, c) = (*r, *c);
                    st.update(cx, |st, cx| st.delegate_mut().begin_edit(r, c, window, cx));
                }
            },
        ));
        // Language server: the editor's own completion menu is fed by the
        // server; every edit is synced so diagnostics stay current.
        if let Some(client) = self.lsp.clone() {
            let doc = crate::lsp::SqlDocument::open(client, &editor.read(cx).text().to_string());
            let provider: std::rc::Rc<dyn gpui_kit::component::input::CompletionProvider> =
                std::rc::Rc::new(doc.clone());
            editor.update(cx, |st, _| {
                let lsp = st.lsp_mut();
                lsp.completion_provider = Some(provider);
                // Room for `name  Table · schema` without truncation.
                lsp.completion_menu.max_width = px(460.);
            });
            let sync_doc = doc.clone();
            tab.subs.push(cx.subscribe(
                &editor,
                move |_, editor, ev: &gpui_kit::component::input::InputEvent, cx| {
                    if matches!(ev, gpui_kit::component::input::InputEvent::Change) {
                        sync_doc.sync(&editor.read(cx).text().to_string());
                    }
                },
            ));
            tab.doc = Some(doc);
        } else if let Some(c) = self.completer.clone() {
            let provider: std::rc::Rc<dyn gpui_kit::component::input::CompletionProvider> =
                std::rc::Rc::new(c);
            editor.update(cx, |st, _| {
                let lsp = st.lsp_mut();
                lsp.completion_provider = Some(provider);
                lsp.completion_menu.max_width = px(460.);
            });
        }
        self.tabs.push(WorkspaceTab::Sql(tab));
        self.activate_tab(self.tabs.len() - 1, cx);
        editor.read(cx).focus_handle(cx).focus(window, cx);
        if starter {
            editor.update(cx, |e, cx| e.select_all(window, cx));
        }
        cx.notify();
    }

    /// Execute the active SQL tab: whole buffer, or selection when non-empty.
    /// Run SQL in a query tab: a selection always
    /// runs as-is; otherwise `Current` runs the statement under the cursor
    /// and `All` the whole editor. Each SELECT becomes its own result tab.
    pub fn run_sql_in_tab(
        &mut self,
        ix: usize,
        scope: crate::sql::RunScope,
        cx: &mut Context<Self>,
    ) {
        use crate::sql::{QueryOutput, ResultSet};
        let Some(WorkspaceTab::Sql(tab)) = self.tabs.get(ix) else {
            return;
        };
        let Some(pool) = self.pool.clone() else {
            return;
        };
        let sql = Self::scope_sql(tab, scope, cx);
        if sql.trim().is_empty() {
            return;
        }
        let result_state = tab.result.clone();
        // A completion menu left open over the editor would cover the run.
        tab.editor.update(cx, |e, cx| e.dismiss_lsp_overlays(cx));
        if let Some(WorkspaceTab::Sql(tab)) = self.tabs.get_mut(ix) {
            tab.running = true;
            tab.output = QueryOutput::running();
            tab.last_sql = Some(sql.clone());
        }
        cx.notify();
        let (hist_conn, hist_db) = self
            .active_conn
            .as_ref()
            .map(|(c, _)| (c.id.clone(), c.database.clone()))
            .unwrap_or_default();
        let run_schema = self.current_schema.clone();
        let task = cx.spawn(async move |_weak, cx: &mut AsyncApp| {
            let t0 = std::time::Instant::now();
            // Off the UI thread: splitting the script, converting rows and
            // copying a large result would freeze the window.
            let (sets, active, output, shown) = cx
                .background_executor()
                .spawn(async move {
                    let statements = db::split_statements(&sql);
                    // Every statement the user runs lands in History.
                    let hist = |stmt: &str, started: std::time::Instant, ok: bool| {
                        crate::console::add_history(crate::console::HistoryItem {
                            at: chrono::Local::now(),
                            sql: stmt.trim().to_string(),
                            connection: hist_conn.clone(),
                            database: hist_db.clone(),
                            ms: started.elapsed().as_millis(),
                            ok,
                        })
                    };
                    let mut sets: Vec<ResultSet> = Vec::new();
                    // Per-statement log for scripts ("UPDATE … 3 rows affected").
                    let mut log: Vec<String> = Vec::new();
                    let mut error: Option<QueryOutput> = None;
                    for stmt in &statements {
                        let started = std::time::Instant::now();
                        match db::classify_statement(stmt) {
                            db::StmtKind::Query => {
                                let rows = match db::run_query_rows(
                                    &pool,
                                    stmt,
                                    crate::sql::QUERY_ROW_LIMIT + 1,
                                )
                                .await
                                {
                                    Ok(rows) => {
                                        hist(stmt, started, true);
                                        rows
                                    }
                                    Err(e) => {
                                        hist(stmt, started, false);
                                        error = Some(error_output(e, t0));
                                        break;
                                    }
                                };
                                let truncated = rows.len() as i64 > crate::sql::QUERY_ROW_LIMIT;
                                let mut rows = rows;
                                rows.truncate(crate::sql::QUERY_ROW_LIMIT as usize);
                                let columns = if rows.is_empty() {
                                    match db::run_query_columns(&pool, stmt).await {
                                        Ok(names) => names
                                            .into_iter()
                                            .map(|name| crate::sql::QCol { name, right: false })
                                            .collect(),
                                        Err(e) => {
                                            error = Some(error_output(e, t0));
                                            break;
                                        }
                                    }
                                } else {
                                    crate::sql::infer_columns(&rows)
                                };
                                let n = rows.len();
                                let mut output = QueryOutput {
                                    columns,
                                    rows: crate::sql::rows_to_vec(rows),
                                    truncated,
                                    message: Some(if truncated {
                                        format!(
                                            "{} (truncated at {})",
                                            crate::sql::n_rows(n),
                                            crate::sql::QUERY_ROW_LIMIT
                                        )
                                    } else {
                                        crate::sql::n_rows(n)
                                    }),
                                    error: None,
                                    ms: started.elapsed().as_millis(),
                                    edit_note: None,
                                };
                                // Editable result? (one base table with its primary key selected)
                                let names: Vec<String> =
                                    output.columns.iter().map(|c| c.name.clone()).collect();
                                let source =
                                    match db::result_edit_source(&pool, stmt, &run_schema, names)
                                        .await
                                    {
                                        Ok(Ok(src)) => Some(src),
                                        Ok(Err(reason)) => {
                                            output.edit_note = Some(reason);
                                            None
                                        }
                                        Err(_) => None,
                                    };
                                log.push(format!(
                                    "{} — {}",
                                    first_line(stmt),
                                    crate::sql::n_rows(n)
                                ));
                                sets.push(ResultSet { output, source });
                            }
                            db::StmtKind::Mutation | db::StmtKind::Other => {
                                match db::run_exec(&pool, stmt).await {
                                    Ok(affected) => {
                                        hist(stmt, started, true);
                                        log.push(format!(
                                            "{} — {} affected",
                                            first_line(stmt),
                                            crate::sql::n_rows(affected as usize)
                                        ))
                                    }
                                    Err(e) => {
                                        hist(stmt, started, false);
                                        error = Some(error_output(e, t0));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    let ms = t0.elapsed().as_millis();
                    // Shown in the pane: the error, else the last result set, else the
                    // statement log (a script with no SELECT).
                    let active = sets.len().saturating_sub(1);
                    let output = match (error, sets.last()) {
                        (Some(mut e), _) => {
                            if !log.is_empty() {
                                let done = log.join("\n");
                                e.error = e.error.map(|msg| {
                                    format!("{msg}\n\nCompleted before the error:\n{done}")
                                });
                            }
                            e
                        }
                        (None, Some(set)) => set.output.clone(),
                        (None, None) => QueryOutput {
                            columns: Vec::new(),
                            rows: Vec::new(),
                            truncated: false,
                            message: Some(if log.len() == 1 {
                                log[0].split(" — ").last().unwrap_or_default().to_string()
                            } else {
                                log.join("\n")
                            }),
                            error: None,
                            ms,
                            edit_note: None,
                        },
                    };
                    let shown = if output.error.is_none() {
                        sets.get(active).cloned()
                    } else {
                        None
                    };
                    (sets, active, output, shown)
                })
                .await;
            result_state.update(cx, |state, cx| {
                let (cols, rows, source) = match shown {
                    Some(set) => (set.output.columns, set.output.rows, set.source),
                    None => (Vec::new(), Vec::new(), None),
                };
                state.delegate_mut().set_result(cols, rows, source);
                // Query columns also arrive after construction; rebuild layout.
                state.refresh(cx);
                cx.notify();
            });
            cx.update(|cx| {
                let view = cx.global::<ThumbiHandle>().0.clone();
                view.update(cx, |this: &mut ThumbiApp, cx| {
                    if let Some(WorkspaceTab::Sql(tab)) = this.tabs.get_mut(ix) {
                        tab.running = false;
                        tab.run_started = None;
                        tab.active_result = active;
                        // The last run's rows (up to 100k per set) are freed
                        // off the UI thread too.
                        let old = (
                            std::mem::replace(&mut tab.output, output),
                            std::mem::replace(&mut tab.results, sets),
                        );
                        cx.background_executor()
                            .spawn(async move { drop(old) })
                            .detach();
                    }
                    cx.notify();
                });
            });
        });
        // Kept on the tab so ⌘. can drop it; a second task redraws the
        // seconds counter while it runs.
        if let Some(WorkspaceTab::Sql(tab)) = self.tabs.get_mut(ix) {
            tab.run = Some(task);
            tab.run_started = Some(std::time::Instant::now());
        }
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let running = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    let on = matches!(this.tabs.get(ix), Some(WorkspaceTab::Sql(t)) if t.running);
                    if on {
                        cx.notify();
                    }
                    on
                });
                if running.ok() != Some(true) {
                    break;
                }
            }
        })
        .detach();

        fn first_line(stmt: &str) -> String {
            let line = stmt.trim().lines().next().unwrap_or_default();
            if line.chars().count() > 60 {
                format!("{}…", line.chars().take(60).collect::<String>())
            } else {
                line.to_string()
            }
        }

        fn error_output(e: String, t0: std::time::Instant) -> crate::sql::QueryOutput {
            crate::sql::QueryOutput {
                columns: Vec::new(),
                rows: Vec::new(),
                truncated: false,
                message: None,
                edit_note: None,
                error: Some(e),
                ms: t0.elapsed().as_millis(),
            }
        }
    }

    /// The SQL a run executes: a selection always wins; otherwise the
    /// statement under the cursor (Current), the editor (All) or the last run.
    fn scope_sql(tab: &crate::sql::SqlTab, scope: crate::sql::RunScope, cx: &App) -> String {
        use crate::sql::RunScope;
        let editor = tab.editor.read(cx);
        let full = editor.text().to_string();
        let selected = editor.selected_text().to_string();
        let cursor = editor.cursor();
        match scope {
            RunScope::Last => tab.last_sql.clone().unwrap_or(full),
            _ if !selected.trim().is_empty() => selected,
            RunScope::All => full,
            RunScope::Current => db::statement_at(&full, cursor).unwrap_or_default(),
        }
    }

    /// ⌘↵ / ⇧⌘↵. Also bound in the "Input" context (see bind_keys), so
    /// ignore them while the palette owns the keyboard. Safe mode asks
    /// before dangerous statements.
    /// ⌃Space in the SQL editor: ask the language server for completions at
    /// the cursor and open the menu over the word being typed.
    fn show_completions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::input::CompletionProvider as _;
        let Some(WorkspaceTab::Sql(tab)) = self.active_tab.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let (Some(doc), editor) = (tab.doc.clone(), tab.editor.clone()) else {
            return;
        };
        let (rope, offset) = {
            let st = editor.read(cx);
            (st.text().clone(), st.cursor())
        };
        let full = rope.to_string();
        let prefix = crate::lsp::word_prefix(&full, offset);
        let start = offset.saturating_sub(prefix.len());
        let context = lsp_types::CompletionContext {
            trigger_kind: lsp_types::CompletionTriggerKind::INVOKED,
            trigger_character: None,
        };
        let task = doc.completions(&rope, offset, context, window, cx);
        cx.spawn(async move |_, cx: &mut AsyncApp| {
            let items = match task.await {
                Ok(lsp_types::CompletionResponse::Array(items)) => items,
                Ok(lsp_types::CompletionResponse::List(list)) => list.items,
                Err(_) => return,
            };
            editor.update(cx, |st, cx| {
                st.present_completion_items(start, prefix, items, cx)
            });
        })
        .detach();
    }

    fn run_action(
        &mut self,
        scope: crate::sql::RunScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.is_some() {
            return;
        }
        let Some(ix) = self.active_tab else { return };
        let Some(WorkspaceTab::Sql(tab)) = self.tabs.get(ix) else {
            return;
        };
        let sql = Self::scope_sql(tab, scope, cx);
        let prefs = crate::settings::get();
        let stmts = db::split_statements(&sql);
        let risky: Vec<&String> = stmts
            .iter()
            .filter(|s| prefs.confirm_destructive && db::is_destructive(s))
            .collect();
        // "Confirm Before Saving" also covers writes run from the editor.
        let writes: Vec<&String> = stmts
            .iter()
            .filter(|s| prefs.confirm_save && db::is_write(s))
            .collect();
        let (level, title, shown) = if !risky.is_empty() {
            (PromptLevel::Warning, "Run a dangerous statement?", risky)
        } else if !writes.is_empty() {
            let title = if writes.len() == 1 {
                "Run a statement that writes to the database?"
            } else {
                "Run statements that write to the database?"
            };
            (PromptLevel::Info, title, writes)
        } else {
            self.run_sql_in_tab(ix, scope, cx);
            return;
        };
        const MAX_SHOWN: usize = 8;
        let mut detail = shown
            .iter()
            .take(MAX_SHOWN)
            .map(|s| s.trim().lines().next().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if shown.len() > MAX_SHOWN {
            detail.push_str(&format!("\n… and {} more", shown.len() - MAX_SHOWN));
        }
        let answer = crate::dialog_keys::confirm(
            window,
            level,
            title,
            Some(&format!("{detail}\n\n(Safe mode — Settings ▸ Safe Mode)")),
            "Run",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if answer.await {
                let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    this.run_sql_in_tab(ix, scope, cx)
                });
            }
        })
        .detach();
    }

    /// SQL result footer "Export…": the rows on screen, any format.
    pub(crate) fn export_result(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active_tab else { return };
        let Some(WorkspaceTab::Sql(tab)) = self.tabs.get(ix) else {
            return;
        };
        let columns = tab.output.columns.iter().map(|c| c.name.clone()).collect();
        let source = crate::export::Source::Result {
            title: format!("{}-result-{}", tab.title, tab.active_result + 1),
            columns,
            rows: tab.output.rows.clone(),
        };
        crate::export::ExportWindow::open(self.pool.clone(), source, cx);
    }

    /// Show another result set of the last run in the grid.
    fn show_result(&mut self, ix: usize, which: usize, cx: &mut Context<Self>) {
        let Some(WorkspaceTab::Sql(tab)) = self.tabs.get_mut(ix) else {
            return;
        };
        let Some(set) = tab.results.get(which).cloned() else {
            return;
        };
        tab.active_result = which;
        tab.output = set.output.clone();
        tab.result.update(cx, |state, cx| {
            state
                .delegate_mut()
                .set_result(set.output.columns, set.output.rows, set.source);
            state.refresh(cx);
            cx.notify();
        });
        cx.notify();
    }

    fn render_sql_tab(&self, tab: &crate::sql::SqlTab, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let err_red = cx.theme().red;

        // Result pane: error | message | grid.
        let result_pane: AnyElement = if let Some(err) = tab.output.error.clone() {
            let sql = tab
                .last_sql
                .clone()
                .unwrap_or_else(|| tab.editor.read(cx).text().to_string());
            let err_c = err.clone();
            // A card that says plainly the query failed, with the server's
            // own words under it.
            div()
                .id("sql-error-pane")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(
                    div()
                        .max_w(px(720.))
                        .rounded(crate::theme::RADIUS_LG)
                        .border_1()
                        .border_color(err_red.opacity(0.35))
                        .bg(err_red.opacity(0.06))
                        .p_3()
                        .flex()
                        .items_start()
                        .gap_3()
                        .font_family(crate::settings::ui_font())
                        .child(
                            div()
                                .size(px(28.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(crate::theme::RADIUS_MD)
                                .bg(err_red.opacity(0.14))
                                .child(
                                    Icon::new(IconName::CircleX)
                                        .size(px(15.))
                                        .text_color(err_red),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap_1()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("The query failed"),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .text_size(px(12.))
                                        .font_family(crate::settings::table_font())
                                        .text_color(foreground.opacity(0.85))
                                        .child(err),
                                )
                                .child(div().text_caption().text_color(muted).child(
                                    crate::kbd::rich_colored(
                                        "Fix the query, then press [cmd-enter] to run it again.",
                                        muted,
                                    ),
                                ))
                                .child(
                                    div().pt_1().child(
                                        Button::new("sql-error-ai")
                                            .small()
                                            .icon(IconName::Sparkles)
                                            .label("Ask AI to Fix")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.send_to_chat(
                                                    "Failed query",
                                                    sql.clone(),
                                                    "sql",
                                                    window,
                                                    cx,
                                                );
                                                this.send_to_chat(
                                                    "Error",
                                                    err_c.clone(),
                                                    "text",
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                                ),
                        ),
                )
                .into_any_element()
        } else if tab.output.rows.is_empty() {
            // Three different moments, each with its own icon and words:
            // nothing run yet, running, and finished without rows.
            let accent = cx.theme().accent;
            let green = cx.theme().green;
            let never_run = tab.last_sql.is_none() && !tab.running;
            let (icon, tint, title, sub) = match (tab.running, tab.run_started) {
                (true, started) => (
                    IconName::LoaderCircle,
                    accent,
                    "Running…".to_string(),
                    format!(
                        "{} s so far  ·  [cmd-.] stops it",
                        started.map(|t0| t0.elapsed().as_secs()).unwrap_or_default()
                    ),
                ),
                _ if never_run => (
                    IconName::Play,
                    accent,
                    "No results yet".to_string(),
                    "[cmd-enter] runs the statement at the cursor  ·  [cmd-shift-enter] runs them all"
                        .to_string(),
                ),
                _ => {
                    let mut extra = format!("Finished in {} ms", tab.output.ms);
                    if tab.output.truncated {
                        extra.push_str(" · truncated");
                    }
                    (
                        IconName::CircleCheck,
                        green,
                        tab.output
                            .message
                            .clone()
                            .unwrap_or_else(|| format!("No {}", self.words().rows)),
                        extra,
                    )
                }
            };
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .flex_col()
                .gap_1()
                .font_family(crate::settings::ui_font())
                .child(
                    div()
                        .size(px(36.))
                        .mb_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::theme::RADIUS_LG)
                        .bg(tint.opacity(0.16))
                        .child(Icon::new(icon).size(px(18.)).text_color(foreground)),
                )
                .child(
                    div()
                        .max_w(px(560.))
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .children(title.lines().map(|l| div().child(l.to_string()))),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(muted)
                        .child(crate::kbd::rich_colored(&sub, muted)),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .child(crate::sql::result_element(&tab.result)),
                )
                .child(
                    div()
                        .h(px(crate::settings::bar_h()))
                        .flex()
                        .items_center()
                        .px_3()
                        .gap_2()
                        .border_t_1()
                        .border_color(border)
                        .when(tab.results.len() > 1, |bar| {
                            // one tab per SELECT of a script.
                            let tabs = tab.results.iter().enumerate().map(|(i, _)| {
                                let active = i == tab.active_result;
                                div()
                                    .id(SharedString::from(format!("result-tab-{i}")))
                                    .px_2()
                                    .h(px(crate::settings::row_h() - 4.))
                                    .flex()
                                    .items_center()
                                    .rounded(crate::theme::RADIUS_SM)
                                    .text_caption()
                                    .font_family(crate::settings::ui_font())
                                    .text_color(if active { foreground } else { muted })
                                    .when(active, |t| t.bg(muted.opacity(0.18)))
                                    .hover(|t| t.bg(muted.opacity(0.1)))
                                    .child(format!("Result {}", i + 1))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(ix) = this.active_tab {
                                            this.show_result(ix, i, cx);
                                        }
                                    }))
                            });
                            bar.child(div().flex().items_center().gap_0p5().children(tabs))
                                .child(div().w(px(1.)).h(px(14.)).bg(border))
                        })
                        .child(
                            div()
                                .text_caption()
                                .font_family(crate::settings::ui_font())
                                .text_color(foreground)
                                .child({
                                    let n = tab.output.rows.len();
                                    let mut s =
                                        format!("{} · {} ms", crate::sql::n_rows(n), tab.output.ms);
                                    if tab.output.truncated {
                                        s.push_str(&format!(
                                            " · only the first {} shown",
                                            crate::sql::QUERY_ROW_LIMIT
                                        ));
                                    }
                                    s
                                }),
                        )
                        .child(div().flex_1())
                        .child({
                            // `✎ public.events` (editable) or the read-only
                            // reason, dim; details in the tooltip.
                            let src = tab.result.read(cx).delegate().source.clone();
                            let (icon, text, tip) = match (&src, &tab.output.edit_note) {
                                (Some(src), _) => (
                                    Some(IconName::Pencil),
                                    format!("{}.{}", src.schema, src.table),
                                    format!(
                                        "Editable: double-click a cell, then {} to save",
                                        if cfg!(target_os = "macos") {
                                            "⌘S"
                                        } else {
                                            "Ctrl+S"
                                        }
                                    ),
                                ),
                                (None, Some(note)) => {
                                    (Some(IconName::Lock), "Read-only".into(), note.clone())
                                }
                                (None, None) => (None, String::new(), String::new()),
                            };
                            div()
                                .id("result-edit-note")
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_1()
                                .text_caption()
                                .font_family(crate::settings::ui_font())
                                .text_color(muted.opacity(0.7))
                                .children(icon.map(|i| Icon::new(i).size(px(11.))))
                                .child(text)
                                .when(!tip.is_empty(), |this| {
                                    this.tooltip(move |w, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                            .build(w, cx)
                                    })
                                })
                        })
                        .child(div().w(px(1.)).h(px(14.)).mx_1().bg(border))
                        .child(
                            Button::new("result-export")
                                .xsmall()
                                .px_2()
                                .gap_1p5()
                                .icon(Icon::new(IconName::Download).size(px(12.)))
                                .label("Export")
                                .on_click(cx.listener(|this, _, _, cx| this.export_result(cx))),
                        ),
                )
                .into_any_element()
        };

        // SIMPLIFIED (BUG-11): plain fixed split instead of v_resizable.
        // The resizable panels ignored size(220)+flex_none (editor panel came
        // out ~390px and pushed results + status bar off-screen), and splitter
        // drags behaved erratically. Fixed 220px editor until the framework
        // interaction is understood; drag-resize is a follow-up.
        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(tab.view_draft.clone(), |this, input| {
                this.child(Self::draft_name_bar(
                    "View name",
                    &input,
                    "[cmd-s] creates the view",
                    cx,
                ))
            })
            .child(
                div()
                    .map(|d| if self.results_hidden { d.flex_1() } else { d.h(px(tab.editor_h)) })
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .child(
                                // No own border / radius: the pane's single
                                // divider below separates it from the run bar.
                                gpui_kit::component::input::Editor::new(&tab.editor)
                                    .bordered(false)
                                    .h_full(),
                            ),
                    )
                    // Drag handle: resize the editor / results split.
                    .child(
                        div()
                            .id("sql-split")
                            .h(px(5.))
                            .w_full()
                            .flex_none()
                            .cursor_row_resize()
                            .hover(|this| this.bg(cx.theme().accent.opacity(0.35)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                                    if let Some(WorkspaceTab::Sql(t)) =
                                        this.active_tab.and_then(|ix| this.tabs.get(ix))
                                    {
                                        this.split_drag =
                                            Some((f32::from(e.position.y), t.editor_h));
                                        cx.stop_propagation();
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .h(px(crate::settings::bar_h() + 10.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_3()
                            .border_t_1()
                            .border_color(border)
                            .child(
                                div()
                                    .text_caption()
                                    .font_family(crate::settings::ui_font())
                                    .text_color(muted)
                                    .child(crate::kbd::rich_colored(
                                        "[cmd-enter] Run  ·  [cmd-shift-enter] Run All",
                                        muted,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("run-sql-all")
                                            .label("Run All")
                                            .small()
                                            .tooltip("Run every statement in this tab, or the selection (⇧⌘↩)")
                                            .disabled(tab.running)
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.run_action(crate::sql::RunScope::All, w, cx)
                                            })),
                                    )
                                    // While a query runs this is the way out.
                                    .child(if tab.running {
                                        Button::new("stop-sql")
                                            .label("Stop")
                                            .small()
                                            .danger()
                                            .tooltip("Stop the running query (⌘.)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.stop_query(cx)
                                            }))
                                    } else {
                                        Button::new("run-sql")
                                            .label("Run")
                                            .icon(IconName::Play)
                                            .small()
                                            // The one thing this bar is
                                            // for, so the one filled button.
                                            .primary()
                                            .tooltip("Run the statement at the cursor, or the selection (⌘↩)")
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.run_action(
                                                    crate::sql::RunScope::Current,
                                                    w,
                                                    cx,
                                                )
                                            }))
                                    }),
                            ),
                    ),
            )
            .when(!self.results_hidden, |this| {
                this.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(result_pane),
                )
            })
    }

    // ---------- palette + actions ----------

    pub fn open_palette(&mut self, mode: PaletteMode, window: &mut Window, cx: &mut Context<Self>) {
        // Runs must parallel the rendered command items — build and store together.
        if mode == PaletteMode::Commands {
            let (_, runs) = crate::palette::command_rows(self);
            self.palette_runs = runs;
        } else {
            self.palette_runs.clear();
        }
        let overlay = PaletteOverlay::open(mode, window, cx);
        self.palette = Some(overlay);
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.palette_runs.clear();
        // Hand focus back to the app so keys keep working.
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// State the command palette builds its dynamic rows from.
    pub fn palette_context(&self) -> crate::palette::PaletteContext {
        crate::palette::PaletteContext {
            connected: self.screen == AppScreen::Workspace,
            saved: self.connection_labels(),
            active_connection: self.active_name.clone(),
            databases: self.databases.clone(),
            current_database: self.current_database(),
            schemas: self.schemas.clone(),
            current_schema: self.current_schema.clone(),
            focus_object: self
                .active_tab
                .and_then(|ix| match self.tabs.get(ix) {
                    Some(WorkspaceTab::Grid(g)) => {
                        Some((g.table.kind.clone(), g.table.name.clone()))
                    }
                    _ => None,
                })
                .or_else(|| self.selected_object.clone()),
            sql_tab_active: matches!(
                self.active_tab.and_then(|ix| self.tabs.get(ix)),
                Some(WorkspaceTab::Sql(_))
            ),
        }
    }

    pub fn palette_switch_connection(&mut self, ix: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.screen == AppScreen::Workspace {
            self.switch_connection_guarded(ix, w, cx);
        } else {
            self.on_pick_saved(ix, true, w, cx);
        }
    }

    /// Confirm handler for the overlay (called via the ThumbiHandle global).
    pub fn palette_confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Picking closes the palette: hand focus back to the app first, or
        // the dropped palette input takes it along and no shortcut matches.
        self.focus.focus(window, cx);
        let mode = self.palette.as_ref().map(|p| p.mode);
        match mode {
            Some(PaletteMode::Commands) => {
                if let Some(run) = self.palette_runs.get(row) {
                    let run = run.clone();
                    self.palette = None;
                    self.palette_runs.clear();
                    run(self, window, cx);
                }
            }
            Some(PaletteMode::Tabs) => {
                self.palette = None;
                self.activate_tab(row, cx);
            }
            Some(PaletteMode::Databases) => {
                let name = self
                    .palette
                    .as_ref()
                    .and_then(|p| p.names.get(row))
                    .cloned();
                self.palette = None;
                if let Some(name) = name {
                    self.switch_database_guarded(name, window, cx);
                }
            }
            Some(PaletteMode::Connections) => {
                let name = self
                    .palette
                    .as_ref()
                    .and_then(|p| p.names.get(row))
                    .cloned();
                self.palette = None;
                if let Some(ix) =
                    name.and_then(|n| self.connection_labels().iter().position(|l| *l == n))
                {
                    self.switch_connection_guarded(ix, window, cx);
                }
            }
            Some(PaletteMode::Tables) => {
                if let Some(table) = self
                    .palette
                    .as_ref()
                    .and_then(|p| p.table_rows.get(row))
                    .cloned()
                {
                    self.palette = None;
                    self.open_table_ref(table, window, cx);
                }
            }
            None => {}
        }
        cx.notify();
    }

    // Palette run functions (must match `RunFn`).
    pub fn run_new_connection(_this: &mut ThumbiApp, _w: &mut Window, cx: &mut Context<ThumbiApp>) {
        crate::dialog::ConnDialog::open(cx);
    }
    /// A toast in the bottom-right corner (shown on the next frame).
    pub(crate) fn toast(&mut self, ok: bool, msg: impl Into<String>) {
        self.toasts.push((Some(ok), msg.into()));
    }
    /// Neutral toast ("Nothing to undo.").
    pub(crate) fn toast_info(&mut self, msg: impl Into<String>) {
        self.toasts.push((None, msg.into()));
    }

    pub fn run_quick_connect(this: &mut ThumbiApp, w: &mut Window, cx: &mut Context<ThumbiApp>) {
        if let Some(conn) = this.form.saved.first().cloned() {
            this.form.selected = Some(0);
            this.form.load(&conn, w, cx);
            this.connect_now(w, cx);
        } else {
            this.form.notice = Some((false, "No saved connections.".to_string()));
            cx.notify();
        }
    }
    /// The window's close button (and ⌘W with no tab left). Thumbi has one
    /// window, so closing it outright would take everything away: it steps
    /// back instead, one level at a time: a page over the home screen
    /// closes, a connection is left (asking first when unsaved changes or
    /// queries would go), and only on the home screen does the window
    /// close. The app stays in the Dock; clicking it brings the window back.
    /// Returns whether the window may close now.
    pub fn on_close_request(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.installed.shown() {
            self.close_installed(cx);
            return false;
        }
        if self.servers.shown() {
            self.close_servers_page(cx);
            return false;
        }
        if self.screen != AppScreen::Connection {
            self.disconnect_guarded(window, cx);
            return false;
        }
        if self.collection.is_some() {
            self.close_collection(cx);
            return false;
        }
        true
    }

    /// A failed connect that a password would fix: no saved password, or
    /// the server rejected it.
    fn wants_password(password: &str, err: &str) -> bool {
        let lower = err.to_lowercase();
        password.is_empty() || lower.contains("password") || lower.contains("authentication")
    }

    /// Forget the workspace of the current connection: tabs, split panes,
    /// history, sidebar selection and pending sidebar edits.
    /// Settings ▸ SQL Editor changed: give every open editor the new values.
    fn sync_editor_prefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let p = crate::settings::get();
        let now = (p.editor_line_numbers, p.editor_soft_wrap, p.editor_tab_size);
        if now == self.editor_prefs {
            return;
        }
        self.editor_prefs = now;
        for tab in &self.tabs {
            if let WorkspaceTab::Sql(t) = tab {
                t.editor.update(cx, |e, cx| {
                    e.set_line_number(now.0, window, cx);
                    e.set_soft_wrap(now.1, window, cx);
                    e.set_tab_size(
                        gpui_kit::component::input::TabSize {
                            tab_size: now.2 as usize,
                            hard_tabs: false,
                        },
                        cx,
                    );
                });
            }
        }
    }

    fn reset_workspace(&mut self) {
        self.tabs.clear();
        self.split = None;
        self.split_focus = 0;
        self.nav_back.clear();
        self.nav_fwd.clear();
        self.active_tab = None;
        self.selected_object = None;
        self.pending_drops.clear();
        self.pending_renames.clear();
        self.row_panel.detail = None;
        // The old connection's sidebar and crumbs go too: the sidebar shows
        // its loading state until the new lists arrive, instead of the old
        // tables under the new name.
        self.objects = ObjectTree::default();
        self.obj_groups.clear();
        self.obj_group_order.clear();
        self.schemas.clear();
        self.databases.clear();
        self.current_schema.clear();
        // The console belongs to the connection it logged.
        crate::console::clear();
    }

    pub fn run_disconnect(this: &mut ThumbiApp, _w: &mut Window, cx: &mut Context<ThumbiApp>) {
        this.pool = None;
        this.tunnel = None;
        this.lsp = None;
        this.lsp_epoch += 1;
        this.completer = None;
        this.active_conn = None;
        this.server = None;
        this.cluster = None;
        this.storage = None;
        db::forget_last_connection();
        this.databases.clear();
        // Drop open tabs too, or the status bar keeps showing the last tab's
        // row count on the welcome screen.
        this.reset_workspace();
        this.active_name.clear();
        this.active_id.clear();
        this.server_label = None;
        this.screen = AppScreen::Connection;
        this.status_line = "Not connected".to_string();
        // The "Connecting to …" / error notice belongs to the last attempt;
        // back on the welcome screen it would read as still in progress.
        this.form.notice = None;
        this.form.busy = false;
        this.conn_manager = false;
        cx.notify();
    }

    /// A profile opened (welcome list, dialog, switcher): enter its workspace.
    pub fn opened_with(
        &mut self,
        opened: db::Opened,
        conn: &SavedConnection,
        password: &str,
        cx: &mut Context<Self>,
    ) {
        match opened {
            db::Opened::Database(connected) => self.connected_with(connected, conn, password, cx),
            db::Opened::Server(session) => self.server_opened(session, conn, cx),
            db::Opened::Cluster(cluster) => self.cluster_opened(cluster, conn, cx),
            db::Opened::Storage(store) => {
                self.leave_database(conn);
                self.server_label = Some(format!("S3 · {}", conn.name));
                self.server = None;
                self.cluster = None;
                self.storage =
                    Some(cx.new(|cx| crate::s3::view::StoreView::new(store, conn.clone(), cx)));
                self.screen = AppScreen::Server;
                cx.notify();
            }
        }
    }

    /// Signed in to a Kubernetes cluster: leave any database and show its
    /// command workspace.
    fn cluster_opened(
        &mut self,
        cluster: std::sync::Arc<crate::kube::Cluster>,
        conn: &SavedConnection,
        cx: &mut Context<Self>,
    ) {
        self.leave_database(conn);
        self.server_label = Some(format!("Kubernetes · {}", conn.name));
        self.server = None;
        self.storage = None;
        self.cluster = Some(cx.new(|cx| crate::kube::view::ClusterView::new(cluster, cx)));
        self.screen = AppScreen::Server;
        cx.notify();
    }

    /// Before showing a server or a cluster: drop what belongs to a database
    /// and make `conn` the open connection.
    fn leave_database(&mut self, conn: &SavedConnection) {
        self.pool = None;
        self.tunnel = None;
        self.lsp = None;
        self.lsp_epoch += 1;
        self.completer = None;
        self.databases.clear();
        self.reset_workspace();
        self.clear_conn_search = true;
        self.conn_manager = false;
        db::remember_last_connection(conn);
        self.touch_last_used(&conn.id);
        // (No password kept: the one session is shared.)
        self.active_conn = Some((conn.clone(), String::new()));
        self.set_active(conn);
        self.status_line.clear();
        self.form.notice = None;
    }

    /// Signed in to an SSH server: leave any database and show its terminals.
    fn server_opened(
        &mut self,
        session: std::sync::Arc<crate::ssh::Session>,
        conn: &SavedConnection,
        cx: &mut Context<Self>,
    ) {
        self.leave_database(conn);
        self.server_label = Some(format!("SSH · {} @ {}", conn.name, conn.endpoint()));
        self.cluster = None;
        self.storage = None;
        let conn = conn.clone();
        self.server = Some(cx.new(|cx| crate::server::ServerView::new(conn, session, cx)));
        self.screen = AppScreen::Server;
        cx.notify();
    }

    /// Called by the connection dialog on success: install the pool and enter.
    pub fn connected_with(
        &mut self,
        connected: db::Connected,
        conn: &SavedConnection,
        password: &str,
        cx: &mut Context<Self>,
    ) {
        self.server = None;
        self.cluster = None;
        self.storage = None;
        self.clear_conn_search = true;
        self.active_conn_folded = false;
        // Another connection (or database): the old tabs, split, selection
        // and pending edits belong to the old one.
        let same = self
            .active_conn
            .as_ref()
            .is_some_and(|(c, _)| c.id == conn.id && c.database == conn.database);
        if !same {
            self.reset_workspace();
        }
        self.conn_manager = false;
        let db::Connected {
            pool,
            tunnel,
            host: reach_host,
            port: reach_port,
        } = connected;
        self.tunnel = tunnel;
        db::set_engine(pool.engine());
        db::remember_last_connection(conn);
        self.touch_last_used(&conn.id);
        self.completer = Some({
            let schema = pool.driver().default_schema().unwrap_or_default();
            crate::complete::SchemaCompletion::new(pool.clone(), schema)
        });
        self.start_language_server(conn, &reach_host, reach_port, password, cx);
        self.reach = Some((reach_host.clone(), reach_port));
        self.active_conn = Some((conn.clone(), password.to_string()));
        let list_pool = pool.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let dbs = db::fetch_databases(&list_pool).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.databases = dbs.unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
        self.pool = Some(pool);
        self.set_active(conn);
        // Connections tree: show the new connection by unfolding its group.
        if let Some(folder) = conn.folder.as_deref()
            && crate::settings::group_collapsed(folder)
        {
            crate::settings::toggle_group_collapsed(cx, folder);
        }
        self.server_label = Some(format!(
            "{} · {} @ {}",
            conn.engine.label(),
            conn.name,
            conn.endpoint()
        ));
        self.status_line.clear();
        self.screen = AppScreen::Workspace;
        self.load_sidebar_after_connect(cx);
        cx.notify();
    }

    /// Whether the connected engine has a feature; tells the user when not.
    fn supports(
        &mut self,
        what: &str,
        has: fn(crate::engine::Caps) -> bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pool) = &self.pool else {
            // Nothing to act on: say so instead of doing nothing.
            self.toast_info("Connect to a database first");
            cx.notify();
            return false;
        };
        if has(pool.caps()) {
            return true;
        }
        let msg = format!("{what} isn't available for {}.", pool.engine().label());
        self.toast_info(msg);
        cx.notify();
        false
    }

    /// Database select box: reconnect with the same profile to another
    /// database (tabs belong to the old database and are closed).
    pub fn switch_database(&mut self, name: String, _window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, password)) = self.active_conn.clone() else {
            return;
        };
        if conn.database == name {
            return;
        }
        let mut conn = conn;
        conn.database = name.clone();
        self.status_line = format!("Connecting to {name}…");
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = db::connect(conn.clone(), password.clone(), None).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                match result {
                    Ok(c) => {
                        this.reset_workspace();
                        this.connected_with(c, &conn, &password, cx);
                    }
                    Err(e) => {
                        this.status_line.clear();
                        this.toast(false, format!("Can't open {name}: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Launch: reopen the last connection straight away (password from the
    /// Keychain, read off the UI thread). Falls back to the welcome screen.
    pub fn auto_connect(&mut self, cx: &mut Context<Self>) {
        if !crate::settings::get().reopen_last {
            return;
        }
        let Some(conn) = db::last_connection() else {
            return;
        };
        self.form.notice = Some((true, format!("Reconnecting to {}…", conn.name)));
        self.form.busy = true;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let id = conn.id.clone();
            let password = cx
                .background_executor()
                .spawn(async move { db::load_password(&id) })
                .await;
            let pw = password.unwrap_or_default();
            let result = db::open(conn.clone(), pw.clone(), None)
                .await
                .map(|c| (c, pw));
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.form.busy = false;
                match result {
                    Ok((c, pw)) => {
                        this.form.notice = None;
                        this.opened_with(c, &conn, &pw, cx);
                    }
                    Err(e) => {
                        // Render turns the error notice into a toast.
                        this.form.notice = Some((
                            false,
                            format!("{}: {}", conn.name, crate::hints::explain(&e)),
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The open connection is `conn`: its id, and its name with its
    /// workspace for the title bar.
    fn set_active(&mut self, conn: &SavedConnection) {
        self.active_id = conn.id.clone();
        self.active_name = crate::workspaces::qualified_name(&self.workspaces, conn);
    }

    /// Every saved connection's name for lists that mix workspaces (the
    /// switcher, the command palette): "Shop › Database".
    pub(crate) fn connection_labels(&self) -> Vec<String> {
        self.form
            .saved
            .iter()
            .map(|c| crate::workspaces::qualified_name(&self.workspaces, c))
            .collect()
    }

    /// Stamp a saved profile as just used ("Recent" is ordered by this).
    fn touch_last_used(&mut self, id: &str) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let mut list = db::load_connections();
        if let Some(c) = list.iter_mut().find(|c| c.id == id) {
            c.last_used = Some(now);
            let _ = db::save_connections(&list);
        }
        self.form.saved = list;
    }

    /// Re-read `connections.json` (after the dialog saved one).
    /// "Migrate from TablePlus…": open the import sheet (review → import).
    pub fn migrate_from_tableplus(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let existing: Vec<String> = self.form.saved.iter().map(|c| c.name.clone()).collect();
        match crate::migrate::plan(&existing) {
            Ok(plan) => {
                let picked = vec![true; plan.connections.len()];
                self.migrate = Some(migrate_sheet::MigrateSheet {
                    plan,
                    picked,
                    phase: migrate_sheet::Phase::Review,
                });
            }
            Err(e) => self.form.notice = Some((false, format!("TablePlus import: {e}"))),
        }
        cx.notify();
    }

    /// "Import from Docker Compose…": pick a compose file (or its folder),
    /// then review its database services in the import sheet.
    pub fn import_docker_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let existing: Vec<(String, Option<String>)> = this
                    .form
                    .saved
                    .iter()
                    .map(|c| (c.name.clone(), c.folder.clone()))
                    .collect();
                match crate::compose::find_file(&path)
                    .and_then(|f| crate::compose::plan(&f, &existing))
                {
                    Ok(plan) if plan.connections.is_empty() => {
                        let why = if plan.skipped.is_empty() {
                            "no database services Thumbi supports".to_string()
                        } else {
                            format!("nothing to import — {}", plan.skipped.join(", "))
                        };
                        this.toast_info(format!("Docker Compose: {why}"));
                    }
                    Ok(plan) => {
                        let picked = vec![true; plan.connections.len()];
                        this.migrate = Some(migrate_sheet::MigrateSheet {
                            plan,
                            picked,
                            phase: migrate_sheet::Phase::Review,
                        });
                    }
                    Err(e) => this.toast(false, format!("Docker Compose: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Servers from ~/.ssh/config": add the hosts it names that aren't
    /// saved yet, in their own group.
    pub fn import_ssh_config(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let home = std::env::var("HOME").map_err(|_| "no home folder".to_string())?;
                    let path = std::path::Path::new(&home).join(".ssh/config");
                    let text = std::fs::read_to_string(&path)
                        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
                    let me = std::env::var("USER").unwrap_or_default();
                    let found = crate::ssh::config::servers(&text, &me);
                    let mut list = db::load_connections();
                    let (mut added, mut skipped) = (0, 0);
                    for conn in found {
                        if list.iter().any(|c| c.name == conn.name) {
                            skipped += 1;
                        } else {
                            list.push(conn);
                            added += 1;
                        }
                    }
                    if added > 0 {
                        db::save_connections(&list).map_err(|e| format!("{e:#}"))?;
                    }
                    Ok::<_, String>((added, skipped))
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                match result {
                    Ok((0, 0)) => this.toast_info("~/.ssh/config names no servers"),
                    Ok((0, skipped)) => this.toast_info(format!(
                        "~/.ssh/config: all {skipped} servers are already saved."
                    )),
                    Ok((added, skipped)) => {
                        this.reload_saved_connections(cx);
                        let also = if skipped > 0 {
                            format!(" ({skipped} already saved)")
                        } else {
                            String::new()
                        };
                        this.toast(
                            true,
                            format!(
                                "Imported {added} {} into “{}”{also}.",
                                if added == 1 { "server" } else { "servers" },
                                crate::ssh::config::GROUP
                            ),
                        );
                    }
                    Err(e) => this.toast(false, format!("SSH config: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reload_saved_connections(&mut self, cx: &mut Context<Self>) {
        self.form.saved = db::load_connections();
        // (A renamed connection was renamed in the workspaces file too.)
        self.workspaces = crate::workspaces::load();
        cx.notify();
    }

    /// Start the connection's SQL language server (postgres-language-server
    /// for Postgres, sqls for the other SQL engines it knows) and route its
    /// diagnostics into the matching SQL tab's editor (kit `DiagnosticSet`).
    /// `host`/`port`: where the server is reachable from here (the SSH
    /// tunnel's local end for SSH profiles). The process starts off the UI
    /// thread; until it's up (or when there's none) the schema `completer`
    /// serves completions, and it gives way once the server is running.
    fn start_language_server(
        &mut self,
        conn: &SavedConnection,
        host: &str,
        port: u16,
        password: &str,
        cx: &mut Context<Self>,
    ) {
        self.lsp = None;
        self.lsp_epoch += 1;
        let epoch = self.lsp_epoch;
        let spec = if conn.engine.caps().lsp {
            crate::lsp::ServerSpec::pgls(&crate::lsp::DbSettings {
                host: host.to_string(),
                port,
                username: conn.user.clone(),
                password: password.to_string(),
                database: conn.database.clone(),
            })
        } else {
            match crate::lsp::sqls_connection(conn, host, port, password) {
                Some(c) => crate::lsp::ServerSpec::sqls(c),
                None => return,
            }
        };
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let started = cx
                .background_executor()
                .spawn(async move { crate::lsp::LspClient::start(spec) })
                .await;
            let mut diagnostics = match started {
                Ok((client, diagnostics)) => {
                    let installed = weak.update(cx, |this: &mut ThumbiApp, _| {
                        // Disconnected or switched since: not wanted any more
                        // (dropping the client stops the process).
                        if this.lsp_epoch != epoch {
                            return false;
                        }
                        this.lsp = Some(client);
                        this.completer = None;
                        true
                    });
                    if !matches!(installed, Ok(true)) {
                        return;
                    }
                    diagnostics
                }
                Err(e) => {
                    log::warn!("SQL language server unavailable: {e:#}");
                    return;
                }
            };
            while let Some((uri, diags)) = diagnostics.recv().await {
                let alive = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    this.apply_diagnostics(&uri, diags, cx)
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_diagnostics(
        &mut self,
        uri: &str,
        diags: Vec<lsp_types::Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        // Unchanged diagnostics (common while typing): nothing to redraw.
        let old = self.problems.iter().find(|(u, _)| u == uri).map(|(_, d)| d);
        if old.map_or(diags.is_empty(), |d| *d == diags) {
            return;
        }
        self.problems.retain(|(u, _)| u != uri);
        if !diags.is_empty() {
            self.problems.push((uri.to_string(), diags.clone()));
        }
        cx.notify();
        for tab in &self.tabs {
            if let WorkspaceTab::Sql(t) = tab
                && t.doc.as_ref().is_some_and(|d| d.uri == uri)
            {
                t.editor.update(cx, |st, cx| {
                    if let Some(set) = st.diagnostics_mut() {
                        set.clear();
                        set.extend(diags.clone());
                    }
                    cx.notify();
                });
            }
        }
    }

    // Action handlers (wired via `.on_action` on the app root).
    fn on_toggle_palette(&mut self, _: &TogglePalette, w: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(w, cx);
        } else {
            self.open_palette(PaletteMode::Commands, w, cx);
        }
    }
    /// ⌘K / ⇧⌘K: pick a database / a saved connection to open.
    pub(super) fn open_name_picker(
        &mut self,
        mode: PaletteMode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.as_ref().is_some_and(|p| p.mode == mode) {
            self.close_palette(w, cx);
            return;
        }
        let names = match mode {
            PaletteMode::Databases => self.databases.clone(),
            PaletteMode::Tabs => self.tabs.iter().map(|t| t.label()).collect(),
            _ => self.connection_labels(),
        };
        self.open_palette(mode, w, cx);
        if let Some(p) = self.palette.as_mut() {
            p.names = names;
            *p.items.borrow_mut() = None;
        }
        cx.notify();
    }

    fn on_quick_open(&mut self, _: &QuickOpenTables, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .palette
            .as_ref()
            .is_some_and(|p| p.mode == PaletteMode::Tables)
        {
            self.close_palette(w, cx);
            return;
        }
        self.open_palette(PaletteMode::Tables, w, cx);
        if let Some(p) = self.palette.as_mut() {
            p.table_rows = self.tables.clone();
            *p.items.borrow_mut() = None;
        }
        cx.notify();
    }
    fn on_close_overlay(&mut self, _: &CloseOverlay, w: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(w, cx);
        } else if self.preview.is_some() {
            self.preview = None;
            cx.notify();
        } else if self.processes.is_some() {
            self.processes = None;
            cx.notify();
        } else if self.audit_list.is_some() {
            self.audit_list = None;
        } else if self.db_search.is_some() {
            self.db_search = None;
            cx.notify();
        } else if self.users.is_some() {
            self.users = None;
            cx.notify();
        } else if self.ws_new.is_some() {
            self.ws_new = None;
            cx.notify();
        } else if self.installed.shown() {
            self.close_installed(cx);
        } else if self.servers.shown() {
            self.close_servers_page(cx);
        } else if self.conn_manager {
            self.conn_manager = false;
            cx.notify();
        } else if self.migrate.as_ref().is_some_and(|m| !m.importing()) {
            self.migrate = None;
            cx.notify();
        } else if self.filter.read(cx).focus_handle(cx).is_focused(w) {
            self.close_sidebar_filter(w, cx);
        } else if self.step_back_from_review(w, cx) || self.close_card(cx) {
        } else if self.cancel_editors(cx) {
            // The editor held focus; without this ⌘S etc. go nowhere.
            self.focus_active_table(w, cx);
        }
    }
    fn on_new_connection(&mut self, _: &NewConnection, w: &mut Window, cx: &mut Context<Self>) {
        Self::run_new_connection(self, w, cx);
    }
    fn on_quick_connect(&mut self, _: &QuickConnect, w: &mut Window, cx: &mut Context<Self>) {
        Self::run_quick_connect(self, w, cx);
    }
    fn on_test_action(&mut self, _: &TestConnection, w: &mut Window, cx: &mut Context<Self>) {
        let ev = ClickEvent::default();
        self.on_test(&ev, w, cx);
    }
    fn on_save_action(&mut self, _: &SaveConnection, w: &mut Window, cx: &mut Context<Self>) {
        let ev = ClickEvent::default();
        self.on_save(&ev, w, cx);
    }
    fn on_connect_action(&mut self, _: &ConnectNow, w: &mut Window, cx: &mut Context<Self>) {
        self.connect_now(w, cx);
    }
    fn on_recent(&mut self, ix: usize, w: &mut Window, cx: &mut Context<Self>) {
        // In the workspace ⌘1–⌘5 pick tabs, as ⌘6–⌘9 do.
        if self.screen == AppScreen::Workspace {
            self.tab_at(ix, cx);
            return;
        }
        // ⌘N = the N-th *recent* profile, matching the welcome list.
        if let Some(&real) = self.recent_indexes().get(ix)
            && let Some(conn) = self.form.saved.get(real).cloned()
        {
            self.form.selected = Some(real);
            self.form.load(&conn, w, cx);
            self.connect_now(w, cx);
        }
    }

    // ---------- welcome screen ----------

    /// Welcome action (left pane): icon, label, shortcut. The primary one
    /// (New Workspace) is outlined, its icon in the accent: the page's
    /// colour belongs to the workspace tiles beside it.
    #[allow(clippy::too_many_arguments)]
    fn welcome_action(
        &self,
        id: &'static str,
        icon: IconName,
        label: &str,
        hint: &str,
        primary: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut ThumbiApp, &ClickEvent, &mut Window, &mut Context<ThumbiApp>) + 'static,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let (muted, fg, accent, border, bg) = (
            t.muted_foreground,
            t.foreground,
            t.primary,
            t.border,
            t.background,
        );
        div()
            .id(id)
            .w_full()
            .h(px(34.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(crate::theme::RADIUS_MD)
            // (One less inside, for the outline: its icon stays in
            // line with those of the rows below.)
            .when(primary, |d| {
                d.px(px(11.))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .shadow_xs()
            })
            .hover(move |d| {
                if primary {
                    d.border_color(accent.opacity(0.6))
                } else {
                    d.bg(muted.opacity(0.14))
                }
            })
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .text_color(if primary { accent } else { muted }),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(zrem(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .font_family(crate::settings::ui_font())
                    .text_color(fg)
                    .child(label.to_string()),
            )
            .when(!hint.is_empty() && !primary, |d| {
                d.child(Self::kbd_hint(hint))
            })
            .on_click(
                cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    on_click(this, ev, window, cx)
                }),
            )
    }

    /// Shortcut hint as key caps (`cmd-shift-o` → ⌘⇧O) in the system font,
    /// which has the modifier glyphs whatever the UI font is.
    fn kbd_hint(hint: &str) -> AnyElement {
        crate::kbd::caps_sized(hint, zrem(11.))
    }

    /// Recent connection: the engine's badge, the name over
    /// `Engine · host · database`, and `cmd-N` (or the connecting spinner).
    fn recent_row(
        &self,
        scope: &'static str,
        hint: Option<usize>,
        ix: usize,
        indent: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(conn) = self.form.saved.get(ix) else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let where_ = if conn.engine == crate::engine::Engine::Kube {
            conn.host.clone()
        } else if conn.engine == crate::engine::Engine::S3 {
            // (Never the access key.)
            if conn.database.is_empty() {
                conn.host.clone()
            } else {
                format!("{} · {}", conn.host, conn.database)
            }
        } else if conn.engine == crate::engine::Engine::Firestore {
            // The project (and where an emulator runs).
            match conn.firestore.as_ref().map(|f| f.auth) {
                Some(crate::db::FirestoreAuth::Emulator) => {
                    format!("{} · {}:{}", conn.user, conn.host, conn.port)
                }
                _ if conn.database.is_empty() => conn.user.clone(),
                _ => format!("{} · {}", conn.user, conn.database),
            }
        } else if !conn.engine.is_database() {
            format!("{}@{}", conn.user, conn.host)
        } else if conn.database.is_empty() {
            conn.host.clone()
        } else {
            format!("{} · {}", conn.host, conn.database)
        };
        let mut detail = format!("{} · {where_}", conn.engine.label());
        if let Some(ssh) = &conn.ssh {
            // (Through a saved server: which one.)
            match &ssh.server {
                Some(server) => detail.push_str(&format!(" · via {server}")),
                None if conn.engine.is_database() => detail.push_str(" · ssh"),
                None => detail.push_str(" · jump host"),
            }
        }
        let tint: Option<gpui::Hsla> = conn.status_rgb().map(|c| rgb(c).into());
        // One connection in several workspaces (a server many projects
        // run on) says so: how many, and on hover which.
        let users = crate::workspaces::using(&self.workspaces, &conn.id, &self.form.saved);
        let shared = (users.len() > 1).then(|| {
            let here = self.collection.as_deref().filter(|_| scope == "ws-conn");
            let label = match here {
                Some(_) if users.len() == 2 => "shared with 1 other".to_string(),
                Some(_) => format!("shared with {} others", users.len() - 1),
                None => format!("{} workspaces", users.len()),
            };
            let names: Vec<&str> = users
                .iter()
                .map(|w| w.name.as_str())
                .filter(|name| Some(*name) != here)
                .collect();
            (label, format!("Used by {}", names.join(", ")))
        });
        let trailing = if self.form.busy && self.form.selected == Some(ix) {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_caption()
                .text_color(muted)
                .child(
                    gpui_kit::component::spinner::Spinner::new()
                        .xsmall()
                        .color(muted),
                )
                .child("Connecting…")
                .into_any_element()
        } else {
            match hint {
                Some(n) => Self::kbd_hint(&format!("cmd-{}", n + 1)),
                // What a click does, shown as the pointer arrives, and a
                // button for the row's menu, so nobody has to guess that a
                // right-click opens it.
                None => div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(zrem(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .font_family(crate::settings::ui_font())
                            .text_color(t.primary)
                            .opacity(0.)
                            .group_hover("conn-row", |d| d.opacity(1.))
                            .child("Connect")
                            .child(Icon::new(IconName::ArrowRight).size(px(12.))),
                    )
                    .child(
                        div()
                            .id((scope, ix + 100_000))
                            // (Its click is not a click on the row.)
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new(("conn-more", ix))
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Ellipsis).size(px(15.)))
                                    .tooltip("Edit, move or delete")
                                    .dropdown_menu(move |menu, window, cx| {
                                        Self::connection_menu(ix, menu, window, cx)
                                    }),
                            ),
                    )
                    .into_any_element(),
            }
        };
        div()
            .id((scope, ix))
            .group("conn-row")
            .flex()
            .items_center()
            .gap(px(12.))
            .w_full()
            .h(px(56.))
            .pl(px(if indent { 44. } else { 16. }))
            .pr(px(16.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .hover(|d| d.bg(muted.opacity(0.08)))
            .child(crate::icons::engine_badge(conn.engine, 30.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zrem(14.))
                                    .line_height(zrem(19.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(crate::settings::ui_font())
                                    .text_color(fg)
                                    // On its workspace's page just its name;
                                    // in the connection manager, with whose
                                    // it is.
                                    .child(if scope == "ws-conn" {
                                        conn.name.clone()
                                    } else {
                                        crate::workspaces::qualified_name(&self.workspaces, conn)
                                    }),
                            )
                            // The connection's status color, when it has one.
                            .children(
                                tint.map(|c| div().flex_none().size(px(7.)).rounded_full().bg(c)),
                            )
                            // …and its tag, spelled out on a tinted pill.
                            .children(conn.tag.map(|tag| {
                                let color = crate::theme::on_surface(tag.color());
                                div()
                                    .flex_none()
                                    .px(px(7.))
                                    .rounded_full()
                                    .bg(color.opacity(0.14))
                                    .text_size(zrem(11.))
                                    .line_height(zrem(17.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(crate::settings::ui_font())
                                    .text_color(color)
                                    .child(tag.label())
                            }))
                            .children(shared.map(|(label, names)| {
                                div()
                                    .id((scope, ix + 200_000))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px(px(7.))
                                    .rounded_full()
                                    .bg(muted.opacity(0.14))
                                    .text_size(zrem(11.))
                                    .line_height(zrem(17.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(crate::settings::ui_font())
                                    .text_color(muted)
                                    .child(Icon::new(IconName::Layers).size(px(11.)))
                                    .child(label)
                                    .tooltip(move |window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(names.clone())
                                            .build(window, cx)
                                    })
                            })),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(12.))
                            .line_height(zrem(16.))
                            .font_family(crate::settings::ui_font())
                            .text_color(muted)
                            .child(detail),
                    ),
            )
            .child(div().flex_none().flex().items_center().child(trailing))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.on_pick_saved(ix, true, window, cx);
            }))
            .context_menu(move |menu, window, cx| Self::connection_menu(ix, menu, window, cx))
            .into_any_element()
    }

    /// Welcome screen, two panes: the app and its actions on the left, every
    /// saved connection (searchable, last used first) on the right.
    fn render_connection(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, foreground, border) = (t.muted_foreground, t.foreground, t.border);
        let ui = crate::settings::ui_font();

        let caption = |text: &'static str| crate::ui::caption_in(text, muted).px(px(10.));
        let left = div()
            .w(px(280.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(crate::theme::chrome(cx))
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(DbIcon::App.icon_px(88.))
                    .child(
                        div()
                            .pt(px(16.))
                            .text_size(zrem(22.))
                            .line_height(zrem(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_family(ui.clone())
                            .text_color(foreground)
                            .child("Thumbi"),
                    )
                    // Connecting takes a moment: say so here, where the eye is.
                    .children(match (&self.form.notice, self.form.busy) {
                        (Some((true, msg)), true) => Some(
                            div()
                                .mt_3()
                                .text_size(zrem(12.))
                                .font_family(ui.clone())
                                .text_color(muted)
                                .child(msg.clone()),
                        ),
                        _ => None,
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(14.))
                    // Two sets, each named: what makes something new, and
                    // what opens something there already. The main action
                    // (a workspace gathers a project's connections) is first.
                    .child(caption("CREATE"))
                    .child(self.welcome_action(
                        "welcome-workspace",
                        IconName::Plus,
                        "New Workspace",
                        "",
                        true,
                        cx,
                        |this, _, w, cx| this.new_workspace(w, cx),
                    ))
                    .child(self.welcome_action(
                        "welcome-new-conn",
                        IconName::Plus,
                        "New Connection…",
                        "cmd-n",
                        false,
                        cx,
                        |_, _, _, cx| crate::dialog::ConnDialog::open(cx),
                    ))
                    .child(div().h(px(6.)))
                    .child(caption("OPEN"))
                    .child(self.welcome_action(
                        "welcome-open",
                        IconName::FolderOpen,
                        "Connections…",
                        "cmd-shift-o",
                        false,
                        cx,
                        |this, _, _, cx| this.toggle_conn_manager(cx),
                    ))
                    .child(self.welcome_action(
                        "welcome-servers",
                        IconName::Server,
                        "Local Services",
                        "",
                        false,
                        cx,
                        |this, _, _, cx| this.open_servers_page(cx),
                    ))
                    .child(self.welcome_action(
                        "welcome-installed",
                        IconName::Wrench,
                        "Installed Tools",
                        "",
                        false,
                        cx,
                        |this, _, w, cx| this.open_installed(w, cx),
                    ))
                    .when(self.local_count(cx) > 0, |d| {
                        d.child(self.welcome_action(
                            "welcome-terminals",
                            IconName::SquareTerminal,
                            &format!("Terminals ({})", self.local_count(cx)),
                            "",
                            false,
                            cx,
                            |this, _, _, cx| this.show_local(cx),
                        ))
                    }),
            );

        // Only workspaces are listed here; the connections themselves are
        // under Manage Connections (and inside each workspace).
        let query = self.conn_search.read(cx).value().trim().to_lowercase();
        // (An unused "New Workspace" draft isn't one of them.)
        let total = self.workspaces.len() - self.draft_untouched() as usize;
        // With groups, each is a card of its own (`grouped_workspaces`).
        let grouped = self.grouped_workspaces(&query, cx);
        let mut rows = match grouped {
            Some(_) => Vec::new(),
            None => self.workspace_rows(&query, None, cx),
        };
        let found = grouped.as_ref().map_or(rows.len(), |(n, _)| *n);
        // After the workspaces, a tile that starts another.
        if grouped.is_none() && query.is_empty() && !rows.is_empty() {
            rows.push(self.new_workspace_tile(cx));
        }
        let mut list = div().flex().flex_col();
        if found == 0 && total > 0 && !query.is_empty() {
            list = list.child(
                div()
                    .h(px(120.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(zrem(13.))
                    .font_family(ui.clone())
                    .text_color(muted)
                    .child("No workspace matches your search"),
            );
        } else if total == 0 {
            // First run: say what the two things are and offer both.
            let no_connections = self.form.saved.is_empty();
            list = list.child(
                div()
                    .py(px(48.))
                    .px(px(32.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .font_family(ui.clone())
                    .child(
                        div()
                            .text_size(zrem(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(if no_connections {
                                "Start with a connection"
                            } else {
                                "No workspaces yet"
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_center()
                            .text_size(zrem(13.))
                            .text_color(muted)
                            .child(
                                "A connection is one database or server. A workspace \
                                 groups the connections, code and scripts of one project.",
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("empty-new-conn")
                                    .label("New Connection…")
                                    .small()
                                    .when(no_connections, |b| b.primary())
                                    .on_click(|_, _, cx| crate::dialog::ConnDialog::open(cx)),
                            )
                            .child(
                                Button::new("empty-new-ws")
                                    .label("New Workspace")
                                    .small()
                                    .when(!no_connections, |b| b.primary())
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.new_workspace(w, cx)),
                                    ),
                            ),
                    ),
            );
        }
        // The workspaces sit in one card, like the sections of a
        // workspace's own page.
        let shown = found;
        let list = if let Some((_, cards)) = grouped {
            div().flex().flex_col().pb(px(20.)).child(list).child(cards)
        } else if rows.is_empty() && total == 0 {
            list
        } else {
            div().flex().flex_col().pb(px(20.)).child(
                workspaces_view::tile_section().child(list.child(workspaces_view::tile_grid(rows))),
            )
        };
        let connections = self.form.saved.len();
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let summary = if !query.is_empty() {
            format!("{shown} of {} shown", plural(total, "workspace"))
        } else {
            format!(
                "{} · {}",
                plural(total, "workspace"),
                plural(connections, "connection")
            )
        };
        let right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                // The page's head: the app's own glass, as the top bar has.
                crate::ui::page_header(
                    crate::ui::icon_tile(IconName::LayoutDashboard, None, cx),
                    "Workspaces",
                    summary,
                    crate::ui::APP_TINT,
                    cx,
                )
                .when(total > 0, |d| {
                    d.child(
                        Button::new("ws-new-group")
                            .header_icon(IconName::FolderPlus)
                            .label("New Group")
                            .tooltip("Group workspaces by company, client or anything else")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_ws_group(window, cx);
                            })),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(240.))
                        .child(crate::ui::search_input(&self.conn_search, cx)),
                ),
            )
            // Scrolls once the list outgrows the window.
            .child(
                div()
                    .id("welcome-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            );

        // An open workspace shows its own page in place of the list.
        let right = match self.collection_ix() {
            Some(ix) => self.render_collection(ix, cx),
            None => right.into_any_element(),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .child(left)
            .child(right)
    }

    /// One sidebar row as an element.
    fn side_row(&self, row: &SideRow, cx: &mut Context<Self>) -> AnyElement {
        match row {
            SideRow::Group(ix, count) => match self.obj_groups.get(*ix) {
                Some(g) => self.obj_group_header(g, *count, cx),
                None => div().into_any_element(),
            },
            SideRow::AutoGroup(prefix, count) => self.auto_group_header(prefix, *count, cx),
            SideRow::Object(kind, name, false) => self.object_row(kind.clone(), name, cx),
            SideRow::Object(kind, name, true) => div()
                .pl(px(14.))
                .child(self.object_row(kind.clone(), name, cx))
                .into_any_element(),
            SideRow::Draft(tab_ix) => self.draft_row(*tab_ix, cx),
        }
    }

    /// A table being designed: a green pending row until ⌘S creates it.
    fn draft_row(&self, tab_ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let name = match self.tabs.get(tab_ix) {
            Some(WorkspaceTab::Grid(g)) => g
                .draft
                .as_ref()
                .map(|input| input.read(cx).value().to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let active = self.active_tab == Some(tab_ix);
        div()
            .id(("draft-table", tab_ix))
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .h(px(crate::settings::row_h()))
            .rounded(crate::theme::RADIUS_SM)
            .bg(crate::theme::Change::Added.row(active))
            .child(TableKind::Table.icon())
            .child(
                div()
                    .text_size(px(crate::settings::ui_text()))
                    .font_family(crate::settings::ui_font())
                    .text_color(cx.theme().foreground)
                    .truncate()
                    .child(if name.is_empty() {
                        "untitled".to_string()
                    } else {
                        name
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.activate_tab(tab_ix, cx)))
            .into_any_element()
    }

    fn object_row(&self, kind: TableKind, name: &str, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let selected = self.selected_object == Some((kind.clone(), name.to_string()));
        let sel_bg = crate::theme::selection(cx.theme());
        let dropping = self.is_pending_drop(&kind, name);
        let renamed = self.pending_rename(&kind, name).cloned();
        let editing = self
            .renaming
            .as_ref()
            .filter(|r| r.kind == kind && r.name == name);
        let icon = kind.icon();
        let name = name.to_string();
        let row_id = format!("obj-row-{}-{}", kind.label(), name);
        let label: AnyElement = match editing {
            // Same text size as the label it replaces, full row width, so the
            // row doesn't shrink while renaming.
            Some(r) => div()
                .flex_1()
                .min_w_0()
                .child(crate::ui::rename_input(&r.input))
                .into_any_element(),
            None => div()
                .text_size(px(crate::settings::ui_text()))
                .font_family(crate::settings::ui_font())
                .text_color(if selected || dropping || renamed.is_some() {
                    foreground
                } else {
                    muted
                })
                .when(dropping, |this| this.line_through())
                .child(renamed.clone().unwrap_or_else(|| name.clone()))
                .into_any_element(),
        };
        let (kind_c, name_c) = (kind.clone(), name.clone());
        let (kind_m, name_m) = (kind.clone(), name.clone());
        let (kind_r, name_r) = (kind.clone(), name.clone());
        div()
            .id(SharedString::from(row_id))
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .h(px(crate::settings::row_h()))
            .rounded(crate::theme::RADIUS_SM)
            .when(selected, |this| this.bg(sel_bg))
            .when(renamed.is_some() && !dropping, |this| {
                this.bg(crate::theme::Change::Edited.row(false))
            })
            .when(dropping, |this| {
                this.bg(crate::theme::Change::Deleted.row(false))
            })
            .hover(|this| this.bg(muted.opacity(0.08)))
            .child(icon)
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.sidebar_focus.focus(window, cx);
                this.on_pick_object(kind_c.clone(), name_c.clone(), window, cx);
            }))
            // Right-click selects the row first, so the menu's target (and
            // Truncate / Delete) is the highlighted object.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.selected_object = Some((kind_r.clone(), name_r.clone()));
                    cx.notify();
                }),
            )
            .context_menu(move |menu, window, cx| {
                ThumbiApp::object_menu(kind_m.clone(), name_m.clone(), menu, window, cx)
            })
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let filter_text = self.filter.read(cx).value().to_string();
        let filter_lower = filter_text.to_lowercase();

        // The active panel's objects (views panel also lists matviews).
        let mut items: Vec<(TableKind, &String)> = Vec::new();
        match self.sidebar_panel {
            SidebarPanel::Tables => {
                items.extend(self.objects.tables.iter().map(|n| (TableKind::Table, n)))
            }
            SidebarPanel::Views => {
                items.extend(self.objects.views.iter().map(|n| (TableKind::View, n)));
                items.extend(
                    self.objects
                        .matviews
                        .iter()
                        .map(|n| (TableKind::MaterializedView, n)),
                );
            }
            SidebarPanel::Functions => items.extend(
                self.objects
                    .functions
                    .iter()
                    .map(|n| (TableKind::Function, n)),
            ),
        }
        // Prefix folders come from every object of the panel that no
        // hand-made folder holds, not just the ones the filter shows, so a
        // folder doesn't come and go while typing.
        let auto = crate::settings::group_prefixes().map(|prefixes| {
            let manual: std::collections::HashSet<(&str, &str)> = self
                .obj_groups
                .iter()
                .flat_map(|g| g.members.iter())
                .filter_map(|m| m.split_once(':'))
                .collect();
            crate::objects::prefix_groups(
                items.iter().map(|(k, n)| {
                    if manual.contains(&(k.label(), n.as_str())) {
                        ""
                    } else {
                        n.as_str()
                    }
                }),
                &prefixes,
            )
        });
        let (auto_labels, auto_of) = auto.unwrap_or_default();
        let (matching, auto_of): (Vec<(TableKind, &String)>, Vec<Option<usize>>) = items
            .into_iter()
            .enumerate()
            .filter(|(_, (_, n))| {
                filter_lower.is_empty() || n.to_lowercase().contains(&filter_lower)
            })
            .map(|(i, item)| (item, auto_of.get(i).copied().flatten()))
            .unzip();
        // Each prefix folder's visible members, in list order.
        let mut auto_members: Vec<Vec<usize>> = vec![Vec::new(); auto_labels.len()];
        for (i, a) in auto_of.iter().enumerate() {
            if let Some(a) = a {
                auto_members[*a].push(i);
            }
        }

        let empty_msg = if self.objects_loading {
            Some("Loading objects…".to_string())
        } else if matching.is_empty() {
            Some(format!(
                "No {} in this schema.",
                self.sidebar_title().to_lowercase()
            ))
        } else {
            None
        };
        let empty_msg = empty_msg.map(|msg| {
            div()
                .px_2()
                .py_1()
                .text_caption()
                .text_color(muted)
                .child(msg)
        });
        // The rows as plain data first: only the ones on screen become
        // elements (see the `uniform_list` below).
        let mut rows: Vec<SideRow> = Vec::new();
        // sidebar folders first, then everything ungrouped. Members are
        // `kind:name` keys: look them up in one index of the visible objects
        // (no per-object formatting / scans for every group each frame).
        let index: std::collections::HashMap<(&str, &str), usize> = matching
            .iter()
            .enumerate()
            .map(|(i, (k, n))| ((k.label(), n.as_str()), i))
            .collect();
        let mut grouped = vec![false; matching.len()];
        // Every folder of the panel, hand-made ones then prefix ones: its
        // order key, its header row and its visible members.
        let mut folders: Vec<(String, SideRow, Vec<usize>, bool)> = Vec::new();
        let mut adopted = vec![false; auto_labels.len()];
        for (group_ix, g) in self.obj_groups.iter().enumerate() {
            let mut hits: Vec<usize> = g
                .members
                .iter()
                .filter_map(|m| m.split_once(':'))
                .filter_map(|(k, n)| index.get(&(k, n)).copied())
                .collect();
            // A hand-made folder named after a prefix ("ai", "ai_") takes
            // that prefix's tables in too, rather than a second folder.
            let own = crate::objects::parse_prefixes(&g.name);
            if let [own] = own.as_slice()
                && let Some(a) = auto_labels.iter().position(|l| l == own)
                && !adopted[a]
            {
                adopted[a] = true;
                hits.append(&mut auto_members[a]);
            }
            hits.sort_unstable();
            let open = !self.obj_groups_collapsed.contains(&g.name);
            folders.push((
                crate::objects::manual_group_key(&g.name),
                SideRow::Group(group_ix, hits.len()),
                hits,
                open,
            ));
        }
        for (a, label) in auto_labels.iter().enumerate() {
            if adopted[a] {
                continue;
            }
            let key = crate::objects::auto_group_key(label);
            let members = std::mem::take(&mut auto_members[a]);
            let open = !self.obj_groups_collapsed.contains(&key);
            let row = SideRow::AutoGroup(label.clone(), members.len());
            folders.push((key, row, members, open));
        }
        // Folders first, in the order the user dragged them into (new ones
        // after those), then the objects no folder holds.
        let keys: Vec<String> = folders.iter().map(|f| f.0.clone()).collect();
        let order = crate::objects::order_groups(&keys, &self.obj_group_order);
        *self.obj_group_order_shown.borrow_mut() = order.iter().map(|&i| keys[i].clone()).collect();
        let mut folders: Vec<Option<SideFolder>> = folders.into_iter().map(Some).collect();
        for i in order {
            let Some((_, header, members, open)) = folders[i].take() else {
                continue;
            };
            for &m in &members {
                grouped[m] = true;
            }
            // A filter hides the folders it leaves empty and opens the rest.
            if members.is_empty() && !filter_lower.is_empty() {
                continue;
            }
            rows.push(header);
            if open || !filter_lower.is_empty() {
                for m in members {
                    let (kind, name) = &matching[m];
                    rows.push(SideRow::Object(kind.clone(), (*name).clone(), true));
                }
            }
        }
        for (i, (kind, name)) in matching.iter().enumerate() {
            if !grouped[i] {
                rows.push(SideRow::Object(kind.clone(), (*name).clone(), false));
            }
        }
        // Tables being designed: a green pending row until ⌘S creates them.
        if self.sidebar_panel == SidebarPanel::Tables {
            for (tab_ix, tab) in self.tabs.iter().enumerate() {
                if matches!(tab, WorkspaceTab::Grid(g) if g.draft.is_some()) {
                    rows.push(SideRow::Draft(tab_ix));
                }
            }
        }
        let count = matching.len();
        // panel header: `TABLES (8) 🔍`; the search icon (or ⌘F
        // while the sidebar is focused) turns the row into a compact filter
        // box, Esc clears and folds it back. No permanent input on top.
        let show_filter = self.filter_open || !filter_text.is_empty();
        let header = if show_filter {
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .pt_2()
                .pb_1()
                .child(
                    div().flex_1().child(
                        Input::new(&self.filter)
                            .xsmall()
                            .prefix(Icon::new(IconName::Search).size(px(12.)).text_color(muted))
                            .font_family(crate::settings::ui_font()),
                    ),
                )
                .child(
                    crate::ui::icon_button_dense(
                        "sidebar-filter-close",
                        IconName::Close,
                        "Close the search (Esc)",
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.close_sidebar_filter(window, cx)),
                    ),
                )
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .pl_3()
                .pr_2()
                .pt_2()
                .pb_1()
                .child(
                    div()
                        .flex_1()
                        .text_caption()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(format!(
                            "{} ({})",
                            self.sidebar_title().to_uppercase(),
                            count
                        )),
                )
                .child(self.sidebar_new_button(cx))
                .child(
                    div()
                        .id("sidebar-filter-open")
                        .w(px(20.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::theme::RADIUS_SM)
                        .text_color(muted)
                        .hover(|this| this.bg(muted.opacity(0.12)))
                        .child(Icon::new(IconName::Search).size(px(13.)))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Filter")
                                .key_binding(crate::kbd::tip("cmd-f"))
                                .build(window, cx)
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_sidebar_filter(window, cx)),
                        ),
                )
        };

        if crate::settings::connections_tree() {
            // Nested under the connection's row: laid out in full.
            let list = div()
                .flex()
                .flex_col()
                .children(empty_msg)
                .children(rows.iter().map(|row| self.side_row(row, cx)));
            return self.render_conn_tree(header.into_any_element(), list.into_any_element(), cx);
        }
        let rows = std::rc::Rc::new(rows);
        let list = uniform_list(
            "sidebar-rows",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|i| rows.get(i))
                    .map(|row| this.side_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0();
        div()
            .id("sidebar")
            .key_context("Sidebar")
            .track_focus(&self.sidebar_focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(crate::theme::chrome(cx))
            .child(header)
            .child(
                div()
                    .id("sidebar-list")
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .flex()
                    .flex_col()
                    .children(empty_msg)
                    .child(list),
            )
            .into_any_element()
    }

    pub(super) fn open_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_open = true;
        self.filter.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn close_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_open = false;
        self.filter
            .update(cx, |st, cx| st.set_value("", window, cx));
        self.sidebar_focus.focus(window, cx);
        cx.notify();
    }

    /// Title-bar pill: jump to another saved connection (password from the
    /// Keychain; the welcome screen asks if there is none).
    fn switch_connection(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conn) = self.form.saved.get(ix).cloned() else {
            return;
        };
        if self
            .active_conn
            .as_ref()
            .is_some_and(|(c, _)| c.id == conn.id)
        {
            return;
        }
        // Connect first: the current workspace stays (tabs and all) until
        // the new connection is up. A missing / wrong password opens the
        // connection's form to enter it instead of leaving you disconnected.
        self.conn_manager = false;
        self.status_line = format!("Connecting to {}…", conn.name);
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let password =
                crate::conn::ConnectionForm::password_in_background(cx, &conn.id, String::new())
                    .await;
            let result = db::open(conn.clone(), password.clone(), None).await;
            let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                this.status_line.clear();
                match result {
                    Ok(c) => {
                        this.form.selected = Some(ix);
                        this.form.load(&conn, window, cx);
                        this.opened_with(c, &conn, &password, cx);
                    }
                    Err(e) => {
                        log::warn!("switch to {}: {e}", conn.name);
                        if Self::wants_password(&password, &e) {
                            this.toast(
                                false,
                                format!("{}: enter the password to connect.", conn.name),
                            );
                            crate::dialog::ConnDialog::open_edit(conn.clone(), false, cx);
                        } else {
                            this.toast(false, format!("{}: {e}", conn.name));
                        }
                        this.focus.focus(window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_panel(&mut self, panel: SidebarPanel, cx: &mut Context<Self>) {
        self.sidebar_panel = panel;
        self.sidebar_open = true;
        cx.notify();
    }

    fn current_database(&self) -> String {
        self.active_conn
            .as_ref()
            .map(|(c, _)| c.database.clone())
            .unwrap_or_default()
    }

    /// Tab bar: ← → history arrows, full-height tabs separated by
    /// hairlines; the active tab takes the content background (reads as
    /// attached), inactive ones sit on a raised grey; × on hover / active.
    fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, foreground, border) = (t.muted_foreground, t.foreground, t.border);
        let (inactive_bg, tab_bar_bg) = (t.tab, t.tab_bar);
        let nav = |id: &'static str, icon: IconName, enabled: bool| {
            div()
                .id(id)
                .w(px(28.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(if enabled {
                    foreground
                } else {
                    muted.opacity(0.35)
                })
                .when(enabled, |this| {
                    this.hover(|this| this.bg(muted.opacity(0.1)))
                })
                .child(Icon::new(icon).size(px(14.)))
        };
        let can_back = !self.nav_back.is_empty();
        let can_fwd = !self.nav_fwd.is_empty();
        let mut strip = div()
            .id("tab-strip")
            .group("tab-strip")
            .h(px(crate::settings::tab_h()))
            .flex()
            .flex_row()
            .items_stretch()
            .bg(tab_bar_bg)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .items_stretch()
                    .px_1()
                    .border_r_1()
                    .border_color(border)
                    .child(
                        nav("tab-back", IconName::ArrowLeft, can_back)
                            .tooltip(edit::tip("Back to the previous tab", "ctrl-cmd-left"))
                            .on_click(cx.listener(|this, _, _, cx| this.navigate_tabs(true, cx))),
                    )
                    .child(
                        nav("tab-fwd", IconName::ArrowRight, can_fwd)
                            .tooltip(edit::tip("Forward", "ctrl-cmd-right"))
                            .on_click(cx.listener(|this, _, _, cx| this.navigate_tabs(false, cx))),
                    ),
            );
        // tab states: active = content background + bright label,
        // inactive = tab background + dim label, modified = yellow label and
        // a ● where × goes (× on hover).
        let modified_c = cx.theme().yellow;
        let count = self.tabs.len();
        for (ix, tab) in self.tabs.iter().enumerate() {
            let active = self.active_tab == Some(ix);
            // (A scratch query has no dot: only a file can be "modified".)
            let dirty = self.tab_pending(ix, cx) > 0 || self.file_unsaved(ix, cx);
            let (label, icon) = match tab {
                // A table being designed is titled by its name field.
                WorkspaceTab::Grid(g) => (
                    g.draft
                        .as_ref()
                        .map(|i| i.read(cx).value().to_string())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| self.tab_title(&g.table.name)),
                    g.table.kind.icon(),
                ),
                WorkspaceTab::Sql(_) => (tab.label(), DbIcon::Sql.icon()),
            };
            let group = SharedString::from(format!("tab-{ix}"));
            strip = strip.child(
                div()
                    .id(format!("grid-tab-{ix}"))
                    .group(group.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    // Left = right padding + the × slot, so the label is
                    // centered whether or not × shows.
                    .pl(px(20.))
                    .pr(px(4.))
                    .border_r_1()
                    .border_color(border)
                    // Active = raised (lighter) tab; inactive ones sit flat
                    // on the bar.
                    .bg(if active {
                        inactive_bg.blend(foreground.opacity(0.07))
                    } else {
                        tab_bar_bg
                    })
                    .child(icon)
                    .child(
                        div()
                            .text_size(px(crate::settings::ui_text()))
                            .font_family(crate::settings::ui_font())
                            .text_color(if dirty {
                                if active {
                                    modified_c
                                } else {
                                    modified_c.opacity(0.75)
                                }
                            } else if active {
                                foreground
                            } else {
                                muted
                            })
                            .child(label),
                    )
                    .child(
                        div()
                            .id(format!("close-tab-{ix}"))
                            .relative()
                            .w(px(16.))
                            .h(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::theme::RADIUS_SM)
                            .text_color(muted)
                            .hover(|this| this.bg(muted.opacity(0.2)).text_color(foreground))
                            // Modified: a dot, swapped for × while hovering the tab.
                            .when(dirty, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(modified_c)
                                        .group_hover(group.clone(), |d| d.opacity(0.)),
                                )
                            })
                            .child(
                                div()
                                    .opacity(0.)
                                    .group_hover(group.clone(), |d| d.opacity(1.))
                                    .child(Icon::new(IconName::Close).size(px(11.))),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                cx.stop_propagation();
                                // Asks first when the tab has unsaved changes;
                                // refocuses the app (the closed tab may have
                                // held focus, and then no shortcut fires).
                                this.close_tab_guarded(ix, w, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.activate_tab(ix, cx)))
                    // Middle-click closes, as in a browser.
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            this.close_tab_guarded(ix, window, cx);
                        }),
                    )
                    .context_menu(move |menu, _, _| Self::tab_menu(ix, count, menu)),
            );
        }
        // Hovering the tab bar reveals a "+" that opens a new SQL editor tab.
        strip.child(
            div().flex().items_center().pl_1().child(
                div()
                    .id("tab-strip-new")
                    .w(px(22.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::theme::RADIUS_SM)
                    .text_color(muted)
                    // Faint until the bar is hovered, never invisible.
                    .opacity(0.45)
                    .group_hover("tab-strip", |this| this.opacity(1.))
                    .hover(|this| this.bg(muted.opacity(0.15)).text_color(foreground))
                    .child(Icon::new(IconName::Plus).size(px(14.)))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("New Query")
                            .key_binding(crate::kbd::tip("cmd-t"))
                            .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.open_sql_tab(window, cx))),
            ),
        )
    }

    /// Activate a tab, recording the previous one for ←.
    fn activate_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.active_tab == Some(ix) || ix >= self.tabs.len() {
            return;
        }
        // Split: a tab already in the other pane focuses it; any other tab
        // goes into the focused pane.
        if let Some((l, r)) = self.split {
            if ix == l || ix == r {
                self.split_focus = usize::from(ix == r);
            } else if self.split_focus == 0 {
                self.split = Some((ix, r));
            } else {
                self.split = Some((l, ix));
            }
        }
        if let Some(prev) = self.active_tab {
            self.nav_back.push(prev);
        }
        self.nav_fwd.clear();
        self.active_tab = Some(ix);
        cx.notify();
    }

    /// ← / →: walk the tab activation history.
    fn navigate_tabs(&mut self, back: bool, cx: &mut Context<Self>) {
        let (from, to) = if back {
            (&mut self.nav_back, &mut self.nav_fwd)
        } else {
            (&mut self.nav_fwd, &mut self.nav_back)
        };
        let Some(target) = from.pop() else { return };
        if let Some(cur) = self.active_tab {
            to.push(cur);
        }
        self.active_tab = Some(target);
        cx.notify();
    }

    /// The tab content area: one pane, or two side by side (⇧⌘D).
    fn render_grid_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((left, right)) = self.split else {
            return self.render_tab_area(self.active_tab, cx).into_any_element();
        };
        let accent = cx.theme().accent;
        let border = cx.theme().border;
        let (fg, muted) = (cx.theme().foreground, cx.theme().muted_foreground);
        let pane = |p: usize, tab: usize, this: &Self, cx: &mut Context<Self>| {
            let focused = this.split_focus == p;
            // Each pane names its tab (the tab bar alone didn't say which
            // tab sits in which pane); the focused one is underlined in accent.
            let title = match this.tabs.get(tab) {
                Some(WorkspaceTab::Grid(g)) => g.table.name.clone(),
                Some(WorkspaceTab::Sql(t)) => t.title.to_string(),
                None => String::new(),
            };
            div()
                .id(("split-pane", p))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .capture_any_mouse_down(cx.listener(move |this, _, _, cx| this.focus_pane(p, cx)))
                .child(
                    div()
                        .flex_none()
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .items_center()
                        .border_b_2()
                        .border_color(if focused { accent.opacity(0.8) } else { border })
                        .text_caption()
                        .font_family(crate::settings::ui_font())
                        .text_color(if focused { fg } else { muted })
                        .truncate()
                        .child(title),
                )
                .child(this.render_tab_area(Some(tab), cx))
        };
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(pane(0, left, self, cx))
            .child(div().w_px().h_full().flex_none().bg(border))
            .child(pane(1, right, self, cx))
            .into_any_element()
    }

    fn render_tab_area(&self, tab_ix: Option<usize>, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        match tab_ix.and_then(|ix| self.tabs.get(ix).map(|t| (ix, t))) {
            Some((ix, WorkspaceTab::Grid(g))) => {
                let body = match (g.view, &g.structure) {
                    (TabView::Structure, Some(st)) => structure::element(st).into_any_element(),
                    (TabView::Index, _) => match &g.indexes {
                        Some(st) => crate::indexes::element(st).into_any_element(),
                        None => div().into_any_element(),
                    },
                    (TabView::Triggers, _) => match &g.triggers {
                        Some(st) => crate::sql::result_element(st).into_any_element(),
                        None => div().into_any_element(),
                    },
                    (TabView::Ddl, _) => match &g.ddl {
                        Some(e) => gpui_kit::component::input::Editor::new(e)
                            .bordered(false)
                            .h_full()
                            .into_any_element(),
                        None => div().into_any_element(),
                    },
                    _ if self.render_docs(g).is_some() => self
                        .render_docs(g)
                        .unwrap_or_else(|| div().into_any_element()),
                    _ => match g.state.read(cx).delegate().error.clone() {
                        // Never an empty grid on failure: show the real error.
                        Some(err) if g.state.read(cx).delegate().columns.is_empty() => div()
                            .size_full()
                            .p_3()
                            .text_sm()
                            .font_family(crate::settings::ui_font())
                            .text_color(cx.theme().red)
                            .child(err)
                            .into_any_element(),
                        _ => grid::grid_element(&g.state).into_any_element(),
                    },
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(g.view != TabView::Data, |this| {
                        this.child(self.render_table_header(ix, cx))
                    })
                    .when(g.view == TabView::Data && self.is_firestore(), |this| {
                        this.child(self.render_fs_bar(ix, cx))
                    })
                    .when(
                        g.view == TabView::Data && self.in_mongo_document(ix),
                        |this| this.child(self.render_mongo_bar(ix, cx)),
                    )
                    .when(g.view == TabView::Data && g.filters.visible, |this| {
                        this.child(self.render_filter_bar(ix, cx))
                    })
                    // A failed load with the columns already known would
                    // otherwise look like an empty table.
                    .children(
                        (g.view == TabView::Data)
                            .then(|| {
                                let d = g.state.read(cx).delegate();
                                d.error.clone().filter(|_| !d.columns.is_empty())
                            })
                            .flatten()
                            .map(|err| {
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .py_1()
                                    .bg(cx.theme().red.opacity(0.12))
                                    .border_b_1()
                                    .border_color(cx.theme().red.opacity(0.4))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .font_family(crate::settings::ui_font())
                                            .text_color(cx.theme().red)
                                            .child(format!("Couldn’t load: {err}")),
                                    )
                                    .child(
                                        Button::new("grid-error-retry")
                                            .small()
                                            .label("Try Again")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.refresh_active_tab(cx)
                                            })),
                                    )
                            }),
                    )
                    .child(div().flex_1().min_h_0().child(body))
                    .child(self.render_tab_bottom_bar(ix, cx))
                    .into_any_element()
            }
            Some((_, WorkspaceTab::Sql(s))) => self.render_sql_tab(s, cx).into_any_element(),
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_family(crate::settings::ui_font())
                                .text_color(muted)
                                .child(format!("No {} open", self.words().table)),
                        )
                        .child(div().text_caption().text_color(muted).child(
                            crate::kbd::rich_colored(
                                &format!(
                                    "Click a {} in the sidebar, or press [cmd-p] to find one.",
                                    self.words().table
                                ),
                                muted,
                            ),
                        ))
                        // The two ways forward, as buttons too.
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .pt_2()
                                .child(
                                    Button::new("empty-open-table")
                                        .small()
                                        .label(format!("Open {}…", self.words().table_cap))
                                        .on_click(|_, window, cx| {
                                            window.dispatch_action(Box::new(QuickOpenTables), cx)
                                        }),
                                )
                                .child(
                                    Button::new("empty-new-query")
                                        .small()
                                        .label("New Query")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_sql_tab(window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        }
    }

    fn render_workspace(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .when(!self.tabs.is_empty(), |d| {
                d.child(div().flex_none().child(self.render_tab_strip(cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.render_grid_area(cx)),
            )
            .when_some(self.bottom_panel, |d, p| {
                // Deferred above the grid's own deferred cell handles.
                d.child(gpui::deferred(self.render_bottom_panel(p, cx)).with_priority(2))
            });
        // Row detail panel beside the tabs.
        let main = if self.ai.open {
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(div().flex_1().min_w_0().h_full().child(main))
                .child(side_panel_in(
                    "ai-panel-in",
                    self.ai_width(),
                    gpui::deferred(self.render_ai_panel(window, cx)).with_priority(2),
                ))
        } else if self.row_panel.open {
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(div().flex_1().min_w_0().h_full().child(main))
                // Above the grid's late-painted cell-frame handles.
                .child(side_panel_in(
                    "row-panel-in",
                    self.row_detail_width(window),
                    gpui::deferred(self.render_row_detail(window, cx)).with_priority(2),
                ))
        } else {
            div().size_full().child(main)
        };
        // The status-bar panel icons can hide the sidebar entirely.
        if !self.sidebar_open {
            return div().flex_1().min_h_0().flex().flex_col().child(main);
        }
        div().flex_1().min_h_0().flex().flex_col().child(
            h_resizable("workspace-split")
                .child(
                    resizable_panel()
                        .size(px(240.))
                        .size_range(px(180.)..px(400.))
                        .flex_none()
                        .child(self.render_sidebar(cx)),
                )
                .child(resizable_panel().child(main)),
        )
    }
}

impl ThumbiApp {
    /// The window was opened at workspace size (the last connection is
    /// reopening), not as the small welcome window.
    pub fn opened_at_workspace_size(&mut self) {
        self.sized_for = AppScreen::Workspace;
    }

    /// The welcome screen is a small launcher window, the workspace a large
    /// one: resize when moving between them.
    fn fit_window_to_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Still (re)connecting: don't shrink a window about to be a workspace.
        if self.screen == self.sized_for || self.form.busy {
            return;
        }
        let welcome = matches!(self.screen, AppScreen::Connection);
        if window.is_fullscreen() {
            // Full screen belongs to the workspace: the welcome window is
            // always its own small size, so leave full screen first and
            // resize once the window is back.
            if welcome && !self.leaving_fullscreen {
                self.leaving_fullscreen = true;
                self.workspace_fullscreen = true;
                window.toggle_fullscreen();
                cx.spawn_in(window, async move |this, cx| {
                    for _ in 0..50 {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(100))
                            .await;
                        let out = this.update_in(cx, |_, window, _| !window.is_fullscreen());
                        if !matches!(out, Ok(false)) {
                            break;
                        }
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(150))
                        .await;
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.leaving_fullscreen = false;
                        cx.notify();
                    });
                })
                .detach();
            }
            return;
        }
        if self.leaving_fullscreen {
            return;
        }
        let px2 = |(w, h): (f32, f32)| size(px(w), px(h));
        let to = if welcome {
            self.workspace_size = Some(window.viewport_size());
            px2(crate::window_size::WELCOME)
        } else {
            self.workspace_size
                .unwrap_or(px2(crate::window_size::WORKSPACE))
        };
        self.sized_for = self.screen;
        crate::window_size::animate_to(window, cx, to);
        // Back in the workspace: full screen again if that is how it was left.
        if !welcome && std::mem::take(&mut self.workspace_fullscreen) {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(350))
                    .await;
                let _ = this.update_in(cx, |this, window, _| {
                    if !matches!(this.screen, AppScreen::Connection) && !window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                });
            })
            .detach();
        }
    }
}

impl Render for ThumbiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit_window_to_screen(window, cx);
        // Mission Control, the Window menu and ⌘` name the window by what
        // it is connected to.
        let title = match (&self.screen, self.active_conn.as_ref()) {
            (AppScreen::Workspace, Some((c, _))) if !c.database.is_empty() => {
                format!("{} — {}", self.active_name, c.database)
            }
            (AppScreen::Workspace, _) if !self.active_name.is_empty() => self.active_name.clone(),
            _ => "Thumbi".to_string(),
        };
        // The one search box says what it searches where it is shown.
        let search_hint = if self.screen == AppScreen::Workspace || self.conn_manager {
            "Search connections…"
        } else {
            "Search workspaces…"
        };
        if search_hint != self.search_hint {
            self.search_hint = search_hint;
            self.conn_search
                .update(cx, |s, cx| s.set_placeholder(search_hint, window, cx));
        }
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        // A search typed in the connection manager must not keep filtering
        // the connections tree after it connected.
        if std::mem::take(&mut self.leave_local) && self.local_shown() {
            Self::run_disconnect(self, window, cx);
        }
        if std::mem::take(&mut self.clear_conn_search)
            && !self.conn_search.read(cx).value().is_empty()
        {
            self.conn_search
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        if std::mem::take(&mut self.focus_conn_search) && self.conn_manager {
            let handle = self.conn_search.read(cx).focus_handle(cx);
            handle.focus(window, cx);
        }
        // The sidebar highlight follows the active tab (none when no table
        // tab is active); a click or right-click in between still moves it.
        let tab_key = self.active_tab.and_then(|ix| match self.tabs.get(ix) {
            Some(WorkspaceTab::Grid(g)) if g.draft.is_none() => {
                Some((g.table.kind.clone(), g.table.name.clone()))
            }
            _ => None,
        });
        if tab_key != self.synced_tab {
            self.synced_tab = tab_key.clone();
            self.selected_object = tab_key;
        }
        // Nothing focused (a failed connect, a closed panel or tab took the
        // focused element away): take it back, or no shortcut (⇧⌘O, ⌘N…)
        // fires until the next click.
        if window.focused(cx).is_none() {
            let focus = self.review_focus().unwrap_or(&self.focus).clone();
            focus.focus(window, cx);
        }
        // Welcome-screen failures (connect, import…) go out as toasts.
        if self.screen == AppScreen::Connection
            && let Some((false, msg)) = self.form.notice.take()
        {
            self.toast(false, msg);
        }
        // A refused cell value (text in a number column) → toast.
        let refused: Vec<String> = self
            .tabs
            .iter()
            .filter_map(|t| match t {
                WorkspaceTab::Grid(g) => g
                    .state
                    .update(cx, |s, _| s.delegate_mut().cell_error.take()),
                _ => None,
            })
            .collect();
        for why in refused {
            self.toast(false, why);
        }
        for (ok, msg) in std::mem::take(&mut self.toasts) {
            crate::toast::push(window, cx, ok, msg);
        }
        self.sync_row_detail(window, cx);
        self.sync_fs(cx);
        self.sync_docs(window, cx);
        self.sync_editor_prefs(window, cx);
        // A tab opened from elsewhere lands in the focused pane.
        if let (Some((l, r)), Some(cur)) = (self.split, self.active_tab)
            && cur != l
            && cur != r
            && cur < self.tabs.len()
        {
            self.split = Some(if self.split_focus == 0 {
                (cur, r)
            } else {
                (l, cur)
            });
        }
        let t = cx.theme();
        div()
            .id("thumbi-app")
            .key_context("ThumbiApp")
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                if this.drag_ai_panel(f32::from(e.position.x), window, cx) {
                    return;
                }
                if this.drag_row_detail(f32::from(e.position.x), window, cx) {
                    return;
                }
                if let Some((y0, h0)) = this.bottom_drag {
                    let max = (f32::from(window.viewport_size().height) - 200.).max(120.);
                    this.bottom_h = (h0 - (f32::from(e.position.y) - y0)).clamp(90., max);
                    cx.notify();
                    return;
                }
                let Some((y0, h0)) = this.split_drag else {
                    return;
                };
                let max = (f32::from(window.viewport_size().height) - 220.).max(120.);
                let h = (h0 + f32::from(e.position.y) - y0).clamp(80., max);
                if let Some(WorkspaceTab::Sql(t)) =
                    this.active_tab.and_then(|ix| this.tabs.get_mut(ix))
                {
                    t.editor_h = h;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.split_drag = None;
                    this.bottom_drag = None;
                    this.row_panel.drag = None;
                    this.ai.drag = None;
                }),
            )
            .on_action(cx.listener(Self::on_toggle_palette))
            .on_action(cx.listener(Self::on_quick_open))
            .on_action(cx.listener(Self::on_close_overlay))
            .on_action(cx.listener(Self::on_new_connection))
            .on_action(cx.listener(Self::on_quick_connect))
            .on_action(cx.listener(Self::on_test_action))
            .on_action(cx.listener(Self::on_save_action))
            .on_action(cx.listener(Self::on_connect_action))
            .on_action(cx.listener(|this, _: &ConnectRecent1, w, cx| this.on_recent(0, w, cx)))
            .on_action(cx.listener(|this, _: &ConnectRecent2, w, cx| this.on_recent(1, w, cx)))
            .on_action(cx.listener(|this, _: &ConnectRecent3, w, cx| this.on_recent(2, w, cx)))
            .on_action(cx.listener(|this, _: &ConnectRecent4, w, cx| this.on_recent(3, w, cx)))
            .on_action(cx.listener(|this, _: &ConnectRecent5, w, cx| this.on_recent(4, w, cx)))
            .on_action(cx.listener(|this, _: &NewSqlTab, w, cx| this.open_sql_tab(w, cx)))
            .on_action(cx.listener(|this, _: &RunCurrent, w, cx| {
                this.run_action(crate::sql::RunScope::Current, w, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenConnections, _, cx| this.toggle_conn_manager(cx)))
            .on_action(cx.listener(|this, _: &GridEdit, w, cx| {
                // Enter edits the framed cell in the Structure / Index views too.
                if let Some(WorkspaceTab::Grid(g)) =
                    this.active_tab.and_then(|ix| this.tabs.get(ix))
                {
                    match (g.view, g.structure.clone(), g.indexes.clone()) {
                        (TabView::Structure, Some(st), _) => {
                            st.update(cx, |st, cx| {
                                let cell = st.selected_cell();
                                st.delegate_mut().enter_edit(cell, w, cx);
                            });
                            return;
                        }
                        (TabView::Index, _, Some(st)) => {
                            st.update(cx, |st, cx| {
                                let cell = st.selected_cell();
                                st.delegate_mut().enter_edit(cell, w, cx);
                            });
                            return;
                        }
                        _ => {}
                    }
                }
                this.with_active_grid(w, cx, |st, w, cx| {
                    if let Some((r, c)) = st.selected_cell() {
                        st.delegate_mut().begin_edit(r, c, w, cx);
                    }
                })
            }))
            .on_action(cx.listener(|this, _: &GridInsertRow, w, cx| {
                this.with_active_grid(w, cx, |st, w, cx| {
                    st.delegate_mut().add_row(w, cx);
                })
            }))
            .on_action(cx.listener(|this, _: &GridDuplicateRow, w, cx| {
                this.with_active_grid(w, cx, |st, w, cx| {
                    let row = st.selected_cell().map(|(r, _)| r).or(st.selected_row());
                    if let Some(r) = row {
                        st.delegate_mut().duplicate_row(r, w, cx);
                    }
                })
            }))
            .on_action(cx.listener(|this, _: &GridCopy, w, cx| this.grid_copy(w, cx)))
            .on_action(cx.listener(|this, _: &GridCopyCells, w, cx| this.grid_copy(w, cx)))
            .on_action(cx.listener(|this, _: &GridPaste, w, cx| this.grid_paste(w, cx)))
            .on_action(cx.listener(|this, _: &GridSetNull, w, cx| {
                this.with_active_grid(w, cx, |st, _, cx| {
                    if let Some((r, c)) = st.selected_cell() {
                        st.delegate_mut().set_null(r, c);
                        cx.notify();
                    }
                })
            }))
            .on_action(cx.listener(|this, _: &GridEditNext, w, cx| {
                if let Some(WorkspaceTab::Grid(g)) =
                    this.active_tab.and_then(|ix| this.tabs.get(ix))
                {
                    match (g.view, g.structure.clone(), g.indexes.clone()) {
                        (TabView::Structure, Some(st), _) => {
                            st.update(cx, |st, cx| {
                                st.delegate_mut().edit_neighbour(1, w, cx);
                                // The red frame follows the editor.
                                if let Some((r, c)) = st.delegate().editing_cell() {
                                    st.set_selected_cell(r, c, cx);
                                }
                            });
                            return;
                        }
                        (TabView::Index, _, Some(st)) => {
                            st.update(cx, |st, cx| {
                                st.delegate_mut().edit_neighbour(1, w, cx);
                                // The red frame follows the editor.
                                if let Some((r, c)) = st.delegate().editing_cell() {
                                    st.set_selected_cell(r, c, cx);
                                }
                            });
                            return;
                        }
                        _ => {}
                    }
                }
                this.with_active_grid(w, cx, |st, w, cx| {
                    st.delegate_mut().edit_neighbour(1, w, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &GridEditPrev, w, cx| {
                if let Some(WorkspaceTab::Grid(g)) =
                    this.active_tab.and_then(|ix| this.tabs.get(ix))
                {
                    match (g.view, g.structure.clone(), g.indexes.clone()) {
                        (TabView::Structure, Some(st), _) => {
                            st.update(cx, |st, cx| {
                                st.delegate_mut().edit_neighbour(-1, w, cx);
                                // The red frame follows the editor.
                                if let Some((r, c)) = st.delegate().editing_cell() {
                                    st.set_selected_cell(r, c, cx);
                                }
                            });
                            return;
                        }
                        (TabView::Index, _, Some(st)) => {
                            st.update(cx, |st, cx| {
                                st.delegate_mut().edit_neighbour(-1, w, cx);
                                // The red frame follows the editor.
                                if let Some((r, c)) = st.delegate().editing_cell() {
                                    st.set_selected_cell(r, c, cx);
                                }
                            });
                            return;
                        }
                        _ => {}
                    }
                }
                this.with_active_grid(w, cx, |st, w, cx| {
                    st.delegate_mut().edit_neighbour(-1, w, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &PrevPage, w, cx| {
                if let Some(ix) = this.active_tab {
                    this.step_page(ix, -1, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &NextPage, w, cx| {
                if let Some(ix) = this.active_tab {
                    this.step_page(ix, 1, w, cx)
                }
            }))
            // ⌘Z / ⇧⌘Z: text fields handle these themselves (deeper focus);
            // anywhere else they walk the pending changes.
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Undo, w, cx| {
                    this.undo_changes(false, w, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Redo, w, cx| {
                    this.undo_changes(true, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &BackupDatabase, _, cx| {
                if this.supports("Backup", |c| c.backup, cx) {
                    this.open_backup(crate::backup::Mode::Backup, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RestoreDatabase, _, cx| {
                if this.supports("Restore", |c| c.backup, cx) {
                    this.open_backup(crate::backup::Mode::Restore, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &StopQuery, _, cx| this.stop_query(cx)))
            .on_action(cx.listener(|this, _: &RunAll, w, cx| {
                this.run_action(crate::sql::RunScope::All, w, cx)
            }))
            .on_action(cx.listener(|this, _: &RefreshActive, _, cx| this.refresh_active_tab(cx)))
            .on_action(cx.listener(|this, _: &SaveChanges, w, cx| this.save_changes(w, cx)))
            .on_action(cx.listener(|this, _: &DeleteSelection, w, cx| this.delete_selection(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleFilters, w, cx| this.toggle_filters(w, cx)))
            .on_action(cx.listener(|this, _: &ShowCompletions, w, cx| this.show_completions(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleRowDetail, _, cx| this.toggle_row_detail(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleAiPanel, window, cx| this.toggle_ai_panel(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SendToChat, window, cx| {
                    this.send_active_to_chat(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.cycle_tab(1, cx)))
            .on_action(cx.listener(|this, _: &ProcessList, w, cx| {
                if this.supports("The process list", |c| c.processes, cx) {
                    this.open_process_list(w, cx)
                }
            }))
            .on_action(
                cx.listener(|this, _: &AuditColumnsLastAll, w, cx| this.audit_last_all(w, cx)),
            )
            .on_action(cx.listener(|this, _: &AuditColumnsList, w, cx| this.open_audit_list(w, cx)))
            .on_action(cx.listener(|this, _: &SearchInDatabase, w, cx| {
                if this.supports("Search in database", |c| c.sql, cx) {
                    this.open_db_search(w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &UserManagement, w, cx| {
                if this.supports("User management", |c| c.roles, cx) {
                    this.open_user_mgmt(w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SplitPaneRight, w, cx| this.toggle_split(w, cx)))
            .on_action(cx.listener(|this, _: &NextPane, _, cx| {
                let p = 1 - this.split_focus;
                this.focus_pane(p, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleResultsPane, _, cx| {
                this.results_hidden = !this.results_hidden;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ShowAllTabs, w, cx| {
                this.open_name_picker(crate::palette::PaletteMode::Tabs, w, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenSqlFile, w, cx| this.open_sql_file(w, cx)))
            .on_action(cx.listener(|this, _: &SaveQueryAs, w, cx| this.save_query_as(w, cx)))
            .on_action(cx.listener(|this, _: &ImportCsv, w, cx| this.import_file(false, w, cx)))
            .on_action(cx.listener(|this, _: &ImportJson, w, cx| this.import_file(true, w, cx)))
            .on_action(cx.listener(|this, _: &ImportSqlDump, w, cx| this.import_sql_dump(w, cx)))
            .on_action(
                cx.listener(|this, _: &ImportDockerCompose, w, cx| {
                    this.import_docker_compose(w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ImportSshConfig, _, cx| this.import_ssh_config(cx)))
            .on_action(cx.listener(|this, _: &InstalledTools, w, cx| this.open_installed(w, cx)))
            .on_action(
                cx.listener(|this, _: &NewWorkspace, window, cx| this.new_workspace(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ExportTables, _, cx| this.export_tables(cx)))
            .on_action(
                cx.listener(|this, _: &ExportActiveTable, w, cx| this.export_active_table(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleLineComment, w, cx| this.toggle_line_comment(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleBlockComment, w, cx| this.toggle_block_comment(w, cx)),
            )
            .on_action(cx.listener(|this, _: &MakeUpperCase, w, cx| {
                this.transform_selection(editor_cmds::CaseTransform::Upper, w, cx)
            }))
            .on_action(cx.listener(|this, _: &MakeLowerCase, w, cx| {
                this.transform_selection(editor_cmds::CaseTransform::Lower, w, cx)
            }))
            .on_action(cx.listener(|this, _: &Capitalize, w, cx| {
                this.transform_selection(editor_cmds::CaseTransform::Capitalize, w, cx)
            }))
            .on_action(cx.listener(|this, _: &IncreaseFontSize, _, cx| this.step_font_size(1., cx)))
            .on_action(
                cx.listener(|this, _: &DecreaseFontSize, _, cx| this.step_font_size(-1., cx)),
            )
            .on_action(cx.listener(|this, _: &ResetFontSize, _, cx| this.step_font_size(0., cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.cycle_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &TabAt6, _, cx| this.tab_at(5, cx)))
            .on_action(cx.listener(|this, _: &TabAt7, _, cx| this.tab_at(6, cx)))
            .on_action(cx.listener(|this, _: &TabAt8, _, cx| this.tab_at(7, cx)))
            .on_action(cx.listener(|this, _: &TabAtLast, _, cx| this.tab_at(8, cx)))
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.navigate_tabs(true, cx)))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.navigate_tabs(false, cx)))
            .on_action(cx.listener(|this, _: &ReloadWorkspace, _, cx| this.reload_workspace(cx)))
            .on_action(cx.listener(|this, _: &Reconnect, _, cx| this.reconnect(cx)))
            .on_action(cx.listener(|this, _: &CloseAllTabs, w, cx| {
                this.close_tabs(0, TabsToClose::All, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &DiscardChanges, w, cx| this.discard_changes_guarded(w, cx)),
            )
            .on_action(cx.listener(|this, _: &PreviewChanges, w, cx| this.preview_changes(w, cx)))
            .on_action(cx.listener(|this, _: &OpenDatabase, w, cx| {
                this.open_name_picker(crate::palette::PaletteMode::Databases, w, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenConnection, w, cx| {
                this.open_name_picker(crate::palette::PaletteMode::Connections, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleConsole, _, cx| {
                this.toggle_bottom_panel(panels::BottomPanel::Console, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleProblems, _, cx| {
                this.toggle_bottom_panel(panels::BottomPanel::Problems, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowHistory, _, cx| {
                this.toggle_bottom_panel(panels::BottomPanel::History, cx)
            }))
            .on_action(cx.listener(|this, _: &Disconnect, w, cx| this.disconnect_guarded(w, cx)))
            .on_action(cx.listener(|this, _: &ShowTablesPanel, _, cx| {
                this.show_panel(SidebarPanel::Tables, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowViewsPanel, _, cx| {
                this.show_panel(SidebarPanel::Views, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowFunctionsPanel, _, cx| {
                this.show_panel(SidebarPanel::Functions, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ShowData, w, cx| {
                if let Some(ix) = this.active_tab {
                    this.set_tab_view(ix, TabView::Data, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowStructure, w, cx| {
                if let Some(ix) = this.active_tab {
                    this.set_tab_view(ix, TabView::Structure, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseTab, w, cx| {
                match this.active_tab {
                    Some(ix) => this.close_tab_guarded(ix, w, cx),
                    // ⌘W with no tab left closes the window, as on any Mac.
                    None => {
                        if this.on_close_request(w, cx) {
                            w.remove_window();
                        }
                    }
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(t.colors.background)
            .text_color(t.colors.foreground)
            .font_family(crate::settings::ui_font())
            .child(self.render_title_bar(cx))
            .child(match self.screen {
                AppScreen::Connection => self.render_connection(cx).into_any_element(),
                AppScreen::Workspace => self.render_workspace(window, cx).into_any_element(),
                AppScreen::Server => div()
                    .flex_1()
                    .min_h_0()
                    .children(self.server.clone())
                    .children(self.cluster.clone())
                    .children(self.storage.clone())
                    .children(self.local.clone().filter(|_| self.local_shown()))
                    .into_any_element(),
            })
            .when(self.screen == AppScreen::Workspace, |d| {
                d.child(self.render_status_bar(cx))
            })
            // Overlays paint after the grid's late-painted cell handles.
            .when_some(
                self.conn_manager.then(|| self.render_conn_manager(cx)),
                |this, m| this.child(gpui::deferred(m).with_priority(4)),
            )
            // Local Services and New Workspace are popups too: the page
            // beside the sidebar is for workspaces alone.
            .when_some(
                self.servers.shown().then(|| self.render_servers_page(cx)),
                |this, m| this.child(gpui::deferred(m).with_priority(4)),
            )
            .when_some(
                self.installed.shown().then(|| self.render_installed(cx)),
                |this, m| this.child(gpui::deferred(m).with_priority(4)),
            )
            .when_some(
                self.ws_new.is_some().then(|| self.render_new_workspace(cx)),
                |this, m| this.child(gpui::deferred(m).with_priority(4)),
            )
            .when_some(
                self.migrate.is_some().then(|| self.render_migrate(cx)),
                |this, m| this.child(gpui::deferred(m).with_priority(4)),
            )
            // (Not deferred: the palette's command list dispatches its rows'
            // actions through the regular element tree.)
            .when_some(
                self.palette.is_some().then(|| self.render_palette(cx)),
                |this, p| this.child(p),
            )
            .when(self.users.is_some(), |this| {
                this.child(gpui::deferred(self.render_user_mgmt(cx)).with_priority(4))
            })
            .when(self.db_search.is_some(), |this| {
                this.child(gpui::deferred(self.render_db_search(cx)).with_priority(4))
            })
            .when(self.processes.is_some(), |this| {
                this.child(gpui::deferred(self.render_process_list(cx)).with_priority(4))
            })
            .when(self.preview.is_some(), |this| {
                this.child(gpui::deferred(self.render_preview(cx)).with_priority(4))
            })
            .when(self.audit_list.is_some(), |this| {
                this.child(gpui::deferred(self.render_audit_list(cx)).with_priority(4))
            })
            .children(gpui_kit::component::Root::render_notification_layer(
                window, cx,
            ))
    }
}

/// Editor-style type scale for the welcome screen: `px16` is a size on a
/// 16px base, scaled so the base is the UI font size (14 → ×0.875).
fn zrem(px16: f32) -> Pixels {
    crate::ui::zrem(px16)
}

/// Shorten `SELECT version()` output to the human part.
pub(crate) fn short_version(full: &str) -> String {
    let first = full.split(',').next().unwrap_or(full).trim();
    if first.len() > 90 {
        format!("{}…", &first[..90])
    } else {
        first.to_string()
    }
}

/// 1234567 -> "1,234,567" for the status bar.
pub(crate) fn fmt_int(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// A right-side panel takes its room over a moment when it opens, so it
/// slides in from the window's edge and the content beside it gives way.
fn side_panel_in(id: &'static str, width: f32, panel: impl IntoElement) -> impl IntoElement {
    use gpui_kit::AnimationExt as _;
    div().flex_none().h_full().child(panel).with_animation(
        id,
        gpui_kit::Animation::new(std::time::Duration::from_millis(200))
            .with_easing(gpui_kit::ease_out_quint()),
        move |slot, t| slot.w(px(width * t)),
    )
}
