use std::sync::{Arc, LazyLock};

use gpui_kit::{ImageSource, Img, RenderImage, Styled as _, img, px};
use image::Frame;
use smallvec::smallvec;

/// Object-tree icon kinds.
#[derive(Clone, Copy)]
#[allow(dead_code)] // Key lands with PK badges next
pub enum DbIcon {
    Database,
    /// The app's own logo (welcome screen, About, migrate).
    App,
    Table,
    View,
    Sql,
    Key,
    SchemaFolder,
    TablesFolder,
    ViewsFolder,
    FunctionsFolder,
}

fn decode(bytes: &'static [u8]) -> Arc<RenderImage> {
    let mut bgra = image::load_from_memory(bytes)
        .expect("bundled icon png must decode")
        .to_rgba8();
    for px in bgra.pixels_mut() {
        px.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(smallvec![Frame::new(bgra)]))
}

macro_rules! icon_static {
    ($name:ident, $file:literal) => {
        static $name: LazyLock<Arc<RenderImage>> = LazyLock::new(|| decode(include_bytes!($file)));
    };
}

icon_static!(DATABASE, "../assets/icons/database.png");
icon_static!(APP, "../assets/icons/app.png");
icon_static!(TABLE, "../assets/icons/table_grid.png");
icon_static!(VIEW, "../assets/icons/view_grid.png");
icon_static!(SQL, "../assets/icons/sql.png");
icon_static!(KEY, "../assets/icons/key.png");
icon_static!(SCHEMA_FOLDER, "../assets/icons/folder_schema.png");
icon_static!(TABLES_FOLDER, "../assets/icons/folder_database.png");
icon_static!(VIEWS_FOLDER, "../assets/icons/folder_views.png");
icon_static!(FUNCTIONS_FOLDER, "../assets/icons/folder_functions.png");

impl DbIcon {
    fn image(self) -> Arc<RenderImage> {
        match self {
            DbIcon::Database => DATABASE.clone(),
            DbIcon::App => APP.clone(),
            DbIcon::Table => TABLE.clone(),
            DbIcon::View => VIEW.clone(),
            DbIcon::Sql => SQL.clone(),
            DbIcon::Key => KEY.clone(),
            DbIcon::SchemaFolder => SCHEMA_FOLDER.clone(),
            DbIcon::TablesFolder => TABLES_FOLDER.clone(),
            DbIcon::ViewsFolder => VIEWS_FOLDER.clone(),
            DbIcon::FunctionsFolder => FUNCTIONS_FOLDER.clone(),
        }
    }

    fn img_px(self, size: f32) -> Img {
        img(ImageSource::Render(self.image()))
            .w(px(size))
            .h(px(size))
    }

    /// 16px full-color icon for rows, tabs and menus.
    pub fn icon(self) -> Img {
        self.img_px(16.)
    }

    /// Arbitrary-size full-color icon (e.g. the 40px welcome logo).
    pub fn icon_px(self, size: f32) -> Img {
        self.img_px(size)
    }
}

/// Engine logo (monochrome SVG), when one is bundled.
pub fn engine_logo(e: crate::engine::Engine) -> Option<&'static [u8]> {
    use crate::engine::Engine as E;
    Some(match e {
        E::Postgres => include_bytes!("../assets/icons/engines/postgres.svg"),
        E::MySql => include_bytes!("../assets/icons/engines/mysql.svg"),
        E::MariaDb => include_bytes!("../assets/icons/engines/mariadb.svg"),
        E::Redis => include_bytes!("../assets/icons/engines/redis.svg"),
        E::MongoDb => include_bytes!("../assets/icons/engines/mongodb.svg"),
        E::Firestore => include_bytes!("../assets/icons/engines/firestore.svg"),
        E::Ssh => include_bytes!("../assets/icons/engines/ssh.svg"),
        E::Kube => include_bytes!("../assets/icons/engines/kubernetes.svg"),
        E::S3 => include_bytes!("../assets/icons/engines/s3.svg"),
        E::Sqlite => include_bytes!("../assets/icons/engines/sqlite.svg"),
    })
}

/// A colored rounded tile with the engine's logo (or its two letters).
pub fn engine_badge(e: crate::engine::Engine, side: f32) -> gpui_kit::AnyElement {
    use gpui_kit::*;
    let tile = div()
        .size(px(side))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(side * 0.22))
        .bg(rgb(e.color()))
        .text_color(rgb(0xFFFFFF));
    match engine_logo(e) {
        Some(bytes) => tile
            .child(
                gpui_kit::component::Icon::default()
                    .data(bytes)
                    .size(px(side * 0.58)),
            )
            .into_any_element(),
        None => tile
            .text_size(px(side * 0.42))
            .font_weight(FontWeight::BOLD)
            .child(e.abbr())
            .into_any_element(),
    }
}

/// The colour a name is known by (its badge, the top bar's tint).
pub fn workspace_color(name: &str) -> u32 {
    const COLORS: [u32; 8] = [
        0x4F7CF7, 0x8B5CF6, 0xEC4899, 0xF97316, 0x10B981, 0x06B6D4, 0xEAB308, 0xEF4444,
    ];
    let hash = name
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    COLORS[hash as usize % COLORS.len()]
}

/// A workspace's tile: its initials on a colour of its own (from its name),
/// so workspaces are told apart at a glance.
pub fn workspace_badge(name: &str, side: f32) -> gpui_kit::AnyElement {
    use gpui_kit::*;
    let color = workspace_color(name);
    div()
        .size(px(side))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(side * 0.26))
        .bg(rgb(color))
        .text_color(rgb(0xFFFFFF))
        .text_size(px(side * 0.42))
        .font_weight(FontWeight::BOLD)
        .child(workspace_initials(name))
        .into_any_element()
}

/// "Shop Backend" → "SB", "billing" → "B".
pub fn workspace_initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    // A number at the end tells "New Workspace" from "New Workspace 2".
    let second = match words.last() {
        Some(last) if words.len() > 2 && last.chars().all(|c| c.is_ascii_digit()) => Some(*last),
        _ => words.get(1).copied(),
    };
    let letters: String = words
        .first()
        .into_iter()
        .copied()
        .chain(second)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "W".to_string()
    } else {
        letters
    }
}

#[cfg(test)]
mod workspace_badge_tests {
    #[test]
    fn initials_come_from_the_first_two_words() {
        assert_eq!(super::workspace_initials("Shop Backend API"), "SB");
        assert_eq!(super::workspace_initials("billing"), "B");
        assert_eq!(super::workspace_initials("New Workspace 2"), "N2");
        assert_eq!(super::workspace_initials("my-app"), "MA");
        assert_eq!(super::workspace_initials("  "), "W");
    }
}
