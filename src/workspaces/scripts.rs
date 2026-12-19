//! A project's named scripts: `workspace.scripts.json` at the root of a
//! linked code folder lists them (a name, the command to run, and
//! optionally the command that undoes it). The file lives in the source
//! code and is only ever read here. What was run on this machine is kept
//! in the app's own data.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The list file's name, at the root of a code folder.
pub const FILE: &str = "workspace.scripts.json";

/// The shell variable that names where a run reports its exit status.
pub const DONE_VARIABLE: &str = "WORKSPACE_SCRIPT_DONE";

/// A starting point to copy into a project.
pub const EXAMPLE: &str = r#"{
  "scripts": [
    {
      "name": "Setup Project",
      "about": "Install what the project needs on this machine",
      "run": "./scripts/setup.sh",
      "undo": "./scripts/teardown.sh"
    },
    {
      "name": "Seed Data",
      "run": "npm run seed",
      "confirm": true
    }
  ]
}
"#;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Script {
    pub name: String,
    /// A line about what it does.
    pub about: String,
    /// The command line to run: a script file, `make setup`, anything.
    pub run: String,
    /// The command line that removes what `run` set up.
    pub undo: Option<String>,
    /// Where to run, relative to the code folder (its root when absent).
    pub folder: Option<String>,
    /// Ask before running.
    pub confirm: bool,
}

#[derive(Deserialize)]
struct ListFile {
    #[serde(default)]
    scripts: Vec<Script>,
}

impl Script {
    /// The folder the script runs in.
    pub fn place(&self, root: &Path) -> PathBuf {
        match self.folder.as_deref().map(str::trim) {
            Some(folder) if !folder.is_empty() => root.join(folder),
            _ => root.to_path_buf(),
        }
    }

    /// The command for a run, or for its undo.
    pub fn command(&self, undo: bool) -> Option<&str> {
        if undo {
            self.undo
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
        } else {
            Some(self.run.trim())
        }
    }
}

/// Read a list file's text. Every script needs a name and a command, and
/// names are not repeated (they are what a script is known by).
pub fn parse(text: &str) -> Result<Vec<Script>, String> {
    let file: ListFile =
        serde_json::from_str(text).map_err(|e| format!("{FILE} can't be read: {e}"))?;
    let mut seen: Vec<&str> = Vec::new();
    for (ix, script) in file.scripts.iter().enumerate() {
        let name = script.name.trim();
        if name.is_empty() {
            return Err(format!("Script {} in {FILE} has no \"name\".", ix + 1));
        }
        if script.run.trim().is_empty() {
            return Err(format!("“{name}” in {FILE} has no \"run\" command."));
        }
        if seen.contains(&name) {
            return Err(format!("{FILE} has two scripts named “{name}”."));
        }
        seen.push(name);
    }
    Ok(file
        .scripts
        .into_iter()
        .map(|mut s| {
            s.name = s.name.trim().to_string();
            s
        })
        .collect())
}

/// A code folder's scripts; `None` when it has no list file.
pub fn load(root: &Path) -> Option<Result<Vec<Script>, String>> {
    let file = root.join(FILE);
    if !file.is_file() {
        return None;
    }
    Some(
        std::fs::read_to_string(&file)
            .map_err(|e| format!("{}: {e}", file.display()))
            .and_then(|text| parse(&text)),
    )
}

/// The line typed into the shell: the command, then its exit status
/// written where the app looks for it.
pub fn line(command: &str) -> String {
    // (fish has its own name for the status, and refuses `$?`.)
    #[cfg(unix)]
    let fish = crate::installed::login_shell().ends_with("fish");
    #[cfg(not(unix))]
    let fish = false;
    let status = if fish { "$status" } else { "$?" };
    format!("{}; echo {status} > \"${DONE_VARIABLE}\"", command.trim())
}

/// What happened the last time a script was run on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum State {
    Ran { at: i64 },
    Failed { code: i32, at: i64 },
    Undone { at: i64 },
    UndoFailed { code: i32, at: i64 },
}

impl State {
    /// The state after a run (or an undo) ended with `code`.
    pub fn after(undo: bool, code: i32, at: i64) -> State {
        match (undo, code) {
            (false, 0) => State::Ran { at },
            (false, code) => State::Failed { code, at },
            (true, 0) => State::Undone { at },
            (true, code) => State::UndoFailed { code, at },
        }
    }

    /// What it set up is (as far as is known) still there.
    pub fn set_up(self) -> bool {
        matches!(self, State::Ran { .. } | State::UndoFailed { .. })
    }

    pub fn failed(self) -> bool {
        matches!(self, State::Failed { .. } | State::UndoFailed { .. })
    }

    /// "Ran today 14:02", "Failed (exit 1) 3 Dec 09:15"…
    pub fn label(self) -> String {
        let (what, at) = match self {
            State::Ran { at } => ("Ran".to_string(), at),
            State::Failed { code, at } => (format!("Failed (exit {code})"), at),
            State::Undone { at } => ("Undone".to_string(), at),
            State::UndoFailed { code, at } => (format!("Undo failed (exit {code})"), at),
        };
        format!("{what} {}", when(at, chrono::Local::now()))
    }
}

/// "today 14:02", or "3 Dec 14:02" for another day.
fn when(at: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::TimeZone as _;
    let Some(then) = chrono::Local.timestamp_opt(at, 0).single() else {
        return String::new();
    };
    if then.date_naive() == now.date_naive() {
        then.format("today %H:%M").to_string()
    } else {
        then.format("%-d %b %H:%M").to_string()
    }
}

/// What a script's state is filed under.
pub fn key(workspace_id: &str, root: &Path, name: &str) -> String {
    format!("{workspace_id}|{}|{name}", root.display())
}

fn states_path() -> PathBuf {
    crate::db::connections_path().with_file_name("scripts-state.json")
}

pub fn load_states() -> HashMap<String, State> {
    std::fs::read_to_string(states_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Save the states; with none left, the file goes too.
pub fn save_states(states: &HashMap<String, State>) {
    if states.is_empty() {
        let _ = std::fs::remove_file(states_path());
    } else if let Ok(text) = serde_json::to_string_pretty(states) {
        let _ = crate::db::write_atomic(&states_path(), &text);
    }
}

/// A workspace was deleted: nothing is remembered about its scripts.
pub fn forget_workspace(states: &mut HashMap<String, State>, workspace_id: &str) -> bool {
    let before = states.len();
    let prefix = format!("{workspace_id}|");
    states.retain(|key, _| !key.starts_with(&prefix));
    states.len() != before
}

/// Where runs report their exit status.
pub fn runs_folder() -> PathBuf {
    crate::db::connections_path().with_file_name("script-runs")
}

/// The exit status a finished run left in `marker`.
pub fn finished(marker: &Path) -> Option<i32> {
    let text = std::fs::read_to_string(marker).ok()?;
    text.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{EXAMPLE, Script, State, forget_workspace, key, line, parse, when};
    use std::collections::HashMap;
    use std::path::Path;

    #[test]
    fn reads_the_example() {
        let scripts = parse(EXAMPLE).unwrap();
        assert_eq!(scripts.len(), 2);
        assert_eq!(scripts[0].name, "Setup Project");
        assert_eq!(scripts[0].command(false), Some("./scripts/setup.sh"));
        assert_eq!(scripts[0].command(true), Some("./scripts/teardown.sh"));
        assert_eq!(scripts[1].command(true), None);
        assert!(scripts[1].confirm && !scripts[0].confirm);
    }

    #[test]
    fn says_what_is_wrong_with_a_file() {
        assert!(parse("{").unwrap_err().contains("can't be read"));
        let no_name = parse(r#"{"scripts":[{"run":"x"}]}"#).unwrap_err();
        assert!(no_name.contains("no \"name\""), "{no_name}");
        let no_run = parse(r#"{"scripts":[{"name":"A"}]}"#).unwrap_err();
        assert!(no_run.contains("“A”") && no_run.contains("\"run\""));
        let twice = parse(r#"{"scripts":[{"name":"A","run":"x"},{"name":" A ","run":"y"}]}"#);
        assert!(twice.unwrap_err().contains("two scripts"));
        // Keys this version doesn't know are fine, and so is an empty file.
        assert!(parse(r#"{"version":2,"scripts":[{"name":"A","run":"x","later":1}]}"#).is_ok());
        assert!(parse("{}").unwrap().is_empty());
    }

    #[test]
    fn runs_where_the_file_says() {
        let root = Path::new("/src/app");
        let script = |folder: Option<&str>| Script {
            folder: folder.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(script(None).place(root), root);
        assert_eq!(script(Some(" ")).place(root), root);
        assert_eq!(script(Some("api")).place(root), Path::new("/src/app/api"));
    }

    #[test]
    fn the_typed_line_reports_the_exit_status() {
        assert_eq!(
            line(" make setup "),
            "make setup; echo $? > \"$WORKSPACE_SCRIPT_DONE\""
        );
    }

    #[test]
    fn states_follow_runs_and_undos() {
        assert_eq!(State::after(false, 0, 5), State::Ran { at: 5 });
        assert_eq!(State::after(false, 2, 5), State::Failed { code: 2, at: 5 });
        assert_eq!(State::after(true, 0, 5), State::Undone { at: 5 });
        assert!(State::after(true, 1, 5).set_up() && State::after(true, 1, 5).failed());
        assert!(State::Ran { at: 1 }.set_up());
        assert!(!State::Undone { at: 1 }.set_up() && !State::Failed { code: 1, at: 1 }.set_up());
        // Round trip, as the state file holds it.
        let mut all = HashMap::new();
        all.insert(key("w1", Path::new("/a b"), "Setup"), State::Ran { at: 9 });
        all.insert(key("w2", Path::new("/c"), "Setup"), State::Undone { at: 9 });
        let text = serde_json::to_string(&all).unwrap();
        assert_eq!(
            serde_json::from_str::<HashMap<String, State>>(&text).unwrap(),
            all
        );
        assert!(forget_workspace(&mut all, "w1"));
        assert_eq!(all.len(), 1);
        assert!(!forget_workspace(&mut all, "w1"));
    }

    #[test]
    fn times_read_as_today_or_a_date() {
        use chrono::TimeZone as _;
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 3, 18, 0, 0)
            .unwrap();
        let earlier = chrono::Local
            .with_ymd_and_hms(2026, 12, 3, 9, 5, 0)
            .unwrap();
        let before = chrono::Local
            .with_ymd_and_hms(2026, 11, 30, 9, 5, 0)
            .unwrap();
        assert_eq!(when(earlier.timestamp(), now), "today 09:05");
        assert_eq!(when(before.timestamp(), now), "30 Nov 09:05");
    }

    /// A real setup script and its undo, run the way the app runs them: in
    /// a login shell, with the exit status reported to the marker file.
    #[cfg(unix)]
    #[test]
    fn a_real_setup_and_its_undo_report_back() {
        use crate::ssh::shell::In;
        let root = std::env::temp_dir().join(format!(
            "workspace scripts test {}",
            crate::workspaces::env::new_id()
        ));
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::write(
            root.join("scripts/setup.sh"),
            "#!/bin/sh\nmkdir -p installed && echo ok > installed/tool\n",
        )
        .unwrap();
        std::fs::write(
            root.join("scripts/teardown.sh"),
            "#!/bin/sh\nrm -rf installed\n",
        )
        .unwrap();
        std::fs::write(
            root.join(super::FILE),
            r#"{"scripts":[
                {"name":"Setup","run":"sh scripts/setup.sh","undo":"sh scripts/teardown.sh"},
                {"name":"Broken","run":"sh -c 'exit 3'"}]}"#,
        )
        .unwrap();
        let scripts = super::load(&root).unwrap().unwrap();
        let run = |command: &str| -> i32 {
            let marker = root.join(format!("{}.exit", crate::workspaces::env::new_id()));
            let variables = vec![(
                super::DONE_VARIABLE.to_string(),
                marker.to_string_lossy().to_string(),
            )];
            let shell = crate::term::local::open(variables, Some(root.clone()), 80, 24).unwrap();
            let typed = format!("{}\r", line(command));
            shell.tx.send(In::Data(typed.into_bytes())).unwrap();
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                if let Some(code) = super::finished(&marker) {
                    return code;
                }
                assert!(
                    std::time::Instant::now() < limit,
                    "no report from {command}"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        assert_eq!(run(scripts[0].command(false).unwrap()), 0);
        assert!(root.join("installed/tool").exists());
        assert_eq!(run(scripts[0].command(true).unwrap()), 0);
        assert!(!root.join("installed").exists());
        assert_eq!(run(scripts[1].command(false).unwrap()), 3);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
