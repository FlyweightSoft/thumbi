//! Workspaces: a named set of saved connections plus the code that goes
//! with them (folders or `.code-workspace` files, each opened in VSCodium
//! or Visual Studio Code). Kept in `workspaces.json` beside the
//! connections; a connection can be in several workspaces.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub mod env;
pub mod scripts;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Editor {
    #[serde(rename = "vscodium")]
    Codium,
    #[serde(rename = "vscode")]
    Code,
}

impl Editor {
    pub const ALL: [Editor; 2] = [Editor::Codium, Editor::Code];

    /// The name people know it by (and its macOS application name).
    pub fn label(self) -> &'static str {
        match self {
            Editor::Codium => "VSCodium",
            Editor::Code => "Visual Studio Code",
        }
    }

    /// Its command where there are no application bundles.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn command(self) -> &'static str {
        match self {
            Editor::Codium => "codium",
            Editor::Code => "code",
        }
    }

    pub fn from_label(label: &str) -> Option<Editor> {
        Editor::ALL.into_iter().find(|e| e.label() == label)
    }

    #[cfg(target_os = "macos")]
    pub fn installed(self) -> bool {
        let app = format!("{}.app", self.label());
        let home = std::env::var_os("HOME").map(PathBuf::from);
        [
            Some(PathBuf::from("/Applications")),
            home.map(|h| h.join("Applications")),
        ]
        .into_iter()
        .flatten()
        .any(|dir| dir.join(&app).exists())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn installed(self) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path).any(|dir| {
            let file = dir.join(self.command());
            file.exists()
                || file.with_extension("cmd").exists()
                || file.with_extension("exe").exists()
        })
    }

    /// The editor new links start with: the one in Settings, or whichever
    /// is installed.
    pub fn preferred() -> Editor {
        let chosen = Editor::from_label(&crate::settings::get().default_editor);
        match chosen {
            Some(editor) => editor,
            None if !Editor::Codium.installed() && Editor::Code.installed() => Editor::Code,
            None => Editor::Codium,
        }
    }

    /// The program and arguments that open `path` in this editor. A folder
    /// opens as a folder and a `.code-workspace` file as a workspace: both
    /// editors decide that from the path themselves.
    pub fn open_command(self, path: &str) -> (String, Vec<String>) {
        #[cfg(target_os = "macos")]
        {
            (
                "open".to_string(),
                vec!["-a".to_string(), self.label().to_string(), path.to_string()],
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            (self.command().to_string(), vec![path.to_string()])
        }
    }
}

/// A folder or a `.code-workspace` file, and the editor it opens in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodeLink {
    pub path: String,
    pub editor: Editor,
}

impl CodeLink {
    pub fn is_workspace_file(&self) -> bool {
        self.path.to_lowercase().ends_with(".code-workspace")
    }

    /// The folder's name, or the workspace file's without its extension.
    pub fn title(&self) -> String {
        let path = Path::new(&self.path);
        let name = if self.is_workspace_file() {
            path.file_stem()
        } else {
            path.file_name()
        };
        match name {
            Some(name) => name.to_string_lossy().to_string(),
            None => self.path.clone(),
        }
    }

    /// Open it in `editor` (its own, or the other one from the row's menu).
    pub fn open_in(&self, editor: Editor) -> Result<(), String> {
        if !Path::new(&self.path).exists() {
            return Err(format!("{} is no longer there.", self.path));
        }
        if !editor.installed() {
            return Err(format!("{} isn't installed.", editor.label()));
        }
        let (program, args) = editor.open_command(&self.path);
        let mut command = std::process::Command::new(program);
        command.args(args);
        // `open` hands the path over and returns; an editor's own command
        // may stay up, so it isn't waited for.
        #[cfg(target_os = "macos")]
        {
            let output = command.output().map_err(|e| e.to_string())?;
            if !output.status.success() {
                let said = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(if said.is_empty() {
                    format!("{} didn't open.", editor.label())
                } else {
                    said
                });
            }
        }
        #[cfg(not(target_os = "macos"))]
        command
            .spawn()
            .map_err(|e| format!("{} didn't start: {e}", editor.label()))?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    /// Given once; names the workspace's private folders and Keychain
    /// entries, so a rename keeps them.
    pub id: String,
    pub name: String,
    /// Saved connections, by name.
    pub connections: Vec<String>,
    pub code: Vec<CodeLink>,
    /// Sets of keys and private CLI config (dev, staging, prod…).
    pub environments: Vec<env::Environment>,
    /// The group it is listed under on the home screen (a company, a
    /// client, anything); `None`: no group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl Workspace {
    /// "3 connections · 2 code".
    pub fn summary(&self) -> String {
        let n = self.connections.len();
        let mut text = format!("{n} connection{}", if n == 1 { "" } else { "s" });
        if !self.code.is_empty() {
            text.push_str(&format!(" · {} code", self.code.len()));
        }
        match self.environments.len() {
            0 => {}
            1 => text.push_str(" · 1 profile"),
            n => text.push_str(&format!(" · {n} profiles")),
        }
        text
    }

    /// Put a connection in, or take it out.
    pub fn toggle(&mut self, connection: &str) {
        match self.connections.iter().position(|c| c == connection) {
            Some(ix) => {
                self.connections.remove(ix);
            }
            None => self.connections.push(connection.to_string()),
        }
    }

    /// Link a path; one that is already linked isn't added twice.
    pub fn link(&mut self, path: PathBuf, editor: Editor) {
        let path = path.to_string_lossy().to_string();
        if !self.code.iter().any(|c| c.path == path) {
            self.code.push(CodeLink { path, editor });
        }
    }
}

/// A name no workspace in `all` has: `New Workspace`, `New Workspace 2`…
pub fn free_name(all: &[Workspace]) -> String {
    let taken = |name: &str| all.iter().any(|w| w.name == name);
    let mut name = "New Workspace".to_string();
    let mut n = 2;
    while taken(&name) {
        name = format!("New Workspace {n}");
        n += 1;
    }
    name
}

/// The workspaces a connection is used by, in their listed order: one
/// server shared by many projects is one connection in many workspaces.
///
/// A server also counts as used by a workspace that holds a connection
/// going through it (`saved`: the saved connections, for their tunnels).
pub fn using<'a>(
    all: &'a [Workspace],
    connection: &str,
    saved: &[crate::db::SavedConnection],
) -> Vec<&'a Workspace> {
    let through = |name: &String| {
        saved.iter().any(|c| {
            c.name == *name && c.ssh.as_ref().and_then(|s| s.server.as_deref()) == Some(connection)
        })
    };
    all.iter()
        .filter(|w| w.connections.iter().any(|c| c == connection || through(c)))
        .collect()
}

/// A connection got a new name: workspaces follow it.
pub fn rename_connection(all: &mut [Workspace], old: &str, new: &str) -> bool {
    let mut changed = false;
    for name in all.iter_mut().flat_map(|w| w.connections.iter_mut()) {
        if name == old {
            *name = new.to_string();
            changed = true;
        }
    }
    changed
}

/// A connection was deleted: it leaves every workspace.
pub fn forget_connection(all: &mut [Workspace], name: &str) -> bool {
    let mut changed = false;
    for workspace in all.iter_mut() {
        let before = workspace.connections.len();
        workspace.connections.retain(|c| c != name);
        changed |= workspace.connections.len() != before;
    }
    changed
}

/// Every group to show, in order: the listed ones (`workspace_groups.json`,
/// which keeps an empty group and the order they were made in), then any
/// a workspace names that the list doesn't have.
pub fn groups_of(all: &[Workspace], listed: &[String]) -> Vec<String> {
    let mut groups: Vec<String> = Vec::new();
    let named = all.iter().filter_map(|w| w.group.as_ref());
    for name in listed.iter().chain(named) {
        if !name.trim().is_empty() && !groups.contains(name) {
            groups.push(name.clone());
        }
    }
    groups
}

/// A name no group has: `New Group`, `New Group 2`…
pub fn free_group_name(groups: &[String]) -> String {
    let mut name = "New Group".to_string();
    let mut n = 2;
    while groups.contains(&name) {
        name = format!("New Group {n}");
        n += 1;
    }
    name
}

/// Rename a group in the list and on its workspaces. Renaming onto another
/// group's name merges the two. False when there is nothing to do.
pub fn rename_group(all: &mut [Workspace], listed: &mut Vec<String>, old: &str, new: &str) -> bool {
    let new = new.trim();
    if new.is_empty() || new == old {
        return false;
    }
    if listed.iter().any(|g| g == new) {
        listed.retain(|g| g != old);
    } else if let Some(g) = listed.iter_mut().find(|g| *g == old) {
        *g = new.to_string();
    } else {
        listed.push(new.to_string());
    }
    for w in all.iter_mut().filter(|w| w.group.as_deref() == Some(old)) {
        w.group = Some(new.to_string());
    }
    true
}

/// Delete a group: its workspaces stay, with no group.
pub fn delete_group(all: &mut [Workspace], listed: &mut Vec<String>, name: &str) {
    listed.retain(|g| g != name);
    for w in all.iter_mut().filter(|w| w.group.as_deref() == Some(name)) {
        w.group = None;
    }
}

fn path() -> PathBuf {
    crate::db::connections_path().with_file_name("workspaces.json")
}

fn groups_path() -> PathBuf {
    path().with_file_name("workspace_groups.json")
}

pub fn load_groups() -> Vec<String> {
    std::fs::read_to_string(groups_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_groups(groups: &[String]) -> anyhow::Result<()> {
    crate::db::write_atomic(&groups_path(), &serde_json::to_string_pretty(groups)?)
}

pub fn load() -> Vec<Workspace> {
    let mut all: Vec<Workspace> = std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    // Workspaces from before they had ids get one now.
    let mut added = false;
    for workspace in all.iter_mut().filter(|w| w.id.is_empty()) {
        workspace.id = env::new_id();
        added = true;
    }
    if added {
        let _ = save(&all);
    }
    all
}

pub fn save(all: &[Workspace]) -> anyhow::Result<()> {
    crate::db::write_atomic(&path(), &serde_json::to_string_pretty(all)?)
}

/// Apply a change to the file itself (for the places that hold no list).
pub fn update_file(change: impl FnOnce(&mut Vec<Workspace>) -> bool) {
    let mut all = load();
    if change(&mut all) {
        let _ = save(&all);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CodeLink, Editor, Workspace, forget_connection, free_name, rename_connection, using,
    };

    #[test]
    fn says_which_workspaces_use_a_connection() {
        let all = sample();
        let names = |c: &str| -> Vec<String> {
            using(&all, c, &[]).iter().map(|w| w.name.clone()).collect()
        };
        assert_eq!(names("pg"), ["New Workspace", "Other"]);
        assert_eq!(names("box"), ["New Workspace"]);
        assert!(names("nobody").is_empty());

        // "pg" goes through the saved server "vm": both of pg's
        // workspaces use that server, though neither lists it.
        let pg = crate::db::SavedConnection {
            name: "pg".into(),
            ssh: Some(crate::db::SshConfig {
                host: "10.0.0.1".into(),
                port: 22,
                user: "root".into(),
                key_path: None,
                server: Some("vm".into()),
            }),
            ..crate::db::dev_default()
        };
        let on_vm: Vec<String> = using(&all, "vm", &[pg])
            .iter()
            .map(|w| w.name.clone())
            .collect();
        assert_eq!(on_vm, ["New Workspace", "Other"]);
    }

    fn sample() -> Vec<Workspace> {
        vec![
            Workspace {
                name: "New Workspace".into(),
                connections: vec!["pg".into(), "box".into()],
                code: vec![CodeLink {
                    path: "/src/app".into(),
                    editor: Editor::Codium,
                }],
                ..Default::default()
            },
            Workspace {
                name: "Other".into(),
                connections: vec!["pg".into()],
                ..Default::default()
            },
        ]
    }

    #[test]
    fn survives_a_round_trip_and_old_files() {
        let all = sample();
        let text = serde_json::to_string(&all).unwrap();
        assert!(text.contains(r#""editor":"vscodium""#));
        assert_eq!(serde_json::from_str::<Vec<Workspace>>(&text).unwrap(), all);
        // Fields added later are optional.
        let old: Vec<Workspace> = serde_json::from_str(r#"[{"name":"a"}]"#).unwrap();
        assert!(old[0].connections.is_empty() && old[0].code.is_empty());
    }

    #[test]
    fn follows_connections_that_are_renamed_or_deleted() {
        let mut all = sample();
        assert!(rename_connection(&mut all, "pg", "postgres"));
        assert_eq!(all[0].connections, ["postgres", "box"]);
        assert_eq!(all[1].connections, ["postgres"]);
        assert!(!rename_connection(&mut all, "missing", "x"));
        assert!(forget_connection(&mut all, "postgres"));
        assert_eq!(all[0].connections, ["box"]);
        assert!(all[1].connections.is_empty());
    }

    #[test]
    fn names_summaries_and_membership() {
        let mut all = sample();
        assert_eq!(free_name(&all), "New Workspace 2");
        assert_eq!(all[0].summary(), "2 connections · 1 code");
        assert_eq!(all[1].summary(), "1 connection");
        all[1].toggle("pg");
        all[1].toggle("box");
        assert_eq!(all[1].connections, ["box"]);
        all[0].link("/src/app".into(), Editor::Code);
        all[0].link("/src/site.code-workspace".into(), Editor::Code);
        assert_eq!(all[0].code.len(), 2);
    }

    #[test]
    fn tells_a_workspace_file_from_a_folder() {
        let link = |path: &str| CodeLink {
            path: path.into(),
            editor: Editor::Code,
        };
        assert!(link("/a/Site.code-workspace").is_workspace_file());
        assert_eq!(link("/a/Site.code-workspace").title(), "Site");
        assert!(!link("/a/site").is_workspace_file());
        assert_eq!(link("/a/site").title(), "site");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn opens_through_the_named_application() {
        let (program, args) = Editor::Codium.open_command("/a/site");
        assert_eq!(program, "open");
        assert_eq!(args, ["-a", "VSCodium", "/a/site"]);
        let (_, args) = Editor::Code.open_command("/a/s.code-workspace");
        assert_eq!(args, ["-a", "Visual Studio Code", "/a/s.code-workspace"]);
    }

    #[test]
    fn groups_keep_their_order_and_follow_renames_and_deletes() {
        use super::{delete_group, free_group_name, groups_of, rename_group};
        let ws = |name: &str, group: Option<&str>| Workspace {
            name: name.into(),
            group: group.map(String::from),
            ..Default::default()
        };
        let mut all = vec![ws("a", Some("Acme")), ws("b", None), ws("c", Some("Zeta"))];
        let mut listed = vec!["Empty".to_string(), "Acme".to_string()];
        // Listed first, in their order; a group only a workspace names follows.
        assert_eq!(groups_of(&all, &listed), ["Empty", "Acme", "Zeta"]);
        assert_eq!(free_group_name(&listed), "New Group");
        assert_eq!(free_group_name(&["New Group".to_string()]), "New Group 2");

        assert!(rename_group(&mut all, &mut listed, "Acme", "Acme Ltd"));
        assert_eq!(all[0].group.as_deref(), Some("Acme Ltd"));
        assert_eq!(listed, ["Empty", "Acme Ltd"]);
        assert!(!rename_group(&mut all, &mut listed, "Empty", "  "));
        // Onto another group's name: the two become one.
        assert!(rename_group(&mut all, &mut listed, "Zeta", "Acme Ltd"));
        assert_eq!(all[2].group.as_deref(), Some("Acme Ltd"));
        assert_eq!(groups_of(&all, &listed), ["Empty", "Acme Ltd"]);

        delete_group(&mut all, &mut listed, "Acme Ltd");
        assert!(all.iter().all(|w| w.group.is_none()));
        assert_eq!(all.len(), 3);
        assert_eq!(listed, ["Empty"]);
    }

    #[test]
    fn a_file_without_groups_loads_and_stays_the_same() {
        let old = r#"[{"id":"x","name":"Shop","connections":[],"code":[],"environments":[]}]"#;
        let all: Vec<Workspace> = serde_json::from_str(old).unwrap();
        assert_eq!(all[0].group, None);
        // No group, no key: an older build reads the file as before.
        assert!(!serde_json::to_string(&all).unwrap().contains("group"));
    }
}
