//! Looking after a pull request from its page: why a check failed and
//! running it again, who is asked for a review, its labels, whether it is
//! ready, and closing or opening it again.

use serde_json::Value;

use super::pull::{Asked, Place, Pull};
use super::{Gh, Label, Problem, Source, missing, nodes, text};

/// How many lines of a log are shown: the ones that end in its error.
const TAIL: usize = 60;

/// The end of a check's log, where it failed.
pub fn log(source: &Source, place: &Place, job: u64) -> Result<String, Problem> {
    let gh = Gh::new(source)?;
    let Place { owner, repo, .. } = place;
    let log = gh.get_text(&format!("repos/{owner}/{repo}/actions/jobs/{job}/logs"))?;
    Ok(tail(&log))
}

/// The lines that tell why: those up to its last error (the step that
/// failed, as far as there is room), without times, colours or GitHub's
/// marks.
pub fn tail(log: &str) -> String {
    let lines: Vec<String> = log.lines().map(plain).collect();
    let errors = |l: &String| l.starts_with("##[error]");
    let end = lines
        .iter()
        .rposition(errors)
        .map_or(lines.len(), |i| i + 1);
    // From where its step began, if that fits.
    let begun = lines[..end]
        .iter()
        .rposition(|l| l.starts_with("##[group]Run "))
        .filter(|&i| end - i <= TAIL);
    let start = begun.unwrap_or(end.saturating_sub(TAIL));
    let shown: Vec<String> = lines[start..end]
        .iter()
        .filter(|l| !l.starts_with("##[endgroup]"))
        .map(|l| {
            for (mark, said) in [
                ("##[error]", "Error: "),
                ("##[warning]", "Warning: "),
                ("##[group]", "▸ "),
                ("##[notice]", "Notice: "),
            ] {
                if let Some(rest) = l.strip_prefix(mark) {
                    return format!("{said}{rest}");
                }
            }
            l.clone()
        })
        .collect();
    let text = shown.join("\n");
    match text.trim().is_empty() {
        true => "The log is empty.".to_string(),
        false => text,
    }
}

/// A line without the time it starts with and its colour codes.
fn plain(line: &str) -> String {
    let line = line.trim_start_matches('\u{feff}');
    // "2024-05-01T10:00:00.1234567Z text"
    let b = line.as_bytes();
    let line = match line.split_once(' ') {
        Some((time, rest))
            if b.len() > 20 && b[4] == b'-' && b[10] == b'T' && time.ends_with('Z') =>
        {
            rest
        }
        _ => line,
    };
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            // (Up to its letter.)
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_string()
}

/// Run the failed jobs of these workflow runs again.
pub fn run_again(source: &Source, place: &Place, runs: &[u64]) -> Result<String, Problem> {
    let gh = Gh::new(source)?;
    let Place { owner, repo, .. } = place;
    for run in runs {
        gh.send(
            "POST",
            &format!("repos/{owner}/{repo}/actions/runs/{run}/rerun-failed-jobs"),
            &[],
        )?;
    }
    Ok(match runs.len() {
        1 => "Its failed jobs run again.".to_string(),
        n => format!("The failed jobs of {n} workflows run again."),
    })
}

/// Who may be asked for a review: those GitHub suggests first, then the
/// rest who may change the repository, without its author.
pub fn reviewers(source: &Source, pull: &Pull) -> Result<Vec<String>, Problem> {
    const WHO: &str = "query($owner:String!,$repo:String!,$number:Int!){
repository(owner:$owner,name:$repo){assignableUsers(first:100){nodes{login}}
 pullRequest(number:$number){suggestedReviewers{reviewer{login}}}}}";
    let gh = Gh::new(source)?;
    let place = &pull.place;
    let (data, refused) = gh.ask(
        WHO,
        &[("owner", &place.owner), ("repo", &place.repo)],
        &[("number", place.number)],
    )?;
    let repo = &data["repository"];
    if repo.is_null() {
        return Err(missing(refused, "GitHub didn't say who may review.".into()));
    }
    let mut out: Vec<String> = Vec::new();
    let suggested = repo["pullRequest"]["suggestedReviewers"].as_array();
    let suggested = suggested.into_iter().flatten().map(|s| &s["reviewer"]);
    for who in suggested.chain(nodes(&repo["assignableUsers"])) {
        let login = text(&who["login"]);
        if !login.is_empty() && login != pull.author && !out.contains(&login) {
            out.push(login);
        }
    }
    Ok(out)
}

/// Ask someone for a review (again, if they gave one), or take that back.
pub fn ask_review(
    source: &Source,
    place: &Place,
    who: &Asked,
    ask: bool,
) -> Result<String, Problem> {
    let gh = Gh::new(source)?;
    let Place {
        owner,
        repo,
        number,
    } = place;
    let field = if who.team {
        "team_reviewers[]"
    } else {
        "reviewers[]"
    };
    let method = if ask { "POST" } else { "DELETE" };
    gh.send(
        method,
        &format!("repos/{owner}/{repo}/pulls/{number}/requested_reviewers"),
        &[(field, &who.who)],
    )?;
    Ok(match ask {
        true => format!("{} is asked for a review.", who.who),
        false => format!("{} isn't asked for a review any more.", who.who),
    })
}

/// The repository's labels.
pub fn labels(source: &Source, place: &Place) -> Result<Vec<Label>, Problem> {
    const LABELS: &str = "query($owner:String!,$repo:String!){
repository(owner:$owner,name:$repo){labels(first:100,orderBy:{field:NAME,direction:ASC}){
 nodes{name color}}}}";
    let gh = Gh::new(source)?;
    let (data, refused) = gh.ask(
        LABELS,
        &[("owner", &place.owner), ("repo", &place.repo)],
        &[],
    )?;
    let repo = &data["repository"];
    if repo.is_null() {
        return Err(missing(refused, "GitHub didn't list its labels.".into()));
    }
    Ok(nodes(&repo["labels"]).map(super::label).collect())
}

/// Put a label on it, or take one off.
pub fn set_label(source: &Source, place: &Place, name: &str, on: bool) -> Result<String, Problem> {
    let gh = Gh::new(source)?;
    let Place {
        owner,
        repo,
        number,
    } = place;
    let issue = format!("repos/{owner}/{repo}/issues/{number}/labels");
    match on {
        true => gh.send("POST", &issue, &[("labels[]", name)])?,
        false => gh.send("DELETE", &format!("{issue}/{}", segment(name)), &[])?,
    };
    Ok(match on {
        true => format!("It is labelled {name}."),
        false => format!("{name} is taken off."),
    })
}

/// A name as one part of an address.
fn segment(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Make a draft ready for review, or the other way.
pub fn set_ready(source: &Source, pull: &Pull, ready: bool) -> Result<String, Problem> {
    const READY: &str = "mutation($id:ID!){
done:markPullRequestReadyForReview(input:{pullRequestId:$id}){pullRequest{isDraft}}}";
    const DRAFT: &str = "mutation($id:ID!){
done:convertPullRequestToDraft(input:{pullRequestId:$id}){pullRequest{isDraft}}}";
    let gh = Gh::new(source)?;
    let query = if ready { READY } else { DRAFT };
    let (data, refused) = gh.ask(query, &[("id", &pull.id)], &[])?;
    match data["done"]["pullRequest"]["isDraft"].as_bool() {
        Some(draft) if draft != ready => Ok(match ready {
            true => "It is ready for review: those asked hear of it.".to_string(),
            false => "It is a draft again.".to_string(),
        }),
        _ => Err(missing(refused, "GitHub didn't change it.".into())),
    }
}

/// Close it without merging, or open it again.
pub fn set_open(source: &Source, pull: &Pull, open: bool) -> Result<String, Problem> {
    const CLOSE: &str = "mutation($id:ID!){
done:closePullRequest(input:{pullRequestId:$id}){pullRequest{state}}}";
    const REOPEN: &str = "mutation($id:ID!){
done:reopenPullRequest(input:{pullRequestId:$id}){pullRequest{state}}}";
    let gh = Gh::new(source)?;
    let query = if open { REOPEN } else { CLOSE };
    let (data, refused) = gh.ask(query, &[("id", &pull.id)], &[])?;
    let state: &Value = &data["done"]["pullRequest"]["state"];
    match (state.as_str(), open) {
        (Some("OPEN"), true) => Ok("It is open again.".to_string()),
        (Some("CLOSED"), false) => Ok("It is closed. Its branch is kept.".to_string()),
        _ => Err(missing(refused, "GitHub didn't change it.".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::{segment, tail};

    #[test]
    fn a_log_is_cut_to_the_step_that_failed() {
        let log = "\u{feff}2024-05-01T10:00:00.0000000Z ##[group]Run actions/checkout@v4\n\
            2024-05-01T10:00:01.0000000Z Fetching\n\
            2024-05-01T10:00:02.0000000Z ##[endgroup]\n\
            2024-05-01T10:00:03.0000000Z ##[group]Run cargo test\n\
            2024-05-01T10:00:04.0000000Z \u{1b}[1m\u{1b}[31mtest a ... FAILED\u{1b}[0m\n\
            2024-05-01T10:00:05.0000000Z ##[error]Process completed with exit code 101.\n\
            2024-05-01T10:00:06.0000000Z Post job cleanup.\n";
        assert_eq!(
            tail(log),
            "▸ Run cargo test\ntest a ... FAILED\nError: Process completed with exit code 101."
        );
    }

    #[test]
    fn a_log_without_an_error_shows_its_end() {
        let log: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        let shown = tail(&log);
        assert!(shown.starts_with("line 41\n"));
        assert!(shown.ends_with("line 100"));
        assert_eq!(tail(""), "The log is empty.");
    }

    #[test]
    fn a_label_name_fits_in_an_address() {
        assert_eq!(segment("good first issue"), "good%20first%20issue");
        assert_eq!(segment("a/b"), "a%2Fb");
    }
}
