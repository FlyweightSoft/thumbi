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

/// The folders a `.code-workspace` file lists, as written (relative to
/// the file, or whole). It is JSON with comments and trailing commas
/// allowed; folders given by `uri` (on other machines) are left out.
fn listed_folders(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&plain_json(text)) else {
        return Vec::new();
    };
    v["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["path"].as_str())
        .map(String::from)
        .collect()
}

/// JSON with comments as plain JSON: the comments and the commas before a
/// closing bracket left out (inside strings, nothing is touched).
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (',', _) => {
                // A comma with only space (or comments) before ] or }: dropped.
                let rest: String = chars.clone().collect();
                let next = plain_json_start(&rest);
                if !matches!(next, Some(']' | '}')) {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The first character of `rest` that isn't space or a comment.
fn plain_json_start(rest: &str) -> Option<char> {
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            (c, _) if c.is_whitespace() => {}
            ('/', Some('/')) => {
                chars.by_ref().find(|&c| c == '\n');
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (c, _) => return Some(c),
        }
    }
    None
}

/// All the folders `links` stand for, each once.
pub fn code_folders(links: &[CodeLink]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for folder in links.iter().flat_map(CodeLink::folders) {
        if !out.contains(&folder) {
            out.push(folder);
        }
    }
    out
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

    /// The folders it stands for: the folder itself, or those a
    /// workspace file lists (as far as they are there).
    pub fn folders(&self) -> Vec<PathBuf> {
        let path = Path::new(&self.path);
        if !self.is_workspace_file() {
            return vec![path.to_path_buf()];
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        let at = path.parent().unwrap_or(Path::new("/"));
        let mut out: Vec<PathBuf> = Vec::new();
        for folder in listed_folders(&text) {
            let folder = match folder.strip_prefix("~/").zip(dirs::home_dir()) {
                Some((rest, home)) => home.join(rest),
                None => at.join(&folder),
            };
            // ("a/../b" and "./a" as the same folder as "b" and "a".)
            let folder = folder.canonicalize().unwrap_or(folder);
            if folder.is_dir() && !out.contains(&folder) {
                out.push(folder);
            }
        }
        out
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
    /// Saved connections, by id (by name in files from before ids).
    pub connections: Vec<String>,
    pub code: Vec<CodeLink>,
    /// Sets of keys and private CLI config (dev, staging, prod…).
    pub environments: Vec<env::Environment>,
    /// The group it is listed under on the home screen (a company, a
    /// client, anything); `None`: no group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Repositories whose pull requests it lists, beside the ones its
    /// linked code comes from ("owner/name").
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    /// Its pull requests were read once: from then on what waits for you
    /// is counted for its badges.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pulls_seen: bool,
    /// No notifications of its pull requests.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pulls_quiet: bool,
    /// The GitHub project it shows as a board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<crate::github::Board>,
    /// The logins it reads pull requests with, once one was chosen.
    #[serde(skip_serializing_if = "crate::github::Logins::is_empty")]
    pub github: crate::github::Logins,
    /// When its page or a terminal of it was last opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<i64>,
}

impl Workspace {
    /// Its connection that was open last.
    pub fn last_connection<'a>(
        &self,
        saved: &'a [crate::db::SavedConnection],
    ) -> Option<&'a crate::db::SavedConnection> {
        saved
            .iter()
            .filter(|c| c.last_used.is_some() && self.connections.contains(&c.id))
            .max_by_key(|c| c.last_used)
    }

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
    let through = |id: &String| {
        saved.iter().any(|c| {
            c.id == *id && c.ssh.as_ref().and_then(|s| s.server.as_deref()) == Some(connection)
        })
    };
    all.iter()
        .filter(|w| w.connections.iter().any(|c| c == connection || through(c)))
        .collect()
}

/// The workspaces by when they were used, the last one first; those never
/// used stay in their order at the end.
///
/// A connection opened from elsewhere (the search, Connections) counts for
/// the workspace it is in. One in several counts for none of them: there is
/// no telling which it was opened for.
pub fn by_use<'a>(
    all: &'a [Workspace],
    saved: &[crate::db::SavedConnection],
) -> Vec<&'a Workspace> {
    // Whose each connection is: none's, once it is in two.
    let mut owner: std::collections::HashMap<&str, Option<usize>> = Default::default();
    for (ix, w) in all.iter().enumerate() {
        for id in &w.connections {
            let its = owner.entry(id).or_insert(Some(ix));
            if *its != Some(ix) {
                *its = None;
            }
        }
    }
    let mut used: Vec<Option<i64>> = all.iter().map(|w| w.last_used).collect();
    for c in saved {
        if let Some(Some(ix)) = owner.get(c.id.as_str()) {
            used[*ix] = used[*ix].max(c.last_used);
        }
    }
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by_key(|ix| std::cmp::Reverse(used[*ix]));
    order.into_iter().map(|ix| &all[ix]).collect()
}

/// A connection (by id) was deleted: it leaves every workspace.
pub fn forget_connection(all: &mut [Workspace], id: &str) -> bool {
    let mut changed = false;
    for workspace in all.iter_mut() {
        let before = workspace.connections.len();
        workspace.connections.retain(|c| c != id);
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

fn newer_path() -> PathBuf {
    path().with_file_name("separate-clis.json")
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
    std::fs::read_to_string(newer_path())
        .ok()
        .and_then(|text| serde_json::from_str::<env::Newer>(&text).ok())
        .unwrap_or_default()
        .put_back(&mut all);
    // Workspaces from before they had ids get one now.
    let mut added = false;
    for workspace in all.iter_mut().filter(|w| w.id.is_empty()) {
        workspace.id = env::new_id();
        added = true;
    }
    // …and links to connections by name (from before connections had ids)
    // point at the id.
    if link_by_id(&mut all, &crate::db::load_connections()) {
        added = true;
    }
    if added {
        let _ = save(&all);
    }
    all
}

/// Turn links that name a connection into links to its id. A link is
/// changed only when no connection has it as an id and exactly one has it as
/// a name. True when something changed.
pub fn link_by_id(all: &mut [Workspace], saved: &[crate::db::SavedConnection]) -> bool {
    let mut changed = false;
    for link in all.iter_mut().flat_map(|w| w.connections.iter_mut()) {
        if saved.iter().any(|c| c.id == *link) {
            continue;
        }
        let mut named = saved.iter().filter(|c| c.name == *link);
        if let (Some(c), None) = (named.next(), named.next()) {
            *link = c.id.clone();
            changed = true;
        }
    }
    changed
}

/// Whether a connection other than `except` (an id) is called `name` where
/// the two meet: in a workspace of `within` (by name), or, with `within`
/// empty, among the connections in no workspace.
pub fn name_clash(
    saved: &[crate::db::SavedConnection],
    all: &[Workspace],
    name: &str,
    except: Option<&str>,
    within: &[String],
) -> bool {
    let name = name.trim();
    saved
        .iter()
        .filter(|c| c.name.trim() == name && Some(c.id.as_str()) != except)
        .any(|other| {
            let mut its = all.iter().filter(|w| w.connections.contains(&other.id));
            if within.is_empty() {
                its.next().is_none()
            } else {
                its.any(|w| within.contains(&w.name))
            }
        })
}

/// The workspaces (by name) a connection is in.
pub fn holding(all: &[Workspace], id: &str) -> Vec<String> {
    all.iter()
        .filter(|w| w.connections.iter().any(|c| c == id))
        .map(|w| w.name.clone())
        .collect()
}

/// A connection's name with the workspace it is in, for places that list
/// connections from every workspace: "Athang One › Database". One in no
/// workspace, or in several, is just its name.
pub fn qualified_name(all: &[Workspace], conn: &crate::db::SavedConnection) -> String {
    let mut its = all.iter().filter(|w| w.connections.contains(&conn.id));
    match (its.next(), its.next()) {
        (Some(w), None) => format!("{} › {}", w.name, conn.name),
        _ => conn.name.clone(),
    }
}

pub fn save(all: &[Workspace]) -> anyhow::Result<()> {
    let newer = env::Newer::of(all);
    if newer != env::Newer::default() || newer_path().exists() {
        crate::db::write_atomic(&newer_path(), &serde_json::to_string_pretty(&newer)?)?;
    }
    crate::db::write_atomic(&path(), &serde_json::to_string_pretty(all)?)
}

#[cfg(test)]
mod tests {
    use super::{
        CodeLink, Editor, Workspace, by_use, code_folders, forget_connection, free_name,
        link_by_id, listed_folders, name_clash, qualified_name, using,
    };

    /// A saved connection with this id and name.
    fn conn(id: &str, name: &str) -> crate::db::SavedConnection {
        crate::db::SavedConnection {
            id: id.into(),
            name: name.into(),
            ..crate::db::dev_default()
        }
    }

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
            id: "pg".into(),
            name: "Database".into(),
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
    fn follows_connections_that_are_deleted() {
        let mut all = sample();
        assert!(forget_connection(&mut all, "pg"));
        assert_eq!(all[0].connections, ["box"]);
        assert!(all[1].connections.is_empty());
        assert!(!forget_connection(&mut all, "missing"));
    }

    #[test]
    fn links_by_name_from_old_files_become_ids() {
        let mut all = sample();
        // "pg" is an id already; "box" is a name (an old file).
        let saved = [conn("pg", "Postgres"), conn("b1", "box")];
        assert!(link_by_id(&mut all, &saved));
        assert_eq!(all[0].connections, ["pg", "b1"]);
        assert!(
            !link_by_id(&mut all, &saved),
            "a second pass changes nothing"
        );
        // A name two connections have is left alone (it can't be told apart).
        let mut all = sample();
        let twice = [conn("pg", "Postgres"), conn("b1", "box"), conn("b2", "box")];
        assert!(!link_by_id(&mut all, &twice));
        assert_eq!(all[0].connections, ["pg", "box"]);
    }

    #[test]
    fn names_need_only_be_unique_where_they_meet() {
        let ws = |name: &str, ids: &[&str]| Workspace {
            name: name.into(),
            connections: ids.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let all = vec![ws("Shop", &["a"]), ws("Blog", &["b"])];
        let saved = [
            conn("a", "Database"),
            conn("b", "Cache"),
            conn("c", "Loose"),
        ];
        let clash = |name: &str, except: Option<&str>, within: &[&str]| {
            let within: Vec<String> = within.iter().map(|s| s.to_string()).collect();
            name_clash(&saved, &all, name, except, &within)
        };
        // Blog may have a "Database" too; Shop may not have a second one.
        assert!(!clash("Database", None, &["Blog"]));
        assert!(clash("Database", None, &["Shop"]));
        assert!(clash(" Database ", None, &["Shop"]), "spaces don't count");
        // Renaming the one Shop already has to its own name is fine.
        assert!(!clash("Database", Some("a"), &["Shop"]));
        // Outside every workspace only the loose ones count.
        assert!(!clash("Database", None, &[]));
        assert!(clash("Loose", None, &[]));
        assert!(!clash("Loose", None, &["Shop"]));
    }

    #[test]
    fn qualifies_a_name_with_its_one_workspace() {
        let mut all = sample();
        all[0].connections = vec!["a".into()];
        all[1].connections = vec!["b".into(), "a".into()];
        assert_eq!(qualified_name(&all, &conn("b", "Cache")), "Other › Cache");
        // In two workspaces, or none: just the name.
        assert_eq!(qualified_name(&all, &conn("a", "Database")), "Database");
        assert_eq!(qualified_name(&all, &conn("c", "Loose")), "Loose");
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

    #[test]
    fn a_workspace_file_stands_for_the_folders_it_lists() {
        let text = r#"{
            // The app and its site.
            "folders": [
                { "path": "app" },
                { "path": "../shared", "name": "Shared // not a comment" },
                /* on another machine */
                { "uri": "vscode-remote://ssh/x" },
            ],
            "settings": { "a": "b", },
        }"#;
        assert_eq!(listed_folders(text), ["app", "../shared"]);
        let dir = std::env::temp_dir().join(format!("thumbi-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["work/app", "shared"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let file = dir.join("work/site.code-workspace");
        std::fs::write(&file, text).unwrap();
        let ws = CodeLink {
            path: file.to_string_lossy().to_string(),
            editor: Editor::Code,
        };
        let root = dir.canonicalize().unwrap();
        assert_eq!(ws.folders(), [root.join("work/app"), root.join("shared")]);
        // A folder stands for itself; each folder once.
        let app = CodeLink {
            path: root.join("work/app").to_string_lossy().to_string(),
            editor: Editor::Code,
        };
        assert_eq!(code_folders(&[app, ws]).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn the_workspace_used_last_comes_first() {
        let conn = |id: &str, used: Option<i64>| crate::db::SavedConnection {
            id: id.into(),
            last_used: used,
            ..crate::db::dev_default()
        };
        let ws = |name: &str, ids: &[&str], used: Option<i64>| Workspace {
            id: name.into(),
            name: name.into(),
            connections: ids.iter().map(|id| id.to_string()).collect(),
            last_used: used,
            ..Default::default()
        };
        let saved = [
            conn("a", Some(5)),
            conn("b", Some(9)),
            conn("both", Some(99)),
            conn("never", None),
        ];
        let all = [
            ws("New", &["never"], None),
            ws("Empty", &[], None),
            ws("Page", &["a"], Some(7)),
            ws("Connection", &["a2", "b", "both"], Some(1)),
            ws("Shared", &["both"], Some(8)),
        ];
        let names: Vec<&str> = (by_use(&all, &saved).iter())
            .map(|w| w.name.as_str())
            .collect();
        assert_eq!(names, ["Connection", "Shared", "Page", "New", "Empty"]);
        let last = |w: &Workspace| w.last_connection(&saved).map(|c| c.id.clone());
        assert_eq!(last(&all[3]).as_deref(), Some("both"));
        assert_eq!(last(&all[0]), None);
    }
}
