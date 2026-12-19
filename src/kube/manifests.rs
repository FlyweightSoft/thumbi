//! The manifest folder of a cluster workspace: the YAML files of a folder on
//! this machine, an editor for the one picked, Save, and Apply (which the
//! workspace asks about first, like any change to the cluster).

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

use crate::theme::TextCaption as _;

/// Folders are read this deep, and no more files than this are listed.
const MAX_DEPTH: usize = 5;
const MAX_FILES: usize = 500;

pub enum ManifestEvent {
    /// Apply this text (the file's name is for the question asked first).
    Apply { name: String, body: String },
}

pub struct ManifestPanel {
    folder: Option<PathBuf>,
    /// Paths inside `folder`, sorted.
    files: Vec<PathBuf>,
    selected: Option<usize>,
    editor: Entity<EditorState>,
    /// The file as it is on disk, to tell whether the editor changed it.
    on_disk: String,
    /// (good news, text)
    note: Option<(bool, String)>,
    busy: bool,
}

impl EventEmitter<ManifestEvent> for ManifestPanel {}

fn is_manifest(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "yaml" | "yml" | "json"))
}

/// The manifests under `folder`, as paths inside it. Hidden folders and
/// links are left out.
pub fn scan(folder: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_FILES {
                return;
            }
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    walk(root, &path, depth + 1, out);
                }
            } else if kind.is_file()
                && is_manifest(&path)
                && let Ok(inside) = path.strip_prefix(root)
            {
                out.push(inside.to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(folder, folder, 0, &mut out);
    out.sort();
    out
}

impl ManifestPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("yaml")
                .line_number(true)
                .soft_wrap(false)
        });
        Self {
            folder: None,
            files: Vec::new(),
            selected: None,
            editor,
            on_disk: String::new(),
            note: None,
            busy: false,
        }
    }

    fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    pub fn dirty(&self, cx: &App) -> bool {
        self.selected.is_some() && self.text(cx) != self.on_disk
    }

    fn path(&self, ix: usize) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(self.files.get(ix)?))
    }

    pub fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty(cx) {
            self.note = Some((false, "Save or revert the open file first.".to_string()));
            cx.notify();
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let root = folder.clone();
            let files = cx
                .background_executor()
                .spawn(async move { scan(&root) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.note = files
                    .is_empty()
                    .then(|| (false, "No YAML or JSON files in that folder.".to_string()));
                this.folder = Some(folder);
                this.files = files;
                this.selected = None;
                this.on_disk.clear();
                this.editor
                    .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                if !this.files.is_empty() {
                    this.select(0, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Show a file in the editor (not while another has unsaved changes).
    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == Some(ix) || self.busy {
            return;
        }
        if self.dirty(cx) {
            self.note = Some((false, "Save or revert the open file first.".to_string()));
            cx.notify();
            return;
        }
        self.load(ix, window, cx);
    }

    fn load(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path(ix) else {
            return;
        };
        self.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let text = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match text {
                    Ok(text) => {
                        this.selected = Some(ix);
                        this.on_disk = text.clone();
                        this.editor
                            .update(cx, |s, cx| s.set_value(text, window, cx));
                        this.note = None;
                    }
                    Err(e) => this.note = Some((false, format!("Could not read the file: {e}"))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected.and_then(|ix| self.path(ix)) else {
            return;
        };
        let text = self.text(cx);
        self.busy = true;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let written = text.clone();
            let saved = cx
                .background_executor()
                .spawn(async move { std::fs::write(&path, written).map_err(|e| e.to_string()) })
                .await;
            let _ = weak.update(cx, |this: &mut ManifestPanel, cx| {
                this.busy = false;
                this.note = Some(match saved {
                    Ok(()) => {
                        this.on_disk = text;
                        (true, "Saved.".to_string())
                    }
                    Err(e) => (false, format!("Could not save: {e}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask the workspace to apply what is in the editor.
    fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self
            .selected
            .and_then(|ix| self.files.get(ix))
            .map(|p| p.display().to_string())
        else {
            return;
        };
        let body = self.text(cx);
        if body.trim().is_empty() {
            self.note = Some((false, "The file is empty.".to_string()));
            cx.notify();
            return;
        }
        cx.emit(ManifestEvent::Apply { name, body });
    }

    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, active) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.tokens.table_active,
        );
        let mut list = div()
            .id("manifest-files")
            .flex_none()
            .max_h(px(168.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(border);
        for (ix, file) in self.files.iter().enumerate() {
            let on = self.selected == Some(ix);
            list = list.child(
                div()
                    .id(("manifest-file", ix))
                    .h(px(24.))
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .text_sm()
                    .text_color(if on { fg } else { muted })
                    .when(on, |d| d.bg(active))
                    .when(!on, |d| d.hover(|d| d.bg(fg.opacity(0.05))))
                    .on_click(cx.listener(move |this, _, window, cx| this.select(ix, window, cx)))
                    .child(div().truncate().child(file.display().to_string())),
            );
        }
        list
    }
}

impl Render for ManifestPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, red, green, background) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.red,
            t.green,
            t.background,
        );
        let chrome = crate::theme::chrome(cx);
        let dirty = self.dirty(cx);
        let open = self.selected.is_some();
        let folder = self
            .folder
            .as_ref()
            .and_then(|f| f.file_name())
            .map(|n| n.to_string_lossy().to_string());
        let note = self
            .note
            .clone()
            .or_else(|| dirty.then(|| (true, "Edited — not saved.".to_string())));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .child(
                div()
                    .h(px(crate::settings::bar_h() + 8.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .bg(chrome)
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(if folder.is_some() { fg } else { muted })
                            .child(folder.unwrap_or_else(|| "Manifests".to_string())),
                    )
                    .child(
                        Button::new("manifest-open")
                            .small()
                            .label("Open Folder…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_folder(window, cx)),
                            ),
                    ),
            )
            .when(!self.files.is_empty(), |d| d.child(self.render_files(cx)))
            .child(if open {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&self.editor).bordered(false).h_full())
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_6()
                    .text_sm()
                    .text_center()
                    .text_color(muted)
                    .child("Open a folder of YAML manifests to edit and apply them.")
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .children(note.map(|(good, text)| {
                                div()
                                    .text_color(if good { green } else { red })
                                    .when(dirty && good, |d| d.text_color(muted))
                                    .child(text)
                            })),
                    )
                    .child(
                        Button::new("manifest-revert")
                            .cancel()
                            .label("Revert")
                            .disabled(!dirty || self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(ix) = this.selected {
                                    this.load(ix, window, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("manifest-save")
                            .small()
                            .label("Save")
                            .disabled(!dirty || self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .child(
                        Button::new("manifest-apply")
                            .small()
                            .primary()
                            .label("Apply")
                            .disabled(!open || self.busy)
                            .tooltip("Apply What Is in the Editor to the Namespace")
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::scan;
    use std::path::PathBuf;

    #[test]
    fn lists_manifests_and_skips_the_rest() {
        let root = std::env::temp_dir().join(format!("manifests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["base", ".git", "base/deep"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "b.yml",
            "a.yaml",
            "notes.txt",
            "base/deploy.YAML",
            "base/deep/cm.json",
            ".git/config.yaml",
        ] {
            std::fs::write(root.join(file), "x").unwrap();
        }
        let found = scan(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            found,
            ["a.yaml", "b.yml", "base/deep/cm.json", "base/deploy.YAML"]
                .map(PathBuf::from)
                .to_vec()
        );
    }
}
