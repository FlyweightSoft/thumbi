//! Snippets: commands kept by name and typed into a terminal with one click.
//! They are the same for every server (`snippets.json` in the app's folder).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub command: String,
}

fn path() -> std::path::PathBuf {
    crate::db::app_dir().join("snippets.json")
}

pub fn load() -> Vec<Snippet> {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(list: &[Snippet]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    let path = path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// Add a snippet, or give the one of that name another command. Returns
/// what is wrong when nothing was added.
pub fn put(list: &mut Vec<Snippet>, name: &str, command: &str) -> Result<(), String> {
    let (name, command) = (name.trim(), command.trim());
    if command.is_empty() {
        return Err("Enter the command to keep.".to_string());
    }
    // No name: the command names itself.
    let name = if name.is_empty() { command } else { name };
    match list.iter_mut().find(|s| s.name == name) {
        Some(existing) => existing.command = command.to_string(),
        None => list.push(Snippet {
            name: name.to_string(),
            command: command.to_string(),
        }),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Snippet, put};

    #[test]
    fn adds_replaces_and_names_snippets() {
        let mut list = Vec::new();
        put(&mut list, " Disk ", " df -h ").unwrap();
        put(&mut list, "", "uptime").unwrap();
        put(&mut list, "Disk", "df -h /").unwrap();
        assert_eq!(
            list,
            vec![
                Snippet {
                    name: "Disk".into(),
                    command: "df -h /".into()
                },
                Snippet {
                    name: "uptime".into(),
                    command: "uptime".into()
                },
            ]
        );
        assert!(put(&mut list, "Empty", "  ").is_err());
    }
}
