//! The app's icons: pictures in one color, drawn in the color of the text
//! around them. The files are Lucide's (assets/icons/lucide, with their
//! license); a new one is its file there and a line in the list below.

use std::borrow::Cow;

use gpui::{
    App, AssetSource, IntoElement, Refineable as _, RenderOnce, SharedString, StyleRefinement,
    Styled, Window, svg,
};

macro_rules! icons {
    ($($name:ident $file:literal)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoElement)]
        pub enum IconName {
            $($name),*
        }

        impl IconName {
            /// Where the app's assets have it.
            pub fn path(self) -> SharedString {
                SharedString::new_static(match self {
                    $(Self::$name => concat!("lucide/", $file, ".svg")),*
                })
            }
        }

        const FILES: &[(&str, &[u8])] = &[
            $((
                concat!("lucide/", $file, ".svg"),
                include_bytes!(concat!("../../assets/icons/lucide/", $file, ".svg")),
            )),*
        ];
    };
}

icons! {
    Activity "activity"
    AppWindow "app-window"
    ArrowDown "arrow-down"
    ArrowDownToLine "arrow-down-to-line"
    ArrowLeft "arrow-left"
    ArrowRight "arrow-right"
    ArrowRightLeft "arrow-right-left"
    ArrowUp "arrow-up"
    ArrowUpRight "arrow-up-right"
    Bell "bell"
    BellOff "bell-off"
    Bookmark "bookmark"
    BookmarkCheck "bookmark-check"
    Bot "bot"
    Braces "braces"
    Brain "brain"
    Calculator "calculator"
    Calendar "calendar"
    CaseLower "case-lower"
    CaseSensitive "case-sensitive"
    CaseUpper "case-upper"
    Check "check"
    ChevronDown "chevron-down"
    ChevronLeft "chevron-left"
    ChevronRight "chevron-right"
    ChevronUp "chevron-up"
    ChevronsUpDown "chevrons-up-down"
    CircleAlert "circle-alert"
    CircleCheck "circle-check"
    CircleDashed "circle-dashed"
    CircleDot "circle-dot"
    CircleSlash "circle-slash"
    CircleStop "circle-stop"
    CircleX "circle-x"
    ClipboardPaste "clipboard-paste"
    Clock "clock"
    Close "close"
    Code "code"
    Columns2 "columns-2"
    Columns3 "columns-3"
    Container "container"
    Copy "copy"
    CopyPlus "copy-plus"
    Cpu "cpu"
    Database "database"
    Delete "delete"
    Download "download"
    Ellipsis "ellipsis"
    Eraser "eraser"
    ExternalLink "external-link"
    Eye "eye"
    EyeOff "eye-off"
    File "file"
    FileArchive "file-archive"
    FileCode "file-code"
    FileImage "file-image"
    FileMusic "file-music"
    FilePen "file-pen"
    FilePlus "file-plus"
    FileSpreadsheet "file-spreadsheet"
    FileText "file-text"
    Folder "folder"
    FolderInput "folder-input"
    FolderOpen "folder-open"
    FolderPlus "folder-plus"
    FolderSync "folder-sync"
    GitBranch "git-branch"
    GitCommitHorizontal "git-commit-horizontal"
    GitMerge "git-merge"
    GitPullRequest "git-pull-request"
    GitPullRequestClosed "git-pull-request-closed"
    GitPullRequestDraft "git-pull-request-draft"
    Globe "globe"
    HardDrive "hard-drive"
    HardDriveDownload "hard-drive-download"
    HardDriveUpload "hard-drive-upload"
    Hash "hash"
    Inbox "inbox"
    Info "info"
    KeyRound "key-round"
    Layers "layers"
    LayoutDashboard "layout-dashboard"
    LayoutGrid "layout-grid"
    Link "link"
    Link2 "link-2"
    List "list"
    ListFilter "list-filter"
    ListTodo "list-todo"
    ListVideo "list-video"
    LoaderCircle "loader-circle"
    Lock "lock"
    LogIn "log-in"
    LogOut "log-out"
    Maximize "maximize"
    MessageSquare "message-square"
    Mic "mic"
    Minimize "minimize"
    Minus "minus"
    Moon "moon"
    Move "move"
    Palette "palette"
    PanelBottom "panel-bottom"
    PanelLeft "panel-left"
    PanelRight "panel-right"
    PanelRightClose "panel-right-close"
    PanelTop "panel-top"
    Pencil "pencil"
    Play "play"
    Plug "plug"
    Plus "plus"
    Power "power"
    RefreshCw "refresh-cw"
    Reply "reply"
    RotateCcw "rotate-ccw"
    Save "save"
    Search "search"
    Server "server"
    Settings "settings"
    Settings2 "settings-2"
    Share2 "share-2"
    ShieldCheck "shield-check"
    SlidersHorizontal "sliders-horizontal"
    Sparkles "sparkles"
    Spline "spline"
    Square "square"
    SquareKanban "square-kanban"
    SquareTerminal "square-terminal"
    Sun "sun"
    Table "table"
    Table2 "table-2"
    Tag "tag"
    Trash "trash"
    TriangleAlert "triangle-alert"
    Undo2 "undo-2"
    Upload "upload"
    User "user"
    Users "users"
    WandSparkles "wand-sparkles"
    Workflow "workflow"
    Wrench "wrench"
    X "x"
    Zap "zap"
    ZoomIn "zoom-in"
    ZoomOut "zoom-out"
}

/// What the app serves its pictures from.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match FILES.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            // What is left of the kit draws icons of its own.
            None => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut found = gpui_kit::assets::AllAssets.list(path)?;
        found.extend(
            FILES
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::new_static(name)),
        );
        Ok(found)
    }
}

#[derive(Clone)]
enum Picture {
    Named(IconName),
    Svg(Cow<'static, [u8]>),
}

/// An icon, as large as the text around it unless it is given a size.
#[derive(Clone, IntoElement)]
pub struct Icon {
    picture: Picture,
    style: StyleRefinement,
}

impl Icon {
    pub fn new(name: IconName) -> Self {
        Self::of(Picture::Named(name))
    }

    /// One that is not in the list: the bytes of an SVG file.
    pub fn svg(bytes: impl Into<Cow<'static, [u8]>>) -> Self {
        Self::of(Picture::Svg(bytes.into()))
    }

    fn of(picture: Picture) -> Self {
        Self {
            picture,
            style: StyleRefinement::default(),
        }
    }
}

impl From<IconName> for Icon {
    fn from(name: IconName) -> Self {
        Self::new(name)
    }
}

impl Styled for Icon {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let text = window.text_style();
        let mut icon = svg()
            .flex_none()
            .size(text.font_size.to_pixels(window.rem_size()))
            .text_color(text.color);
        icon = match self.picture {
            Picture::Named(name) => icon.path(name.path()),
            Picture::Svg(bytes) => icon.data(&bytes),
        };
        icon.style().refine(&self.style);
        icon
    }
}

impl RenderOnce for IconName {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        Icon::new(self)
    }
}

// The kit's menus of commands and settings pages still take its own icon.
impl From<IconName> for gpui_kit::component::Icon {
    fn from(name: IconName) -> Self {
        Self::default().path(name.path())
    }
}

#[cfg(test)]
mod tests {
    use super::{Assets, FILES, Icon, IconName};
    use gpui::{
        AssetSource as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, Styled as _, TestAppContext, Window, div, px,
    };

    #[test]
    fn every_icon_is_a_drawing_the_app_can_load() {
        for (path, bytes) in FILES {
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(
                text.contains("<svg") && text.contains("currentColor"),
                "{path}"
            );
            assert_eq!(Assets.load(path).unwrap().as_deref(), Some(*bytes));
        }
        assert_eq!(IconName::Table2.path(), "lucide/table-2.svg");
        assert!(Assets.load("lucide/none.svg").ok().flatten().is_none());
    }

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let icon = || Icon::new(IconName::Plus);
            div()
                .flex()
                .items_start()
                .text_size(px(20.))
                .child(div().debug_selector(|| "text".into()).child(icon()))
                .child(
                    div()
                        .debug_selector(|| "own".into())
                        .child(icon().size(px(9.))),
                )
        }
    }

    #[gpui::test]
    fn as_large_as_the_text_or_as_told(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Page);
        cx.run_until_parked();
        let mut width = |name| cx.debug_bounds(name).unwrap().size.width;
        assert_eq!((width("text"), width("own")), (px(20.), px(9.)));
    }
}
