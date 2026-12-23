//! What is said back on a pull request: comments on its lines, replies to
//! its discussions, comments on the whole of it, and reviews.

use serde_json::{Value, json};

use super::patch::{Kind, Line};
use super::pull::Pull;
use super::{Gh, Problem, Source, missing};

/// Where on a file's changes a comment goes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Spot {
    pub line: u32,
    /// The line is one of the file as it was before (a removed one).
    pub old_side: bool,
    /// Where a comment on more than one line starts.
    pub start: Option<(u32, bool)>,
}

impl Spot {
    /// "line 7", "lines 3–7".
    pub fn lines(&self) -> String {
        match self.start {
            Some((from, _)) if from != self.line => format!("lines {from}–{}", self.line),
            _ => format!("line {}", self.line),
        }
    }
}

/// A comment on lines, kept here until the review is sent.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Draft {
    pub path: String,
    pub spot: Spot,
    pub body: String,
    /// The code it is about, to show with it.
    pub about: Vec<Line>,
}

/// What a review comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Event {
    Comment,
    Approve,
    Changes,
}

impl Event {
    fn api(self) -> &'static str {
        match self {
            Event::Comment => "COMMENT",
            Event::Approve => "APPROVE",
            Event::Changes => "REQUEST_CHANGES",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Event::Comment => "Comment",
            Event::Approve => "Approve",
            Event::Changes => "Request Changes",
        }
    }

    /// What sending it does.
    pub fn said(self) -> &'static str {
        match self {
            Event::Comment => "Your comments are sent without approving or blocking it.",
            Event::Approve => "You approve it: it counts toward what merging needs.",
            Event::Changes => {
                "It can't be merged until you approve it, or your review is dismissed."
            }
        }
    }
}

/// The side of a line: a removed one is of the old file, the rest of the new.
fn side(line: &Line) -> Option<(u32, bool)> {
    match line.kind {
        Kind::Removed => Some((line.old?, true)),
        Kind::Added | Kind::Same => Some((line.new?, false)),
        Kind::Place | Kind::Note => None,
    }
}

/// Which of `lines` a comment is on.
pub fn at(lines: &[Line], spot: &Spot) -> Option<usize> {
    lines
        .iter()
        .position(|l| side(l) == Some((spot.line, spot.old_side)))
}

/// Where in the changes (`patch`, as GitHub sent them) a line is: GitHub
/// takes comments only on those, and on one run of them at a time.
fn in_patch(patch: &[Line], at: (u32, bool)) -> Option<usize> {
    patch.iter().position(|l| side(l) == Some(at))
}

/// Where a comment on the lines picked (`from..=to` of `shown`) goes, or
/// why there can't be one.
pub fn spot(patch: &[Line], shown: &[Line], from: usize, to: usize) -> Result<Spot, &'static str> {
    let (from, to) = (from.min(to), from.max(to));
    let picked = shown.get(from..=to).unwrap_or_default();
    let first = picked.iter().find_map(side);
    let last = picked.iter().rev().find_map(side);
    let (Some(first), Some(last)) = (first, last) else {
        return Err("Pick a line of code to comment on.");
    };
    let not_changed = "GitHub takes comments only on the changes and the lines around them.";
    let (Some(a), Some(b)) = (in_patch(patch, first), in_patch(patch, last)) else {
        return Err(not_changed);
    };
    if a > b || patch[a..=b].iter().any(|l| l.kind == Kind::Place) {
        return Err("Pick lines of one run of changes: a comment can't span two.");
    }
    Ok(Spot {
        line: last.0,
        old_side: last.1,
        start: (first != last).then_some(first),
    })
}

fn diff_side(old: bool) -> &'static str {
    if old { "LEFT" } else { "RIGHT" }
}

fn thread(draft: &Draft) -> Value {
    let mut out = json!({
        "path": draft.path,
        "line": draft.spot.line,
        "side": diff_side(draft.spot.old_side),
        "body": draft.body,
    });
    if let Some((line, old)) = draft.spot.start {
        out["startLine"] = json!(line);
        out["startSide"] = json!(diff_side(old));
    }
    out
}

const REVIEW: &str = "mutation($id:ID!,$head:GitObjectID!,$event:PullRequestReviewEvent!,
$body:String,$threads:[DraftPullRequestReviewThread]){
sent:addPullRequestReview(input:{pullRequestId:$id,commitOID:$head,event:$event,body:$body,
threads:$threads}){pullRequestReview{state}}}";

/// Send a review: what it comes to, what is said, and the comments on lines.
pub fn send(
    source: &Source,
    pull: &Pull,
    event: Event,
    body: &str,
    drafts: &[Draft],
) -> Result<String, Problem> {
    let gh = Gh::new(source)?;
    let threads: Vec<Value> = drafts.iter().map(thread).collect();
    let (sent, refused) = gh.ask_raw(
        REVIEW,
        json!({
            "id": pull.id,
            "head": pull.head,
            "event": event.api(),
            "body": body,
            "threads": threads,
        }),
    )?;
    let lines = match drafts.len() {
        0 => String::new(),
        1 => " with 1 comment on the code".to_string(),
        n => format!(" with {n} comments on the code"),
    };
    match sent["sent"]["pullRequestReview"]["state"].as_str() {
        Some("APPROVED") => Ok(format!("You approved #{}{lines}.", pull.place.number)),
        Some("CHANGES_REQUESTED") => Ok(format!(
            "You requested changes on #{}{lines}.",
            pull.place.number
        )),
        Some("COMMENTED") => Ok(format!(
            "Your review of #{} is sent{lines}.",
            pull.place.number
        )),
        _ => Err(missing(refused, "GitHub didn't take the review.".into())),
    }
}

const REPLY: &str = "mutation($thread:ID!,$body:String!){
said:addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$thread,body:$body}){
comment{id}}}";

/// Answer in a discussion about the code.
pub fn reply(source: &Source, thread: &str, body: &str) -> Result<(), Problem> {
    let gh = Gh::new(source)?;
    let (said, refused) = gh.ask(REPLY, &[("thread", thread), ("body", body)], &[])?;
    match said["said"]["comment"]["id"].is_string() {
        true => Ok(()),
        false => Err(missing(refused, "GitHub didn't take the reply.".into())),
    }
}

const COMMENT: &str = "mutation($id:ID!,$body:String!){
said:addComment(input:{subjectId:$id,body:$body}){commentEdge{node{id}}}}";

/// Say something about the whole of it.
pub fn comment(source: &Source, pull: &Pull, body: &str) -> Result<(), Problem> {
    say(source, &pull.id, body)
}

/// Comment on an issue or a pull request, by its id.
pub fn say(source: &Source, id: &str, body: &str) -> Result<(), Problem> {
    let gh = Gh::new(source)?;
    let (said, refused) = gh.ask(COMMENT, &[("id", id), ("body", body)], &[])?;
    match said["said"]["commentEdge"]["node"]["id"].is_string() {
        true => Ok(()),
        false => Err(missing(refused, "GitHub didn't take the comment.".into())),
    }
}

const RESOLVE: &str =
    "mutation($id:ID!){done:resolveReviewThread(input:{threadId:$id}){thread{isResolved}}}";
const UNRESOLVE: &str =
    "mutation($id:ID!){done:unresolveReviewThread(input:{threadId:$id}){thread{isResolved}}}";

/// Mark a discussion resolved, or open again.
pub fn resolve(source: &Source, thread: &str, resolved: bool) -> Result<(), Problem> {
    let gh = Gh::new(source)?;
    let query = if resolved { RESOLVE } else { UNRESOLVE };
    let (done, refused) = gh.ask(query, &[("id", thread)], &[])?;
    match done["done"]["thread"]["isResolved"].as_bool() {
        Some(now) if now == resolved => Ok(()),
        _ => Err(missing(refused, "GitHub didn't change it.".into())),
    }
}

/// The change a comment suggests: what its last ```suggestion block says
/// the lines should be instead (nothing: they go).
pub fn suggestion(body: &str) -> Option<String> {
    let mut found = None;
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        let opening = line.trim();
        let ticks = opening.len() - opening.trim_start_matches('`').len();
        if ticks < 3 || opening[ticks..].trim() != "suggestion" {
            continue;
        }
        let fence = &opening[..ticks];
        let mut kept: Vec<&str> = Vec::new();
        let mut closed = false;
        for line in lines.by_ref() {
            if line.trim() == fence {
                closed = true;
                break;
            }
            kept.push(line.trim_end_matches('\r'));
        }
        if closed {
            found = Some(kept.join("\n"));
        }
    }
    found
}

/// A block of code to suggest in place of these lines, to start from.
pub fn suggestion_of(lines: &[Line]) -> String {
    let code: Vec<&str> = lines
        .iter()
        .filter(|l| matches!(l.kind, Kind::Same | Kind::Added))
        .map(|l| l.text.as_str())
        .collect();
    // A fence longer than any run of ticks in the code.
    let longest = code
        .iter()
        .flat_map(|l| l.split(|c| c != '`'))
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}suggestion\n{}\n{fence}", code.join("\n"))
}

/// `text` with its lines `from` to `to` (counted from 1) put as `with`
/// says. `None`: it hasn't those lines.
pub fn suggested(text: &str, from: u32, to: u32, with: &str) -> Option<String> {
    let crlf = text.contains("\r\n");
    let ending = if crlf { "\r\n" } else { "\n" };
    let last_newline = text.ends_with('\n');
    let mut lines: Vec<&str> = text.lines().collect();
    let (from, to) = (from as usize, to as usize);
    if from == 0 || from > to || to > lines.len() {
        return None;
    }
    let new: Vec<&str> = match with.is_empty() {
        true => Vec::new(),
        false => with.lines().collect(),
    };
    lines.splice(from - 1..to, new);
    let mut out = lines.join(ending);
    if last_newline && !lines.is_empty() {
        out.push_str(ending);
    }
    Some(out)
}

const BLOB: &str = "query($owner:String!,$repo:String!,$at:String!){
repository(owner:$owner,name:$repo){object(expression:$at){... on Blob{text isBinary isTruncated}}}}";

const COMMIT: &str = "mutation($input:CreateCommitOnBranchInput!){
made:createCommitOnBranch(input:$input){commit{oid}}}";

/// Commit what a comment in `thread` suggests to the pull request's branch.
/// Refused if the branch moved on since `pull` was read.
pub fn apply(
    source: &Source,
    pull: &Pull,
    thread: &super::pull::Thread,
    with: &str,
    by: &str,
) -> Result<String, Problem> {
    let not = |why: &str| Problem::Other(why.to_string());
    let repo = pull
        .head_repo
        .as_deref()
        .ok_or_else(|| not("Its branch is gone."))?;
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| not("Its branch is gone."))?;
    let to = thread.line.ok_or_else(|| not("It isn't about lines."))?;
    let from = thread.start.unwrap_or(to);
    let gh = Gh::new(source)?;
    let at = format!("{}:{}", pull.head, thread.path);
    let (found, refused) = gh.ask(BLOB, &[("owner", owner), ("repo", name), ("at", &at)], &[])?;
    let blob = &found["repository"]["object"];
    if blob["isBinary"] == true || blob["isTruncated"] == true {
        return Err(not("The file is too big to change here."));
    }
    let Some(text) = blob["text"].as_str() else {
        return Err(missing(refused, format!("{} wasn't found.", thread.path)));
    };
    let changed = suggested(text, from, to, with)
        .ok_or_else(|| not("The file no longer has those lines."))?;
    let headline = match by.is_empty() {
        true => "Apply suggestion".to_string(),
        false => format!("Apply suggestion from @{by}"),
    };
    use base64::Engine as _;
    let (made, refused) = gh.ask_raw(
        COMMIT,
        json!({ "input": {
            "branch": { "repositoryNameWithOwner": repo, "branchName": pull.head_branch },
            "expectedHeadOid": pull.head,
            "message": { "headline": headline },
            "fileChanges": { "additions": [{
                "path": thread.path,
                "contents": base64::engine::general_purpose::STANDARD.encode(changed),
            }]},
        }}),
    )?;
    match made["made"]["commit"]["oid"].as_str() {
        Some(_) => Ok(format!(
            "The suggestion is committed to {}. Its checks run again.",
            pull.branch
        )),
        None => Err(missing(refused, "GitHub didn't commit it.".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::patch;

    fn lines() -> Vec<Line> {
        patch::parse("@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -10,2 +10,2 @@\n x\n-y\n+Y").0
    }

    #[test]
    fn a_comment_goes_on_the_side_of_its_line() {
        let l = lines();
        // " a" is the new file's line 1.
        assert_eq!(
            spot(&l, &l, 1, 1),
            Ok(Spot {
                line: 1,
                old_side: false,
                start: None
            })
        );
        // "-b" is the old file's line 2.
        assert_eq!(
            spot(&l, &l, 2, 2),
            Ok(Spot {
                line: 2,
                old_side: true,
                start: None
            })
        );
        // From "-b" to "+B": starts on the old side, ends on the new.
        let s = spot(&l, &l, 3, 2).unwrap();
        assert_eq!((s.line, s.old_side, s.start), (2, false, Some((2, true))));
        assert_eq!(s.lines(), "line 2");
    }

    #[test]
    fn not_across_two_runs_of_changes_nor_off_them() {
        let l = lines();
        assert!(spot(&l, &l, 1, 7).is_err());
        // The place line alone has no code.
        assert!(spot(&l, &l, 0, 0).is_err());
        // A line of the whole file that GitHub didn't send.
        let whole = vec![Line {
            kind: Kind::Same,
            old: Some(5),
            new: Some(5),
            text: "far".into(),
        }];
        assert!(spot(&l, &whole, 0, 0).is_err());
    }

    #[test]
    fn a_comment_on_many_lines_says_where_it_starts() {
        let d = Draft {
            path: "a.rs".into(),
            spot: Spot {
                line: 7,
                old_side: false,
                start: Some((3, false)),
            },
            body: "hm".into(),
            about: vec![],
        };
        let t = thread(&d);
        assert_eq!(t["startLine"], 3);
        assert_eq!(t["side"], "RIGHT");
        assert_eq!(d.spot.lines(), "lines 3–7");
    }

    #[test]
    fn a_suggestion_is_read_from_its_block() {
        let body = "Better:\r\n```suggestion\r\nlet a = 1;\r\nlet b = 2;\r\n```\r\nok?";
        assert_eq!(suggestion(body).as_deref(), Some("let a = 1;\nlet b = 2;"));
        assert_eq!(suggestion("```suggestion\n```").as_deref(), Some(""));
        assert_eq!(suggestion("```rust\nx\n```"), None);
        assert_eq!(suggestion("```suggestion\nnever closed"), None);
        // The last one counts; a longer fence holds ``` inside.
        let two = "```suggestion\na\n```\n````suggestion\n```\nb\n````";
        assert_eq!(suggestion(two).as_deref(), Some("```\nb"));
    }

    #[test]
    fn a_suggestion_starts_from_the_lines_as_they_are_now() {
        let l = lines();
        assert_eq!(suggestion_of(&l[1..4]), "```suggestion\na\nB\n```");
        let ticks = patch::parse("@@ -1 +1 @@\n+x = ```").0;
        assert_eq!(suggestion_of(&ticks), "````suggestion\nx = ```\n````");
    }

    #[test]
    fn a_suggestion_takes_the_place_of_its_lines() {
        let text = "a\nb\nc\n";
        assert_eq!(suggested(text, 2, 2, "B").as_deref(), Some("a\nB\nc\n"));
        assert_eq!(
            suggested(text, 1, 2, "x\ny\nz").as_deref(),
            Some("x\ny\nz\nc\n")
        );
        assert_eq!(suggested(text, 3, 3, "").as_deref(), Some("a\nb\n"));
        assert_eq!(suggested("a\r\nb", 2, 2, "B").as_deref(), Some("a\r\nB"));
        assert_eq!(suggested(text, 3, 4, "x"), None);
        assert_eq!(suggested(text, 0, 1, "x"), None);
    }
}
