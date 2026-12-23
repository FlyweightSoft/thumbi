//! Make an issue and put it on a workspace's board, and change one that
//! is there: its words, who it is assigned to, and whether it is open.

use super::pull::Place;
use super::{Change, Gh, Label, Problem, Source, missing, nodes, text};

/// What a repository offers a new issue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setting {
    /// "owner/name".
    pub repo: String,
    pub labels: Vec<Label>,
    /// Who may be assigned.
    pub people: Vec<String>,
    /// Its open issues, the newest first: number and title.
    pub recent: Vec<(u64, String)>,
}

/// The issue to make.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewIssue {
    /// "owner/name".
    pub repo: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub people: Vec<String>,
}

/// An issue that was made.
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub number: u64,
    /// GitHub's own name for it.
    pub id: String,
    pub url: Option<String>,
}

const SETTING: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){
nameWithOwner hasIssuesEnabled
labels(first:100,orderBy:{field:NAME,direction:ASC}){nodes{name color}}
assignableUsers(first:100){nodes{login}}
issues(last:40,states:OPEN){nodes{number title}}}}";

/// What `repo` ("owner/name") offers a new issue.
pub fn setting(source: &Source, repo: &str) -> Result<Setting, Problem> {
    let (r, refused) = ask_setting(source, repo)?;
    read_setting(&r, refused)
}

/// Its labels and people, for one that is there (a pull request too, where
/// issues are turned off).
pub fn offers(source: &Source, repo: &str) -> Result<Setting, Problem> {
    let (mut r, refused) = ask_setting(source, repo)?;
    if !r.is_null() {
        r["hasIssuesEnabled"] = true.into();
    }
    read_setting(&r, refused)
}

fn ask_setting(
    source: &Source,
    repo: &str,
) -> Result<(serde_json::Value, Option<String>), Problem> {
    let (owner, name) = split(repo)?;
    let (data, refused) =
        Gh::new(source)?.ask(SETTING, &[("owner", owner), ("name", name)], &[])?;
    Ok((data["repository"].clone(), refused))
}

fn read_setting(r: &serde_json::Value, refused: Option<String>) -> Result<Setting, Problem> {
    if r.is_null() {
        return Err(missing(
            refused,
            "GitHub didn't find that repository.".into(),
        ));
    }
    if r["hasIssuesEnabled"] == false {
        return Err(Problem::Other(
            "Issues are turned off in that repository.".into(),
        ));
    }
    let mut recent: Vec<(u64, String)> = nodes(&r["issues"])
        .filter_map(|i| Some((i["number"].as_u64()?, text(&i["title"]))))
        .collect();
    recent.reverse();
    Ok(Setting {
        repo: text(&r["nameWithOwner"]),
        labels: nodes(&r["labels"]).map(super::label).collect(),
        people: nodes(&r["assignableUsers"])
            .map(|p| text(&p["login"]))
            .collect(),
        recent,
    })
}

/// Make it on GitHub.
pub fn create(source: &Source, new: &NewIssue) -> Result<Made, Problem> {
    let (owner, name) = split(&new.repo)?;
    if new.title.trim().is_empty() {
        return Err(Problem::Other("It needs a title.".into()));
    }
    let mut fields = vec![("title", new.title.trim()), ("body", new.body.as_str())];
    fields.extend(new.labels.iter().map(|l| ("labels[]", l.as_str())));
    fields.extend(new.people.iter().map(|p| ("assignees[]", p.as_str())));
    let made = Gh::new(source)?.send("POST", &format!("repos/{owner}/{name}/issues"), &fields)?;
    read_made(&made)
}

fn read_made(v: &serde_json::Value) -> Result<Made, Problem> {
    match (v["number"].as_u64(), v["node_id"].as_str()) {
        (Some(number), Some(id)) => Ok(Made {
            number,
            id: id.to_string(),
            url: super::web(&v["html_url"]),
        }),
        _ => Err(Problem::Other(
            "GitHub didn't say it made the issue.".into(),
        )),
    }
}

const ADD: &str = "mutation($project:ID!,$content:ID!){
added:addProjectV2ItemById(input:{projectId:$project,contentId:$content}){item{id}}}";

/// Put the issue (by its id) on the project; its card's id.
pub fn add_to_project(source: &Source, project: &str, issue: &str) -> Result<String, Problem> {
    let (data, refused) =
        Gh::new(source)?.ask(ADD, &[("project", project), ("content", issue)], &[])?;
    match data["added"]["item"]["id"].as_str() {
        Some(card) => Ok(card.to_string()),
        None => Err(missing(refused, "It wasn't put on the board.".into())),
    }
}

/// Make it, put it on the board, and give it its column. What didn't
/// happen after it was made is said, not refused: the issue is there.
pub fn create_on_board(
    source: &Source,
    new: &NewIssue,
    board: Option<(String, Option<(String, String)>)>,
) -> Result<(Made, Option<String>), Problem> {
    let made = create(source, new)?;
    let Some((project, column)) = board else {
        return Ok((made, None));
    };
    let card = match add_to_project(source, &project, &made.id) {
        Ok(card) => card,
        Err(problem) => {
            let said = format!("It isn't on the board: {}", problem.explain());
            return Ok((made, Some(said)));
        }
    };
    if let Some((field, option)) = column {
        let change = Change {
            project,
            card,
            field,
            option: Some(option),
        };
        if let Err(problem) = super::set_status(source, &change) {
            let said = format!("Its column wasn't set: {}", problem.explain());
            return Ok((made, Some(said)));
        }
    }
    Ok((made, None))
}

/// Give it another title or description. `was` is what they were when the
/// editing began: when GitHub has something else by now, nothing is sent,
/// and that is given back instead.
pub fn edit(
    source: &Source,
    place: &Place,
    was: &(String, String),
    to: &(String, String),
) -> Result<Option<(String, String)>, Problem> {
    if to.0.trim().is_empty() {
        return Err(Problem::Other("It needs a title.".into()));
    }
    let gh = Gh::new(source)?;
    let path = at(place);
    let now = gh.get(&path)?;
    let now = (text(&now["title"]), text(&now["body"]));
    if now != *was {
        return Ok(Some(now));
    }
    let mut fields = Vec::new();
    if to.0 != was.0 {
        fields.push(("title", to.0.trim()));
    }
    if to.1 != was.1 {
        fields.push(("body", to.1.as_str()));
    }
    if !fields.is_empty() {
        gh.send("PATCH", &path, &fields)?;
    }
    Ok(None)
}

/// Assign it to someone, or take that back.
pub fn assign(source: &Source, place: &Place, who: &str, on: bool) -> Result<(), Problem> {
    let method = if on { "POST" } else { "DELETE" };
    let path = format!("{}/assignees", at(place));
    let said = Gh::new(source)?.send(method, &path, &[("assignees[]", who)])?;
    // (GitHub leaves out, without a word, someone who can't be assigned.)
    match assigned(&said, who) == on {
        true => Ok(()),
        false => Err(Problem::Other(match on {
            true => format!("GitHub didn't assign it to {who}: they may not have access to it."),
            false => format!("GitHub didn't take {who} off."),
        })),
    }
}

fn assigned(issue: &serde_json::Value, who: &str) -> bool {
    (issue["assignees"].as_array().into_iter().flatten())
        .any(|a| text(&a["login"]).eq_ignore_ascii_case(who))
}

/// What becomes of an issue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    Open,
    Done,
    NotPlanned,
}

/// Close it, as done or as not planned, or open it again.
pub fn set_now(source: &Source, place: &Place, now: Now) -> Result<(), Problem> {
    let fields: &[(&str, &str)] = match now {
        Now::Open => &[("state", "open")],
        Now::Done => &[("state", "closed"), ("state_reason", "completed")],
        Now::NotPlanned => &[("state", "closed"), ("state_reason", "not_planned")],
    };
    let want = if now == Now::Open { "open" } else { "closed" };
    let said = Gh::new(source)?.send("PATCH", &at(place), fields)?;
    match said["state"] == want {
        true => Ok(()),
        false => Err(Problem::Other("GitHub didn't change it.".into())),
    }
}

fn at(place: &Place) -> String {
    format!(
        "repos/{}/{}/issues/{}",
        place.owner, place.repo, place.number
    )
}

/// Which issue or pull request a card is of.
pub fn place(repo: &str, number: u64) -> Option<Place> {
    let (owner, name) = split(repo).ok()?;
    Some(Place {
        owner: owner.to_string(),
        repo: name.to_string(),
        number: number.try_into().ok()?,
    })
}

fn split(repo: &str) -> Result<(&str, &str), Problem> {
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    match repo.split_once('/') {
        Some((owner, name)) if ok(owner) && ok(name) => Ok((owner, name)),
        _ => Err(Problem::Other(format!("\"{repo}\" isn't owner/name."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_a_repository_offers() {
        let r = json!({"nameWithOwner": "acme/web", "hasIssuesEnabled": true,
            "labels": {"nodes": [{"name": "bug", "color": "d73a4a"}]},
            "assignableUsers": {"nodes": [{"login": "ann"}, {"login": "bob"}]},
            "issues": {"nodes": [{"number": 3, "title": "Old"}, {"number": 9, "title": "New"}]}});
        let s = read_setting(&r, None).unwrap();
        assert_eq!(s.repo, "acme/web");
        assert_eq!(s.labels[0].name, "bug");
        assert_eq!(s.people, ["ann", "bob"]);
        assert_eq!(s.recent, [(9, "New".to_string()), (3, "Old".to_string())]);
        let off = json!({"nameWithOwner": "acme/web", "hasIssuesEnabled": false});
        assert!(read_setting(&off, None).is_err());
        assert!(read_setting(&serde_json::Value::Null, None).is_err());
    }

    #[test]
    fn reads_the_issue_made() {
        let made = read_made(&json!({"number": 57, "node_id": "I_1",
            "html_url": "https://github.com/acme/web/issues/57"}))
        .unwrap();
        assert_eq!((made.number, made.id.as_str()), (57, "I_1"));
        assert!(read_made(&json!({"message": "Not Found"})).is_err());
    }

    #[test]
    fn says_who_an_issue_is_assigned_to() {
        let issue = json!({"assignees": [{"login": "Ann"}]});
        assert!(assigned(&issue, "ann"));
        assert!(!assigned(&issue, "bob"));
        assert!(!assigned(&serde_json::Value::Null, "ann"));
        assert_eq!(
            at(&place("acme/web", 7).unwrap()),
            "repos/acme/web/issues/7"
        );
        assert!(place("", 7).is_none());
    }

    #[test]
    fn takes_only_an_owner_and_name() {
        assert_eq!(split("acme/web.js").unwrap(), ("acme", "web.js"));
        for bad in ["acme", "acme/", "/web", "acme/web/x", "acme/w eb", "a?b/c"] {
            assert!(split(bad).is_err(), "{bad}");
        }
    }
}
