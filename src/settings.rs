//! User preferences + the Settings window (⌘,).
//!
//! Prefs live in `~/Library/Application Support/database/settings.json` and in a
//! process-wide `RwLock`, so render code reads fonts with plain functions
//! ([`ui_font`], [`table_font`], …) without threading `cx` through.
//! Every change is saved immediately and applied live to all windows.

use std::sync::{LazyLock, RwLock};

use crate::ui::icon::IconName;
use crate::ui::select::{Chosen, Select, SelectState};
use crate::ui::settings::{Control, Group, Item, Page, Settings, SettingsState};
use crate::ui::theme::ActiveTheme as _;
use gpui::*;
use serde::{Deserialize, Serialize};

use crate::themes;

/// Which theme slot is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    /// Follow macOS light / dark.
    #[default]
    System,
    Light,
    Dark,
    /// Follow the Omarchy desktop's active theme (colors and light / dark).
    Omarchy,
}

impl Appearance {
    pub const ALL: [Appearance; 4] = [
        Appearance::System,
        Appearance::Light,
        Appearance::Dark,
        Appearance::Omarchy,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
            Appearance::Omarchy => crate::omarchy::NAME,
        }
    }

    fn from_label(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|a| a.label() == s)
            .unwrap_or_default()
    }

    /// Modes offered in the pickers: "Omarchy" only where Omarchy's theme
    /// exists (or it is the current choice).
    pub fn available() -> Vec<Appearance> {
        let current = get().appearance;
        Self::ALL
            .into_iter()
            .filter(|a| *a != Appearance::Omarchy || *a == current || crate::omarchy::detected())
            .collect()
    }

    /// Default mode: follow Omarchy's theme when it is there.
    fn initial() -> Self {
        if crate::omarchy::detected() {
            Appearance::Omarchy
        } else {
            Appearance::System
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub appearance: Appearance,
    /// Theme used in light mode / dark mode (chosen separately).
    pub light_theme: String,
    pub dark_theme: String,
    /// Pre-mode single `theme` from older settings files (migrated on load).
    #[serde(rename = "theme", skip_serializing)]
    legacy_theme: Option<String>,
    /// Interface font. Its size is the rem base, so it scales the whole UI
    /// .
    pub ui_font_family: String,
    pub ui_font_size: f32,
    /// Data grid and structure view. Its size is the SQL editor's too.
    pub table_font_family: String,
    pub table_font_size: f32,
    /// SQL editor and other code (console, history, query previews).
    pub editor_font_family: String,
    /// The editor's text size. A file from before it had one of its own
    /// (0 here) takes the grid's, which it used to share.
    #[serde(default)]
    pub editor_font_size: f32,
    /// How much room rows, bars and tabs get: see [`DENSITIES`].
    pub density: String,
    /// Which generation of default fonts this file has seen: an older file
    /// still naming the previous default moves to the current ones once.
    #[serde(default)]
    font_defaults: u32,
    // ---- general ----
    /// Reconnect to the last connection when the app starts.
    pub reopen_last: bool,
    /// `statement_timeout` for new connections, seconds (0 = none).
    pub query_timeout_secs: u32,
    /// Linux renderer device ID (four hexadecimal digits); empty = automatic.
    pub gpu_device: String,
    // ---- SQL editor ----
    pub editor_line_numbers: bool,
    pub editor_soft_wrap: bool,
    pub editor_tab_size: u32,
    /// Keyword completions insert UPPERCASE.
    pub editor_uppercase_keywords: bool,
    // ---- data grid ----
    pub grid_stripes: bool,
    pub null_text: String,
    // ---- safe mode ----
    /// Ask before DROP / TRUNCATE / ALTER and UPDATE / DELETE without WHERE.
    pub confirm_destructive: bool,
    /// Ask before ⌘S writes pending changes, and before the SQL editor runs
    /// a statement that writes (INSERT / UPDATE / DELETE / DDL).
    pub confirm_save: bool,
    /// Accent (primary) color name, see [`ACCENTS`]; "Theme" = the theme's own.
    pub accent: String,
    // ---- sidebar ----
    /// How the home page is laid out: see [`LAUNCHERS`].
    pub launcher: String,
    /// What the left sidebar lists: see [`SIDEBAR_LAYOUTS`].
    pub sidebar_layout: String,
    /// Connection groups folded in the "Connections tree" sidebar.
    pub sidebar_collapsed_groups: Vec<String>,
    /// Gather tables that share a name prefix (`ai_…`) under one folder.
    pub sidebar_group_by_prefix: bool,
    /// The prefixes that group, as typed (`ai_, bill_`); empty = every
    /// prefix two or more tables share. See [`crate::objects::parse_prefixes`].
    pub sidebar_group_prefixes: String,
    /// Columns kept at the end of a table, in this order (crate::audit).
    pub audit_columns: String,
    /// The editor a workspace's new code links open in: see
    /// [`DEFAULT_EDITORS`] ("Automatic" = whichever is installed).
    pub default_editor: String,
    // ---- filter bar defaults (its ☰ menu) ----
    /// Column picker order: "Table order" | "Alphabetical".
    pub filter_column_sort: String,
    /// New filter row's column: "First column" | "Primary key" | "Raw SQL".
    pub filter_default_column: String,
    /// New filter row's operator label (`=`, `Contains`, …).
    pub filter_default_operator: String,
    /// New filter rows start enabled.
    pub filter_default_enabled: bool,
    /// Grid order when no column is sorted: "Primary key ascending" |
    /// "Primary key descending" | "None".
    pub default_table_sort: String,
    // ---- AI panel ----
    /// The agent new chats start with (registry id or `custom:<name>`).
    pub agent: String,
    /// The language spoken into the microphone ("ta_IN"); empty: English.
    pub speech_language: String,
    /// Agents added by hand: name → command, args, env.
    pub agent_servers: std::collections::BTreeMap<String, crate::acp_registry::CustomAgent>,
    /// Per agent, the session options picked last (model, mode, …), applied
    /// to new chats: agent id → option id → value.
    pub agent_config:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, serde_json::Value>>,
}

pub const FILTER_COLUMN_SORTS: [&str; 2] = ["Table order", "Alphabetical"];
pub const FILTER_DEFAULT_COLUMNS: [&str; 3] = ["First column", "Primary key", "Raw SQL"];
pub const TABLE_SORTS: [&str; 3] = ["Primary key ascending", "Primary key descending", "None"];
/// Sidebar layouts: the connected database's objects only, or every saved
/// connection (grouped) with the connected one's objects nested under it.
pub const LAUNCHERS: [&str; 4] = ["Two Panes", "Recent", "Cards", "Search"];

/// One of [`LAUNCHERS`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Launcher {
    Panes,
    Recent,
    Cards,
    Search,
}

pub fn launcher() -> Launcher {
    with(|p| match p.launcher.as_str() {
        "Recent" => Launcher::Recent,
        "Cards" => Launcher::Cards,
        "Search" => Launcher::Search,
        _ => Launcher::Panes,
    })
}

pub const SIDEBAR_LAYOUTS: [&str; 2] = ["Objects", "Connections tree"];

/// Editors for a workspace's code links; "Automatic" takes whichever is
/// installed (VSCodium first).
pub const DEFAULT_EDITORS: [&str; 3] = ["Automatic", "VSCodium", "Visual Studio Code"];

/// Row density choices and the factor each gives row, bar and tab
/// heights (the middle one is the density the app was tuned for).
pub const DENSITIES: [(&str, f32); 3] = [("Compact", 0.88), ("Default", 1.), ("Comfortable", 1.16)];

/// Accent choices (dark, light variant). "Theme" keeps the theme's own.
pub const ACCENTS: &[(&str, u32, u32)] = &[
    ("Theme", 0, 0),
    ("Teal", 0x2EB8A6, 0x0F8C7E),
    ("Blue", 0x4A90F0, 0x2F6FE0),
    ("Violet", 0x9B7CF4, 0x6D4FD8),
    // No orange / red / green: those mark edited / deleted / added rows.
    ("Magenta", 0xD66BD0, 0xA83AA0),
    ("Sky", 0x3FB6E8, 0x0B7CB0),
];

pub const UI_SIZE_RANGE: (f32, f32) = (10., 20.);
pub const TABLE_SIZE_RANGE: (f32, f32) = (9., 24.);

impl Default for Prefs {
    fn default() -> Self {
        Self {
            appearance: Appearance::initial(),
            light_theme: themes::DEFAULT_LIGHT.to_string(),
            dark_theme: themes::DEFAULT_DARK.to_string(),
            legacy_theme: None,
            ui_font_family: crate::theme::UI_FONT.to_string(),
            ui_font_size: 14.,
            table_font_family: crate::theme::TABLE_FONT.to_string(),
            table_font_size: 13.,
            editor_font_family: crate::theme::EDITOR_FONT.to_string(),
            editor_font_size: 13.,
            density: DENSITIES[1].0.into(),
            font_defaults: FONT_DEFAULTS,
            reopen_last: true,
            query_timeout_secs: 0,
            gpu_device: String::new(),
            editor_line_numbers: true,
            editor_soft_wrap: false,
            editor_tab_size: 4,
            editor_uppercase_keywords: false,
            grid_stripes: true,
            null_text: "NULL".to_string(),
            confirm_destructive: true,
            confirm_save: false,
            accent: "Theme".to_string(),
            launcher: LAUNCHERS[0].into(),
            sidebar_layout: SIDEBAR_LAYOUTS[0].into(),
            sidebar_collapsed_groups: Vec::new(),
            sidebar_group_by_prefix: true,
            sidebar_group_prefixes: String::new(),
            audit_columns: crate::audit::DEFAULT.to_string(),
            default_editor: DEFAULT_EDITORS[0].into(),
            filter_column_sort: FILTER_COLUMN_SORTS[0].into(),
            filter_default_column: FILTER_DEFAULT_COLUMNS[0].into(),
            filter_default_operator: "=".into(),
            filter_default_enabled: true,
            default_table_sort: TABLE_SORTS[0].into(),
            agent: "claude-acp".into(),
            speech_language: String::new(),
            agent_servers: Default::default(),
            agent_config: Default::default(),
        }
    }
}

impl Prefs {
    fn sanitized(mut self) -> Self {
        let d = Prefs::default();
        if let Some(old) = self.legacy_theme.take() {
            if themes::names(true).contains(&old.as_str()) {
                self.light_theme = old;
            } else {
                self.dark_theme = old;
            }
        }
        // The built-in themes carried the app's earlier names.
        for theme in [&mut self.light_theme, &mut self.dark_theme] {
            if let Some(rest) = theme
                .strip_prefix("Database ")
                .or_else(|| theme.strip_prefix("Workspace "))
            {
                *theme = format!("Thumbi {rest}");
            }
        }
        if !themes::names(true).contains(&self.light_theme.as_str()) {
            self.light_theme = d.light_theme;
        }
        if !themes::names(false).contains(&self.dark_theme.as_str()) {
            self.dark_theme = d.dark_theme;
        }
        if self.font_defaults < FONT_DEFAULTS {
            self.font_defaults = FONT_DEFAULTS;
            // Still on the font that used to be the default everywhere.
            let old = crate::theme::EMBEDDED_FONT;
            if self.ui_font_family == old {
                self.ui_font_family = d.ui_font_family.clone();
            }
            if self.table_font_family == old {
                self.table_font_family = d.table_font_family.clone();
            }
        }
        if self.ui_font_family.trim().is_empty() {
            self.ui_font_family = d.ui_font_family;
        }
        if self.table_font_family.trim().is_empty() {
            self.table_font_family = d.table_font_family;
        }
        if self.editor_font_family.trim().is_empty() {
            self.editor_font_family = d.editor_font_family;
        }
        self.ui_font_size = self
            .ui_font_size
            .round()
            .clamp(UI_SIZE_RANGE.0, UI_SIZE_RANGE.1);
        if !ACCENTS.iter().any(|(n, _, _)| *n == self.accent) {
            self.accent = d.accent.clone();
        }
        if !DEFAULT_EDITORS.contains(&self.default_editor.as_str()) {
            self.default_editor = d.default_editor.clone();
        }
        if !LAUNCHERS.contains(&self.launcher.as_str()) {
            self.launcher = d.launcher.clone();
        }
        if !SIDEBAR_LAYOUTS.contains(&self.sidebar_layout.as_str()) {
            self.sidebar_layout = d.sidebar_layout.clone();
        }
        self.editor_tab_size = self.editor_tab_size.clamp(1, 8);
        self.query_timeout_secs = self.query_timeout_secs.min(86_400);
        if self.gpu_device.len() != 4 || !self.gpu_device.bytes().all(|c| c.is_ascii_hexdigit()) {
            self.gpu_device.clear();
        }
        if self.null_text.trim().is_empty() {
            self.null_text = d.null_text.clone();
        }
        self.table_font_size = self
            .table_font_size
            .round()
            .clamp(TABLE_SIZE_RANGE.0, TABLE_SIZE_RANGE.1);
        if self.editor_font_size <= 0. {
            self.editor_font_size = self.table_font_size;
        }
        self.editor_font_size = self
            .editor_font_size
            .round()
            .clamp(TABLE_SIZE_RANGE.0, TABLE_SIZE_RANGE.1);
        if !DENSITIES.iter().any(|(n, _)| *n == self.density) {
            self.density = d.density.clone();
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{Prefs, SIDEBAR_LAYOUTS};

    #[test]
    fn the_old_default_font_moves_to_the_system_fonts_once() {
        // A settings file from before the system fonts became the default.
        let old: Prefs =
            serde_json::from_str(r#"{"ui_font_family":"Pravka","table_font_family":"Pravka"}"#)
                .unwrap();
        let p = old.sanitized();
        assert_eq!(p.ui_font_family, "System");
        assert_eq!(p.table_font_family, "System");
        assert!(!p.editor_font_family.is_empty());
        // Picked again afterwards, it stays.
        let chosen = Prefs {
            ui_font_family: "Pravka".into(),
            ..p
        }
        .sanitized();
        assert_eq!(chosen.ui_font_family, "Pravka");
    }

    #[test]
    fn new_appearance_settings_leave_an_older_file_as_it_looked() {
        // Before the editor had a size of its own it used the grid's.
        let old: Prefs =
            serde_json::from_str(r#"{"table_font_size": 16, "accent": "Teal"}"#).unwrap();
        let p = old.sanitized();
        assert_eq!((p.editor_font_size, p.density.as_str()), (16., "Default"));
        assert_eq!(p.accent, "Teal");
        // A size of its own stays, and an unknown density is the default.
        let own: Prefs =
            serde_json::from_str(r#"{"editor_font_size": 12, "density": "Roomy"}"#).unwrap();
        let p = own.sanitized();
        assert_eq!((p.editor_font_size, p.density.as_str()), (12., "Default"));
        // New installs keep each theme's own accent.
        assert_eq!(Prefs::default().accent, "Theme");
    }

    #[test]
    fn gpu_preference_accepts_only_pci_device_ids() {
        let mut prefs = Prefs {
            gpu_device: "2520".into(),
            ..Prefs::default()
        };
        assert_eq!(prefs.clone().sanitized().gpu_device, "2520");
        prefs.gpu_device = "not-a-device".into();
        assert!(prefs.sanitized().gpu_device.is_empty());
    }

    #[test]
    fn launcher_defaults_to_two_panes_and_rejects_unknown() {
        // A file from before there was a choice.
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p.sanitized().launcher, "Two Panes");
        let p: Prefs = serde_json::from_str(r#"{"launcher": "Carousel"}"#).unwrap();
        assert_eq!(p.sanitized().launcher, "Two Panes");
        let p: Prefs = serde_json::from_str(r#"{"launcher": "Cards"}"#).unwrap();
        assert_eq!(p.sanitized().launcher, "Cards");
    }

    #[test]
    fn sidebar_layout_defaults_to_objects_and_rejects_unknown() {
        assert_eq!(Prefs::default().sidebar_layout, SIDEBAR_LAYOUTS[0]);
        let p: Prefs = serde_json::from_str(r#"{"sidebar_layout": "Sideways"}"#).unwrap();
        assert_eq!(p.sanitized().sidebar_layout, SIDEBAR_LAYOUTS[0]);
        let p: Prefs = serde_json::from_str(
            r#"{"sidebar_layout": "Connections tree", "sidebar_collapsed_groups": ["Acme"]}"#,
        )
        .unwrap();
        let p = p.sanitized();
        assert_eq!(p.sidebar_layout, SIDEBAR_LAYOUTS[1]);
        assert_eq!(p.sidebar_collapsed_groups, ["Acme"]);
    }
}

// Behind an `Arc`: render code reads settings per cell, a whole-struct clone
// each time would copy every string and map.
static PREFS: LazyLock<RwLock<std::sync::Arc<Prefs>>> =
    LazyLock::new(|| RwLock::new(std::sync::Arc::new(load())));
/// The font families as ready `SharedString`s (UI, table, editor).
type Fonts = (SharedString, SharedString, SharedString);
static FONTS: LazyLock<RwLock<Fonts>> = LazyLock::new(|| RwLock::new(fonts_of(&get())));

fn fonts_of(p: &Prefs) -> Fonts {
    use crate::theme::font_family;
    (
        font_family(&p.ui_font_family),
        font_family(&p.table_font_family),
        font_family(&p.editor_font_family),
    )
}

/// Bumped when the default fonts change (see `Prefs::font_defaults`).
const FONT_DEFAULTS: u32 = 1;

/// Read one field without cloning the struct.
fn with<R>(f: impl FnOnce(&Prefs) -> R) -> R {
    match PREFS.read() {
        Ok(p) => f(&p),
        Err(_) => f(&Prefs::default()),
    }
}

fn path() -> std::path::PathBuf {
    crate::db::connections_path().with_file_name("settings.json")
}

fn load() -> Prefs {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str::<Prefs>(&t).ok())
        .unwrap_or_default()
        .sanitized()
}

fn save(p: &Prefs) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_string_pretty(p) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&path, text) {
                log::warn!("settings save failed: {e}");
            }
        }
        Err(e) => log::warn!("settings serialize failed: {e}"),
    }
}

pub fn get() -> std::sync::Arc<Prefs> {
    PREFS.read().map(|p| p.clone()).unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn apply_gpu_preference() {
    let device = &get().gpu_device;
    if !device.is_empty() {
        // Called before GPUI starts and before any threads can read the environment.
        unsafe { std::env::set_var("ZED_DEVICE_ID", device) };
    }
}

#[cfg(target_os = "linux")]
fn gpu_options() -> Vec<(SharedString, SharedString)> {
    let mut options = vec![("".into(), "Automatic".into())];
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return options;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("renderD") {
            continue;
        }
        let Ok(id) = std::fs::read_to_string(entry.path().join("device/device")) else {
            continue;
        };
        let id = id.trim().trim_start_matches("0x");
        if id.len() != 4 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let vendor =
            std::fs::read_to_string(entry.path().join("device/vendor")).unwrap_or_default();
        let vendor = match vendor.trim() {
            "0x8086" => "Intel",
            "0x10de" => "NVIDIA",
            "0x1002" => "AMD",
            _ => "GPU",
        };
        let id = id.to_ascii_lowercase();
        if options.iter().any(|(value, _)| value.as_ref() == id) {
            continue;
        }
        options.push((id.clone().into(), format!("{vendor} GPU (0x{id})").into()));
    }
    options[1..].sort_by(|a, b| a.1.cmp(&b.1));
    options
}

/// Change a setting: save, re-apply the theme and redraw every window.
pub fn update(cx: &mut App, f: impl FnOnce(&mut Prefs)) {
    let mut p = (*get()).clone();
    f(&mut p);
    let p = p.sanitized();
    if p == *get() {
        return;
    }
    save(&p);
    if let Ok(mut fonts) = FONTS.write() {
        *fonts = fonts_of(&p);
    }
    if let Ok(mut w) = PREFS.write() {
        *w = std::sync::Arc::new(p);
    }
    crate::theme::apply(cx);
    cx.refresh_windows();
}

/// Is the light theme in effect right now (setting + macOS appearance)?
pub fn is_light(cx: &App) -> bool {
    let system = || {
        matches!(
            cx.window_appearance(),
            WindowAppearance::Light | WindowAppearance::VibrantLight
        )
    };
    match get().appearance {
        Appearance::Light => true,
        Appearance::Dark => false,
        Appearance::System => system(),
        // Without a readable Omarchy theme, behave like "System".
        Appearance::Omarchy => crate::omarchy::palette().map_or_else(system, |p| p.light),
    }
}

/// The theme in effect right now.
pub fn active_theme(cx: &App) -> String {
    let p = get();
    if p.appearance == Appearance::Omarchy && crate::omarchy::palette().is_some() {
        crate::omarchy::NAME.to_string()
    } else if is_light(cx) {
        p.light_theme.clone()
    } else {
        p.dark_theme.clone()
    }
}

/// Pick a theme from the palette: it goes into its own mode's slot, and the
/// appearance switches to that mode if it isn't showing already — so the
/// choice is always visible.
pub fn choose_theme(cx: &mut App, name: &str) {
    let light = themes::names(true).contains(&name);
    let showing_light = is_light(cx);
    update(cx, |p| {
        if light {
            p.light_theme = name.to_string();
        } else {
            p.dark_theme = name.to_string();
        }
        if light != showing_light || p.appearance == Appearance::Omarchy {
            p.appearance = if light {
                Appearance::Light
            } else {
                Appearance::Dark
            };
        }
    });
}

pub fn ui_font() -> SharedString {
    FONTS.read().map(|f| f.0.clone()).unwrap_or_default()
}

/// Row text in the chrome (sidebar rows, tab labels).
pub fn ui_text() -> f32 {
    // Editor label scale: 0.875 of the UI size (14 → 12.25).
    with(|p| p.ui_font_size) * 0.875
}

/// Compact density: one formula for every list row
/// and bar outside the data grid, scaling with the UI font size.
/// At the default 13px row text: row 22, bar 26, tab strip 30.
pub fn row_h() -> f32 {
    with(|p| {
        let density = DENSITIES
            .iter()
            .find(|(n, _)| *n == p.density)
            .map_or(1., |(_, f)| *f);
        ((p.ui_font_size - 1.) * 1.7 * density).round()
    })
}

/// Toolbars / status bars / segmented controls around lists.
pub fn bar_h() -> f32 {
    row_h() + 4.
}

pub fn tab_h() -> f32 {
    row_h() + 8.
}

pub fn table_font() -> SharedString {
    FONTS.read().map(|f| f.1.clone()).unwrap_or_default()
}

/// SQL editor and other code: monospace.
pub fn editor_font() -> SharedString {
    FONTS.read().map(|f| f.2.clone()).unwrap_or_default()
}

pub fn table_text() -> f32 {
    with(|p| p.table_font_size)
}

/// The sidebar lists every saved connection (grouped), not just the
/// connected database's objects.
pub fn connections_tree() -> bool {
    with(|p| p.sidebar_layout == SIDEBAR_LAYOUTS[1])
}

/// Is this connection group folded in the connections-tree sidebar?
/// The prefixes tables group under in the sidebar: None = grouping is off,
/// an empty list = every shared prefix.
pub fn group_prefixes() -> Option<Vec<String>> {
    with(|p| {
        p.sidebar_group_by_prefix
            .then(|| crate::objects::parse_prefixes(&p.sidebar_group_prefixes))
    })
}

pub fn group_collapsed(name: &str) -> bool {
    with(|p| p.sidebar_collapsed_groups.iter().any(|g| g == name))
}

/// Fold / unfold a connection group in the connections-tree sidebar.
pub fn toggle_group_collapsed(cx: &mut App, name: &str) {
    update(cx, |p| {
        if let Some(i) = p.sidebar_collapsed_groups.iter().position(|g| g == name) {
            p.sidebar_collapsed_groups.remove(i);
        } else {
            p.sidebar_collapsed_groups.push(name.to_string());
        }
    });
}

// ---------------------------------------------------------------------------
// Settings window
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OpenSettings(Option<(AnyWindowHandle, WeakEntity<SettingsState>)>);
impl Global for OpenSettings {}

type FontSelect = Entity<SelectState>;

pub struct SettingsWindow {
    focus: FocusHandle,
    pages: Entity<SettingsState>,
    /// Searchable pickers: a system has hundreds of families.
    ui_font: FontSelect,
    table_font: FontSelect,
    editor_font: FontSelect,
    _subs: Vec<Subscription>,
}

impl SettingsWindow {
    /// Open (or focus) the settings window.
    pub fn open(cx: &mut App) {
        Self::show(None, cx);
    }

    /// The same, at one of its pages.
    pub fn open_at(page: &'static str, cx: &mut App) {
        Self::show(Some(page), cx);
    }

    fn show(page: Option<&'static str>, cx: &mut App) {
        if let Some((handle, pages)) = cx.default_global::<OpenSettings>().0.clone()
            && cx
                .update_window(handle, |_, window, _| window.activate_window())
                .is_ok()
        {
            if let Some(page) = page {
                let _ = pages.update(cx, |pages, cx| pages.show(page, cx));
            }
            return;
        }
        let mut opened = None;
        let bounds = Bounds::centered(None, size(px(860.), px(600.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(560.), px(360.))),
                focus: !crate::background(),
                kind: crate::theme::secondary_window_kind(),
                ..crate::ui::titlebar::window_options()
            },
            |window, cx| {
                let view = cx.new(|cx| SettingsWindow::new(window, cx));
                let pages = view.read(cx).pages.clone();
                if let Some(page) = page {
                    pages.update(cx, |pages, cx| pages.show(page, cx));
                }
                opened = Some(pages.downgrade());
                view.read(cx).focus.clone().focus(window, cx);
                // Follow the system's light / dark with only this window
                // open, as the main window does.
                window
                    .observe_window_appearance(|_, cx| {
                        let mode = get().appearance;
                        if mode == Appearance::System
                            || (mode == Appearance::Omarchy && crate::omarchy::palette().is_none())
                        {
                            crate::theme::apply(cx);
                            cx.refresh_windows();
                        }
                    })
                    .detach();
                cx.new(|_| crate::ui::frame::Frame::new(view))
            },
        );
        match result {
            Ok(handle) => cx.set_global(OpenSettings(opened.map(|pages| (handle.into(), pages)))),
            Err(e) => log::warn!("settings window failed to open: {e}"),
        }
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fonts = font_options(cx);
        let p = get();
        let mut picker = |current: &str, set: fn(&mut Prefs, String)| {
            let ix = fonts.iter().position(|f| f.as_ref() == current);
            let state = cx.new(|cx| SelectState::new(fonts.clone(), ix, cx).searchable(window, cx));
            let sub = cx.subscribe(&state, move |_, _, ev: &Chosen, cx| {
                let Chosen(v) = ev;
                let v = v.to_string();
                update(cx, |p| set(p, v));
            });
            (state, sub)
        };
        let (ui_font, s1) = picker(&p.ui_font_family, |p, v| p.ui_font_family = v);
        let (table_font, s2) = picker(&p.table_font_family, |p, v| p.table_font_family = v);
        let (editor_font, s3) = picker(&p.editor_font_family, |p, v| p.editor_font_family = v);
        Self {
            focus: cx.focus_handle(),
            pages: cx.new(|cx| SettingsState::new(window, cx)),
            ui_font,
            table_font,
            editor_font,
            _subs: vec![s1, s2, s3],
        }
    }

    /// A font picker, which has its default back with the page's others.
    fn font(
        title: &'static str,
        state: &FontSelect,
        get: fn(&Prefs) -> &String,
        set: fn(&mut Prefs, String),
    ) -> Item {
        let default = get(&Prefs::default()).clone();
        let (shown, reset, same) = (state.clone(), state.clone(), default.clone());
        let control = Control::drawn(move |_, _| Select::new(&shown).small().w(px(200.))).on_reset(
            move |_| *get(&crate::settings::get()) != same,
            move |cx| {
                update(cx, |p| set(p, default.clone()));
                reset.update(cx, |s, cx| s.set_value(&default, cx));
            },
        );
        Item::new(title, control)
    }

    /// One appearance's themes as preview cards: each drawn in its own
    /// colors (page, text, accent and four syntax hues), the chosen one
    /// framed. Picking a card sets that appearance's theme; the Mode
    /// decides which of the two shows.
    fn theme_cards(light: bool) -> Item {
        use crate::theme::TextCaption as _;
        let cards = Control::drawn(move |_, cx| {
            let t = cx.theme();
            let (muted, border, accent, fg) =
                (t.muted_foreground, t.border, t.primary, t.foreground);
            let prefs = get();
            let chosen = if light {
                prefs.light_theme.clone()
            } else {
                prefs.dark_theme.clone()
            };
            let showing = is_light(cx) == light && prefs.appearance != Appearance::Omarchy
                || (prefs.appearance == Appearance::Omarchy
                    && crate::omarchy::palette().is_none()
                    && is_light(cx) == light);
            let cards = themes::all()
                .into_iter()
                .filter(|p| p.light == light)
                .map(|p| {
                    let c = |v: u32| -> Hsla { rgb(v).into() };
                    let picked = p.name == chosen;
                    let name = p.name;
                    div()
                        .id(SharedString::from(format!("theme-card-{name}")))
                        .w(px(132.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .cursor_pointer()
                        .child(
                            div()
                                .h(px(56.))
                                .rounded(crate::theme::RADIUS_MD)
                                .border_2()
                                .border_color(if picked { accent } else { border })
                                .bg(c(p.bg))
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .justify_between()
                                .child(
                                    div()
                                        .px_2()
                                        .pt_1p5()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(c(p.fg))
                                                .child("Aa"),
                                        )
                                        .child(div().size(px(10.)).rounded_full().bg(c(p.accent))),
                                )
                                .child(
                                    div()
                                        .h(px(16.))
                                        .px_2()
                                        .bg(c(p.surface))
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .children([p.keyword, p.string, p.number, p.function].map(
                                            |v| div().w(px(18.)).h(px(4.)).rounded_full().bg(c(v)),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_caption()
                                .truncate()
                                .text_color(if picked { fg } else { muted })
                                .child(name),
                        )
                        .on_click(move |_, _, cx| {
                            update(cx, |p| {
                                if light {
                                    p.light_theme = name.to_string();
                                } else {
                                    p.dark_theme = name.to_string();
                                }
                            })
                        })
                });
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_sm().child(if light {
                            "Light Theme"
                        } else {
                            "Dark Theme"
                        }))
                        .child(div().text_caption().text_color(muted).child(if showing {
                            "Showing now"
                        } else if light {
                            "Used in light mode"
                        } else {
                            "Used in dark mode"
                        })),
                )
                .child(div().flex().flex_wrap().gap_3().children(cards))
        });
        let title = if light { "Light Theme" } else { "Dark Theme" };
        Item::new(title, cards).wide()
    }

    /// Custom themes: copy the showing theme into a file to edit, open the
    /// folder, and say which files could not be read.
    fn custom_themes() -> Item {
        use crate::theme::TextCaption as _;
        use crate::ui::button::Button;
        let custom = Control::drawn(move |_, cx| {
            let t = cx.theme();
            let (muted, danger) = (t.muted_foreground, t.danger);
            let errors = themes::custom_errors();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_sm().child("Custom Themes"))
                                .child(div().text_caption().text_color(muted).child(
                                    "A theme is a JSON file in the themes folder. \
                                     Saving it re-themes the app.",
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .gap_2()
                                .child(
                                    Button::new("theme-duplicate")
                                        .small()
                                        .label("Duplicate Current Theme")
                                        .on_click(|_, _, cx| {
                                            let name = active_theme(cx);
                                            let of = themes::find(&name)
                                                .or_else(crate::omarchy::palette);
                                            let Some(of) = of else { return };
                                            if let Ok((name, path)) = themes::duplicate(of) {
                                                choose_theme(cx, &name);
                                                cx.reveal_path(&path);
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("theme-folder")
                                        .small()
                                        .label("Open Themes Folder")
                                        .on_click(|_, _, cx| {
                                            let dir = themes::themes_dir();
                                            let _ = std::fs::create_dir_all(&dir);
                                            cx.open_with_system(&dir);
                                        }),
                                ),
                        ),
                )
                .children(errors.into_iter().map(|(file, why)| {
                    div()
                        .text_caption()
                        .text_color(danger)
                        .child(format!("{file}: {why}"))
                }))
        });
        Item::new("Custom Themes", custom)
            .about("JSON file, themes folder")
            .wide()
    }

    /// The GitHub accounts signed in, and which one is shared.
    fn github_accounts() -> Item {
        use crate::github::account;
        use crate::github_sign_in::{self, SignInWindow};
        use crate::theme::TextCaption as _;
        use crate::ui::button::Button;
        use gpui::prelude::FluentBuilder as _;
        let accounts = Control::drawn(move |_, cx| {
            let t = cx.theme();
            let (muted, border) = (t.muted_foreground, t.border);
            let shared = account::shared().map(|a| a.id);
            let all = account::all();
            let none = all.is_empty();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .when(none, |d| {
                    d.child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("Nobody is signed in."),
                    )
                })
                .children(all.into_iter().enumerate().map(|(ix, a)| {
                    let is_shared = shared.as_ref() == Some(&a.id);
                    let (share, out, page) =
                        (a.id.clone(), a.clone(), account::permissions_page(&a));
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().truncate().text_sm().child(a.login.clone()))
                                .child(div().text_caption().text_color(muted).child(
                                    match is_shared {
                                        true => "Shared: every workspace without its own account",
                                        false => "Only the workspaces that chose it",
                                    },
                                )),
                        )
                        .when(!is_shared, |d| {
                            d.child(
                                Button::new(("github-share", ix))
                                    .small()
                                    .label("Make Shared")
                                    .on_click(move |_, window, cx| {
                                        if let Err(why) = account::share(&share) {
                                            say_why(why, window, cx);
                                        }
                                        github_sign_in::changed(cx);
                                    }),
                            )
                        })
                        .child(
                            Button::new(("github-permissions", ix))
                                .small()
                                .label("Permissions")
                                .tooltip(
                                    "On GitHub: what Thumbi may do, in which organisations, and \
                                     how to take it back",
                                )
                                .on_click(move |_, _, cx| cx.open_url(&page)),
                        )
                        .child(
                            Button::new(("github-sign-out", ix))
                                .small()
                                .label("Sign Out…")
                                .on_click(move |_, window, cx| sign_out(&out, window, cx)),
                        )
                }))
                .child(
                    div().flex().child(
                        Button::new("github-add")
                            .small()
                            .when(none, |b| b.primary())
                            .label(match shared.is_some() {
                                true => "Add Account…",
                                false => "Sign In the Shared Account…",
                            })
                            .on_click(move |_, _, cx| match shared.is_some() {
                                true => SignInWindow::open(
                                    "One more account, for the workspaces that choose it.".into(),
                                    false,
                                    std::rc::Rc::new(|_, _| {}),
                                    cx,
                                ),
                                false => SignInWindow::open_shared(|_| {}, cx),
                            }),
                    ),
                )
        });
        Item::new("Accounts", accounts)
            .about("sign in, sign out, shared account, token")
            .wide()
    }

    fn pages(&self) -> Vec<Page> {
        let general = Group::new("Startup & Connections")
            .item(switch(
                "Reopen Last Connection",
                "Connect to the last used database when the app starts.",
                |p| p.reopen_last,
                |p, v| p.reopen_last = v,
            ))
            .item(
                number(
                    "Query Timeout",
                    (0., 86_400.),
                    30.,
                    |p| p.query_timeout_secs as f32,
                    |p, v| p.query_timeout_secs = v as u32,
                )
                .about(
                    "Stops a query that runs longer than this many seconds. 0 never stops \
                     it. Applies after reconnecting.",
                ),
            );
        #[cfg(target_os = "linux")]
        let general = general.item(
            choice(
                "Graphics Device",
                gpu_options(),
                |p| &p.gpu_device,
                |p, v| p.gpu_device = v,
            )
            .about("GPU used for rendering. Restart Thumbi to apply."),
        );
        let theme = Group::new("Theme")
            .item(
                Item::new(
                    "Appearance",
                    Control::choice(
                        "Appearance",
                        names(Appearance::available().into_iter().map(|a| a.label())),
                        |_| get().appearance.label().into(),
                        |v, cx| update(cx, |p| p.appearance = Appearance::from_label(&v)),
                        Appearance::default().label(),
                    ),
                )
                .about("System follows your Mac's light or dark appearance."),
            )
            .item(
                choice(
                    "Accent Color",
                    names(ACCENTS.iter().map(|(n, _, _)| *n)),
                    |p| &p.accent,
                    |p, v| p.accent = v,
                )
                .about(
                    "The colour of buttons, focus rings and selections. “Theme” keeps each \
                     theme's own.",
                ),
            )
            .item(Self::theme_cards(true))
            .item(Self::theme_cards(false))
            .item(Self::custom_themes());
        let text = Group::new("Text and Density")
            .item(
                choice(
                    "Density",
                    names(DENSITIES.iter().map(|(n, _)| *n)),
                    |p| &p.density,
                    |p, v| p.density = v,
                )
                .about("Height of rows, bars and tabs, apart from the text size."),
            )
            .item(
                Self::font(
                    "Interface Font",
                    &self.ui_font,
                    |p| &p.ui_font_family,
                    |p, v| p.ui_font_family = v,
                )
                .about("Sidebar, tabs, title bar, menus and dialogs."),
            )
            .item(
                number(
                    "Interface Size",
                    UI_SIZE_RANGE,
                    1.,
                    |p| p.ui_font_size,
                    |p, v| p.ui_font_size = v,
                )
                .about("Scales the whole interface."),
            )
            .item(
                Self::font(
                    "Table Font",
                    &self.table_font,
                    |p| &p.table_font_family,
                    |p, v| p.table_font_family = v,
                )
                .about("Data grid and structure view."),
            )
            .item(
                number(
                    "Table Size",
                    TABLE_SIZE_RANGE,
                    1.,
                    |p| p.table_font_size,
                    |p, v| p.table_font_size = v,
                )
                .about("Column widths scale with it."),
            )
            .item(
                Self::font(
                    "Editor Font",
                    &self.editor_font,
                    |p| &p.editor_font_family,
                    |p, v| p.editor_font_family = v,
                )
                .about("SQL editor, JSON view, console, history and query previews."),
            )
            .item(number(
                "Editor Size",
                TABLE_SIZE_RANGE,
                1.,
                |p| p.editor_font_size,
                |p, v| p.editor_font_size = v,
            ));
        let home = Group::new("Launcher").item(
            choice(
                "Launcher Layout",
                names(LAUNCHERS.iter().copied()),
                |p| &p.launcher,
                |p, v| p.launcher = v,
            )
            .about(
                "The page Thumbi opens with. Two Panes shows one workspace beside the list, \
                 Recent starts with the connections used last, Cards lists every workspace's \
                 connections, and Search is for the keyboard.",
            ),
        );
        let layout = Group::new("Layout").item(
            choice(
                "Sidebar Layout",
                names(SIDEBAR_LAYOUTS.iter().copied()),
                |p| &p.sidebar_layout,
                |p, v| p.sidebar_layout = v,
            )
            .about(
                "Objects lists the connected database only. Connections tree lists every \
                 saved connection by group, with the connected one's objects nested under it.",
            ),
        );
        let grouping = Group::new("Grouping")
            .item(switch(
                "Group by Name Prefix",
                "Gather tables and collections that share a name prefix, such as \
                 ai_messages and ai_settings, under one folder. A prefix only one of them \
                 has makes no folder.",
                |p| p.sidebar_group_by_prefix,
                |p, v| p.sidebar_group_by_prefix = v,
            ))
            .item(
                text_field(
                    "Prefixes",
                    |p| &p.sidebar_group_prefixes,
                    |p, v| p.sidebar_group_prefixes = v,
                )
                .about(
                    "The prefixes to group, separated by commas: ai_, bill_. Leave empty to \
                     group every prefix.",
                ),
            );
        let workspaces = Group::new("Workspaces").item(
            choice(
                "Code Editor",
                names(DEFAULT_EDITORS.iter().copied()),
                |p| &p.default_editor,
                |p, v| p.default_editor = v,
            )
            .about(
                "The editor a workspace's linked folders and .code-workspace files open in. \
                 Each link can be changed to the other one.",
            ),
        );
        let editor = Group::new("Editor")
            .item(switch(
                "Line Numbers",
                "Show the gutter with line numbers.",
                |p| p.editor_line_numbers,
                |p, v| p.editor_line_numbers = v,
            ))
            .item(switch(
                "Soft Wrap",
                "Wrap long lines instead of scrolling sideways.",
                |p| p.editor_soft_wrap,
                |p, v| p.editor_soft_wrap = v,
            ))
            .item(
                number(
                    "Tab Size",
                    (1., 8.),
                    1.,
                    |p| p.editor_tab_size as f32,
                    |p, v| p.editor_tab_size = v as u32,
                )
                .about("Spaces per indent level."),
            )
            .item(switch(
                "Uppercase Keywords",
                "Completions insert SQL keywords in UPPERCASE.",
                |p| p.editor_uppercase_keywords,
                |p, v| p.editor_uppercase_keywords = v,
            ));
        let display = Group::new("Display")
            .item(switch(
                "Alternating Row Colors",
                "Stripe every other row.",
                |p| p.grid_stripes,
                |p, v| p.grid_stripes = v,
            ))
            .item(
                text_field("NULL Display", |p| &p.null_text, |p, v| p.null_text = v)
                    .about("The text shown in a cell that holds NULL."),
            );
        let order = Group::new("Column Order").item(
            text_field(
                "Audit Columns",
                |p| &p.audit_columns,
                |p, v| p.audit_columns = v,
            )
            .about(
                "Column names, separated by commas, that go last in a table in this order. \
                 A database can have its own list (Tools menu).",
            ),
        );
        let confirm = Group::new("Confirmations")
            .item(switch(
                "Confirm Dangerous Queries",
                "Ask before DROP, TRUNCATE, ALTER, or UPDATE / DELETE without WHERE.",
                |p| p.confirm_destructive,
                |p, v| p.confirm_destructive = v,
            ))
            .item(switch(
                "Confirm Before Saving",
                "Ask before saving pending changes, or before a query writes to the database.",
                |p| p.confirm_save,
                |p, v| p.confirm_save = v,
            ));
        vec![
            Page::new(
                "General",
                IconName::Settings2,
                "What happens at launch, and how long a query may run.",
            )
            .group(general),
            Page::new(
                "Appearance",
                IconName::Palette,
                "Light or dark, the theme, and the fonts and sizes used across the app.",
            )
            .group(theme)
            .group(text),
            Page::new(
                "Interface",
                IconName::PanelLeft,
                "The launcher, how the sidebar lists your databases, and which editor opens code.",
            )
            .group(home)
            .group(layout)
            .group(grouping)
            .group(workspaces),
            Page::new(
                "GitHub",
                IconName::GitPullRequest,
                "The shared account, and any that a workspace uses in its place.",
            )
            .group(Group::new("Accounts").item(Self::github_accounts())),
            Page::new(
                "SQL Editor",
                IconName::SquareTerminal,
                "How the query editor looks and how it types for you.",
            )
            .group(editor),
            Page::new(
                "Data Grid",
                IconName::Table2,
                "How rows, empty values and columns are shown in tables.",
            )
            .group(display)
            .group(order),
            Page::new(
                "Safe Mode",
                IconName::ShieldCheck,
                "Questions the app asks before it changes your data.",
            )
            .group(confirm),
        ]
    }
}

fn say_why(why: String, window: &mut Window, cx: &mut App) {
    let answers = [PromptButton::ok("OK")];
    drop(window.prompt(PromptLevel::Warning, &why, None, &answers, cx));
}

/// Ask, then sign a GitHub account out of this computer.
fn sign_out(account: &crate::github::account::Account, window: &mut Window, cx: &mut App) {
    let id = account.id.clone();
    let sure = crate::dialog_keys::confirm(
        window,
        PromptLevel::Warning,
        &format!("Sign {} out of Thumbi?", account.login),
        Some(
            "Workspaces that use this account stop showing GitHub until you sign in again. To take \
             back what Thumbi may do, use Permissions first.",
        ),
        "Sign Out",
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            if !sure.await {
                return;
            }
            let gone = cx
                .background_executor()
                .spawn(async move { crate::github::account::forget(&id) })
                .await;
            let _ = cx.update(|window, cx| {
                if let Err(why) = gone {
                    say_why(why, window, cx);
                }
                crate::github_sign_in::changed(cx);
            });
        })
        .detach();
}

fn names(names: impl Iterator<Item = &'static str>) -> Vec<(SharedString, SharedString)> {
    names.map(|n| (n.into(), n.into())).collect()
}

// A preference as a setting, its default being that of `Prefs`.

fn switch(
    title: &'static str,
    about: &'static str,
    of: fn(&Prefs) -> bool,
    set: fn(&mut Prefs, bool),
) -> Item {
    let set = move |on, cx: &mut App| update(cx, |p| set(p, on));
    let default = of(&Prefs::default());
    Item::new(
        title,
        Control::switch(title, move |_| of(&get()), set, default),
    )
    .about(about)
}

fn choice(
    title: &'static str,
    options: Vec<(SharedString, SharedString)>,
    of: fn(&Prefs) -> &String,
    set: fn(&mut Prefs, String),
) -> Item {
    let now = move |_: &App| of(&get()).clone().into();
    let set = move |v: SharedString, cx: &mut App| update(cx, |p| set(p, v.to_string()));
    let default = of(&Prefs::default()).clone();
    Item::new(title, Control::choice(title, options, now, set, default))
}

fn text_field(title: &'static str, of: fn(&Prefs) -> &String, set: fn(&mut Prefs, String)) -> Item {
    let now = move |_: &App| of(&get()).clone().into();
    let set = move |v: SharedString, cx: &mut App| update(cx, |p| set(p, v.to_string()));
    let default = of(&Prefs::default()).clone();
    Item::new(title, Control::text(title, now, set, default))
}

fn number(
    title: &'static str,
    (least, most): (f32, f32),
    step: f64,
    of: fn(&Prefs) -> f32,
    set: fn(&mut Prefs, f32),
) -> Item {
    let set = move |v: f64, cx: &mut App| update(cx, |p| set(p, v as f32));
    let default = of(&Prefs::default()) as f64;
    let range = least as f64..=most as f64;
    let control = Control::number(title, range, step, move |_| of(&get()) as f64, set, default);
    Item::new(title, control)
}

/// Font families for the pickers: "System" (the platform UI font) first,
/// then the installed ones and the embedded Pravka. Hidden system families
/// (`.SF…`) are skipped.
fn font_options(cx: &App) -> Vec<SharedString> {
    let mut names: Vec<String> = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .filter(|n| !n.starts_with('.') && !n.is_empty())
        .collect();
    names.push(crate::theme::EMBEDDED_FONT.to_string());
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    let default = crate::theme::SYSTEM_FONT.to_string();
    names.retain(|n| *n != default);
    std::iter::once(default)
        .chain(names)
        .map(SharedString::from)
        .collect()
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .track_focus(&self.focus)
            .key_context(crate::dialog_keys::CONTEXT)
            .on_action(crate::dialog_keys::close)
            .size_full()
            .flex()
            .flex_col()
            .bg(t.background)
            .text_color(t.foreground)
            .font_family(ui_font())
            .child(crate::ui::window_title_bar("Settings", cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Settings::new(&self.pages, self.pages())),
            )
    }
}
