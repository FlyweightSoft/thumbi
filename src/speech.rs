//! Speech to text with the Mac's own engine (macOS 26 and later), by the
//! small program `thumbi-speech` beside Thumbi (macos/speech.swift). What
//! is said stays on the Mac. Elsewhere there is no such program, and no
//! microphone is offered.

use std::io::{BufRead as _, BufReader};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;

/// A language the Mac can understand.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Language {
    /// "ta_IN".
    pub id: String,
    /// "Tamil (India)".
    pub name: String,
    /// It is on this Mac; else macOS downloads it first.
    pub here: bool,
    /// One of the Mac's own languages, or of its region: listed first.
    #[serde(default)]
    pub near: bool,
}

impl Language {
    pub fn english(&self) -> bool {
        self.id == "en" || self.id.starts_with("en_")
    }
}

/// What the program says while it works.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// The microphone is on.
    Listening,
    /// All that is understood so far.
    Text(String),
    /// The end, with all that was said.
    Done(String),
    /// How much of a language is downloaded, 0 to 1.
    Getting(f32),
    /// A language is on this Mac now.
    Got,
    Failed(String),
}

fn read(line: &str) -> Option<Heard> {
    let event: Value = serde_json::from_str(line).ok()?;
    let text = |key: &str| event[key].as_str().map(|t| t.trim().to_string());
    if let Some(why) = text("error") {
        return Some(Heard::Failed(why));
    }
    if let Some(said) = text("done") {
        return Some(Heard::Done(said));
    }
    if let Some(said) = text("text") {
        return Some(Heard::Text(said));
    }
    if let Some(part) = event["getting"].as_f64() {
        return Some(Heard::Getting(part.clamp(0., 1.) as f32));
    }
    if event["got"].is_string() {
        return Some(Heard::Got);
    }
    (event["listening"] == true).then_some(Heard::Listening)
}

/// The program: `THUMBI_SPEECH`, or the one in the app.
fn program() -> Option<PathBuf> {
    if let Some(path) = crate::env::var_os("SPEECH") {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.parent()?.join("Resources/bin/thumbi-speech");
    path.is_file().then_some(path)
}

/// The languages this computer can write down, the likely ones first; none
/// where it can't. (It takes a moment: not for the main thread.)
pub fn languages() -> Vec<Language> {
    let Some(program) = program() else {
        return Vec::new();
    };
    let out = Command::new(program)
        .arg("languages")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(out) if out.status.success() => read_languages(&String::from_utf8_lossy(&out.stdout)),
        // (An older macOS can't start it.)
        _ => Vec::new(),
    }
}

fn read_languages(out: &str) -> Vec<Language> {
    #[derive(Deserialize)]
    struct Said {
        languages: Vec<Language>,
    }
    let mut all = serde_json::from_str::<Said>(out.trim())
        .map(|s| s.languages)
        .unwrap_or_default();
    all.sort_by(|a, b| (!a.near, !a.here, &a.name).cmp(&(!b.near, !b.here, &b.name)));
    all
}

/// The program at work. Dropped, it stops: its input ends, and with it the
/// microphone.
pub struct Work {
    _input: Option<ChildStdin>,
}

impl Work {
    /// Stop the microphone; what was said comes as [`Heard::Done`].
    pub fn finish(self) {}
}

/// Write down the microphone, until [`Work::finish`].
pub fn listen(language: &str) -> Result<(Work, mpsc::UnboundedReceiver<Heard>), String> {
    start(&["listen", language])
}

/// Have macOS download a language, from Apple.
pub fn get(language: &str) -> Result<(Work, mpsc::UnboundedReceiver<Heard>), String> {
    start(&["get", language])
}

fn start(args: &[&str]) -> Result<(Work, mpsc::UnboundedReceiver<Heard>), String> {
    let program = program().ok_or("This computer can't turn speech into text.")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Speech couldn't be started: {e}"))?;
    let input = child.stdin.take();
    let out = child.stdout.take();
    let (tell, heard) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut ended = false;
        for line in out.into_iter().flat_map(|o| BufReader::new(o).lines()) {
            let Some(event) = line.ok().and_then(|l| read(&l)) else {
                continue;
            };
            ended |= matches!(event, Heard::Done(_) | Heard::Got | Heard::Failed(_));
            // (Nobody waits for it any more: it is still let finish.)
            let _ = tell.send(event);
        }
        let _ = child.wait();
        if !ended {
            let _ = tell.send(Heard::Failed("It stopped before it was done.".into()));
        }
    });
    Ok((Work { _input: input }, heard))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_program_says() {
        assert_eq!(read(r#"{"listening":true}"#), Some(Heard::Listening));
        assert_eq!(
            read(r#"{"text":" உள்நுழைவு "}"#),
            Some(Heard::Text("உள்நுழைவு".into()))
        );
        assert_eq!(read(r#"{"done":""}"#), Some(Heard::Done(String::new())));
        assert_eq!(read(r#"{"getting":0.5}"#), Some(Heard::Getting(0.5)));
        assert_eq!(read(r#"{"got":"ta_IN"}"#), Some(Heard::Got));
        assert_eq!(read(r#"{"error":"No"}"#), Some(Heard::Failed("No".into())));
        assert_eq!(read("noise"), None);
    }

    #[test]
    fn likely_languages_come_first() {
        let all = read_languages(
            r#"{"languages":[{"here":false,"id":"ta_IN","name":"Tamil (India)"},
            {"here":true,"id":"en_US","name":"English (United States)"},
            {"here":false,"id":"fr_FR","name":"French (France)"},
            {"here":false,"id":"hi_IN","name":"Hindi (India)","near":true}]}"#,
        );
        let ids: Vec<&str> = all.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["hi_IN", "en_US", "fr_FR", "ta_IN"]);
        assert!(all[1].english() && !all[3].english());
        assert!(read_languages("").is_empty());
    }
}
