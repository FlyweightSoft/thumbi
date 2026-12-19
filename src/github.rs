//! GitHub Projects, read through the GitHub CLI (`gh`) with the login of
//! a workspace's profile or of this computer: which projects there are, a
//! project's cards, and what a card's details show. Nothing here changes
//! anything on GitHub: every call is a GraphQL query.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::workspaces::Workspace;

/// GitHub hands out cards a hundred at a time; a project with more than
/// this many pages is shown in part, and the board says so.
const PAGES: usize = 20;
/// The one GitHub that boards are read from.
pub const HOST: &str = "github.com";
/// A `gh` that hasn't answered by then is stopped.
const WAIT: Duration = Duration::from_secs(60);

/// The project a workspace shows, and how (kept in `workspaces.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Board {
    /// The organisation or user it belongs to.
    pub owner: String,
    pub number: u32,
    /// As it was called when last read.
    pub title: String,
    /// The profile (by id) whose `gh` login reads it; empty: this
    /// computer's own.
    pub profile: String,
    pub table: bool,
    /// What the board's columns stand for ([`By::key`]; empty: the
    /// project's status field).
    pub columns: String,
    /// What the table's rows are grouped by.
    pub groups: String,
}

/// Why GitHub couldn't be read.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// `gh` isn't installed.
    NoGh,
    /// Nobody is signed in.
    SignedOut,
    /// A profile with a `gh` of its own, and no login kept in it.
    NoLogin,
    /// GitHub no longer takes the token in this variable.
    BadToken(String),
    /// The login may not read projects. With the name of the variable that
    /// holds its token, when it comes from one.
    NoPermission(Option<String>),
    Other(String),
}

impl Problem {
    pub fn explain(&self) -> String {
        match self {
            Problem::NoGh => "Boards are read with the GitHub CLI (gh), which isn't installed.",
            Problem::SignedOut => "The GitHub CLI (gh) isn't signed in here.",
            Problem::NoLogin => {
                "This profile's GitHub CLI (gh) has no login of its own. Sign in, so that the \
                 board is never read with another account of this computer."
            }
            Problem::BadToken(name) => {
                return format!(
                    "GitHub no longer accepts the token in {name}. Replace it with a new one that \
                     has the read:project scope."
                );
            }
            Problem::NoPermission(None) => {
                "This GitHub login isn't allowed to read projects yet. Give it the permission in \
                 a terminal here: it opens GitHub in your browser to confirm."
            }
            Problem::NoPermission(Some(name)) => {
                return format!(
                    "The token in {name} isn't allowed to read projects. Give the token the \
                     read:project scope on GitHub, or replace it with one that has it."
                );
            }
            Problem::Other(e) => e,
        }
        .to_string()
    }

    /// The user can put it right in a terminal: worth looking again soon.
    pub fn fixable(&self) -> bool {
        matches!(
            self,
            Problem::NoGh | Problem::SignedOut | Problem::NoLogin | Problem::NoPermission(None)
        )
    }
}

/// How `gh` is started so that it uses one login and no other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Access {
    pub set: Vec<(String, String)>,
    /// Variables of the app's own that would sign it in as someone else.
    pub unset: Vec<&'static str>,
    /// The variable the login comes from, when it is a token in one.
    pub token: Option<String>,
}

/// Whose login to read GitHub with.
#[derive(Clone)]
pub struct Source {
    pub workspace: Workspace,
    /// A profile's id, or empty for this computer's own login.
    pub profile: String,
}

impl Source {
    /// Reads the keychain, so not for the main thread.
    fn access(&self) -> Result<Access, Problem> {
        // A token around the app itself, which gh uses before any login.
        let around = || {
            ["GH_TOKEN", "GITHUB_TOKEN"]
                .into_iter()
                .find(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
                .map(String::from)
        };
        if self.profile.is_empty() {
            return Ok(Access {
                token: around(),
                ..Default::default()
            });
        }
        // (Never this computer's login instead: it may be another client's.)
        let Some(profile) = self
            .workspace
            .environments
            .iter()
            .find(|e| e.id == self.profile)
        else {
            return Err(Problem::Other(
                "The profile this board used was deleted. Choose the project again, with the \
                 login to read it with."
                    .to_string(),
            ));
        };
        match profile.gh(&self.workspace) {
            Ok(Some(mut access)) => {
                if access.unset.is_empty() {
                    access.token = access.token.or_else(around);
                }
                Ok(access)
            }
            Ok(None) => Err(Problem::NoLogin),
            Err(e) => Err(Problem::Other(e)),
        }
    }
}

// ---- what GitHub says ----

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub owner: String,
    pub number: u32,
    pub title: String,
    pub cards: u64,
}

/// The projects a login can see.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub login: String,
    pub projects: Vec<Listed>,
    /// Something was left out (an organisation that wants single sign-on).
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    pub name: String,
    /// A list to choose from (or the iterations), with its colours.
    pub options: Option<Vec<(String, u32)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Issue,
    Pull,
    Draft,
    /// In a repository this login can't see.
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    /// A pull request that isn't ready for review.
    Draft,
    Closed,
    /// An issue closed without being done.
    NotPlanned,
    Merged,
}

impl State {
    pub fn is_open(self) -> bool {
        matches!(self, State::Open | State::Draft)
    }

    pub fn label(self) -> &'static str {
        match self {
            State::Open => "Open",
            State::Draft => "Draft",
            State::Closed => "Closed",
            State::NotPlanned => "Not planned",
            State::Merged => "Merged",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub name: String,
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// The card's own id in the project.
    pub id: String,
    /// The issue's or pull request's (empty for a draft).
    pub content: String,
    pub kind: Kind,
    pub state: State,
    pub number: Option<u64>,
    pub title: String,
    pub body: String,
    pub url: Option<String>,
    /// "owner/name".
    pub repo: String,
    pub author: String,
    pub created: String,
    pub updated: String,
    pub labels: Vec<Label>,
    pub people: Vec<String>,
    pub milestone: Option<String>,
    pub comments: u64,
    /// The project's own fields, by name.
    pub values: Vec<(String, String)>,
    /// All that a search looks in, in lower case.
    pub(crate) hay: String,
}

impl Card {
    pub fn value(&self, field: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, value)| value.as_str())
    }

    /// "P1" from a label called that, for projects that mark priority so.
    fn priority_label(&self) -> Option<&str> {
        self.labels
            .iter()
            .map(|l| l.name.as_str())
            .find(|name| is_priority(name))
    }

    /// Every word is found in it ("#12" finds its number).
    pub fn matches(&self, words: &str) -> bool {
        words.split_whitespace().all(|word| self.hay.contains(word))
    }
}

fn is_priority(label: &str) -> bool {
    let mut chars = label.chars();
    matches!(chars.next(), Some('P' | 'p'))
        && chars.next().is_some_and(|c| c.is_ascii_digit())
        && chars.next().is_none()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    /// Who is signed in.
    pub login: String,
    pub owner: String,
    pub number: u32,
    pub title: String,
    pub url: Option<String>,
    pub fields: Vec<Field>,
    pub cards: Vec<Card>,
    /// How many cards GitHub has, when not all were read.
    pub more: Option<u64>,
}

impl Project {
    /// The field its columns come from: Status, or the first list.
    pub fn status(&self) -> Option<&Field> {
        self.fields
            .iter()
            .find(|f| f.name == "Status" && f.options.is_some())
            .or_else(|| self.fields.iter().find(|f| f.options.is_some()))
    }

    /// A card's priority: the project's field of that name, else a label.
    pub fn priority<'a>(&self, card: &'a Card) -> Option<&'a str> {
        match self
            .fields
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case("priority"))
        {
            Some(field) => card.value(&field.name),
            None => card.priority_label(),
        }
    }

    /// Everything its cards can be put in columns by.
    pub fn choices(&self) -> Vec<By> {
        let mut out: Vec<By> = Vec::new();
        if let Some(status) = self.status() {
            out.push(By::Field(status.name.clone()));
        }
        for field in self.fields.iter().filter(|f| f.options.is_some()) {
            let by = By::Field(field.name.clone());
            if !out.contains(&by) {
                out.push(by);
            }
        }
        if self.cards.iter().any(|c| c.priority_label().is_some()) {
            out.push(By::PriorityLabel);
        }
        out.extend([By::Assignee, By::Milestone, By::Repository]);
        out
    }

    /// The choice kept as `key`, or the status when there is none (or it
    /// is of a field the project no longer has).
    pub fn by(&self, key: &str) -> By {
        if key == By::Nothing.key() {
            return By::Nothing;
        }
        let choices = self.choices();
        choices
            .iter()
            .find(|by| by.key() == key)
            .or(choices.first())
            .cloned()
            .unwrap_or(By::Nothing)
    }

    /// `cards` (indexes) put into groups. A card with two people is in
    /// both their groups; one with nothing to go by is in the last.
    pub fn groups(&self, by: &By, cards: &[usize], empty: bool) -> Vec<Group> {
        let mut out: Vec<Group> = Vec::new();
        // A list's own choices come in the project's order, with none in
        // them too: an empty column says something.
        if let By::Field(name) = by {
            let options = self.fields.iter().find(|f| f.name == *name);
            for (option, color) in options.iter().flat_map(|f| f.options.iter().flatten()) {
                out.push(Group {
                    name: option.clone(),
                    color: Some(*color),
                    cards: Vec::new(),
                });
            }
        }
        let fixed = out.len();
        let mut rest = Group::default();
        for &ix in cards {
            let names = by.names(&self.cards[ix]);
            if names.is_empty() {
                rest.cards.push(ix);
            }
            for name in names {
                match out.iter_mut().find(|g| g.name == name) {
                    Some(group) => group.cards.push(ix),
                    None => out.push(Group {
                        name,
                        color: None,
                        cards: vec![ix],
                    }),
                }
            }
        }
        out[fixed..].sort_by_key(|g| g.name.to_lowercase());
        if !empty {
            out.retain(|g| !g.cards.is_empty());
        }
        if !rest.cards.is_empty() {
            out.push(rest);
        }
        out
    }
}

/// What cards are put together by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum By {
    /// One of the project's lists.
    Field(String),
    /// A P0, P1, P2… label.
    PriorityLabel,
    Assignee,
    Milestone,
    Repository,
    Nothing,
}

impl By {
    pub fn key(&self) -> String {
        match self {
            By::Field(name) => format!("field:{name}"),
            By::PriorityLabel => "priority".into(),
            By::Assignee => "assignee".into(),
            By::Milestone => "milestone".into(),
            By::Repository => "repository".into(),
            By::Nothing => "nothing".into(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            By::Field(name) => name.clone(),
            By::PriorityLabel => "Priority Label".into(),
            By::Assignee => "Assignee".into(),
            By::Milestone => "Milestone".into(),
            By::Repository => "Repository".into(),
            By::Nothing => "Nothing".into(),
        }
    }

    /// The heading of the cards that have none.
    pub fn none(&self) -> String {
        match self {
            By::Field(name) => format!("No {name}"),
            By::PriorityLabel => "No priority".into(),
            By::Assignee => "Nobody assigned".into(),
            By::Milestone => "No milestone".into(),
            By::Repository => "No repository".into(),
            By::Nothing => "All cards".into(),
        }
    }

    fn names(&self, card: &Card) -> Vec<String> {
        match self {
            By::Field(name) => card.value(name).map(String::from).into_iter().collect(),
            By::PriorityLabel => card
                .priority_label()
                .map(str::to_uppercase)
                .into_iter()
                .collect(),
            By::Assignee => card.people.clone(),
            By::Milestone => card.milestone.clone().into_iter().collect(),
            By::Repository => Some(card.repo.clone())
                .filter(|r| !r.is_empty())
                .into_iter()
                .collect(),
            By::Nothing => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// Empty for the cards that have none.
    pub name: String,
    pub color: Option<u32>,
    pub cards: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    pub number: u64,
    pub title: String,
    pub url: Option<String>,
    pub state: State,
}

/// What a card's details show beyond the card itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub comments: Vec<Comment>,
    /// How many there are, the ones not read too.
    pub total: u64,
    /// An issue's pull requests, or a pull request's issues.
    pub linked: Vec<Linked>,
    /// A pull request's facts ("Branch", "main ← fix").
    pub facts: Vec<(&'static str, String)>,
    /// Why some of it is missing or old.
    pub note: Option<String>,
}

// ---- the questions ----

const PROJECTS: &str = "projectsV2(first:100,query:\"is:open\"){pageInfo{hasNextPage} \
     nodes{number title closed items{totalCount}}}";

const CARDS: &str = "query($owner:String!,$number:Int!,$after:String){
viewer{login}
repositoryOwner(login:$owner){login ... on ProjectV2Owner{projectV2(number:$number){
 title url
 fields(first:50){nodes{__typename ... on ProjectV2FieldCommon{name}
  ... on ProjectV2SingleSelectField{options{name color}}
  ... on ProjectV2IterationField{configuration{iterations{title startDate} completedIterations{title startDate}}}}}
 items(first:100,after:$after){totalCount pageInfo{hasNextPage endCursor} nodes{id isArchived
  fieldValues(first:50){nodes{__typename
   ... on ProjectV2ItemFieldSingleSelectValue{value:name field{... on ProjectV2FieldCommon{name}}}
   ... on ProjectV2ItemFieldTextValue{value:text field{... on ProjectV2FieldCommon{name}}}
   ... on ProjectV2ItemFieldNumberValue{number field{... on ProjectV2FieldCommon{name}}}
   ... on ProjectV2ItemFieldDateValue{date field{... on ProjectV2FieldCommon{name}}}
   ... on ProjectV2ItemFieldIterationValue{iteration:title field{... on ProjectV2FieldCommon{name}}}}}
  content{__typename
   ... on DraftIssue{title body createdAt updatedAt creator{login} assignees(first:10){nodes{login}}}
   ... on Issue{id number title url state stateReason body createdAt updatedAt author{login}
    repository{nameWithOwner} milestone{title} labels(first:20){nodes{name color}}
    assignees(first:10){nodes{login}} comments{totalCount}}
   ... on PullRequest{id number title url state isDraft body createdAt updatedAt author{login}
    repository{nameWithOwner} milestone{title} labels(first:20){nodes{name color}}
    assignees(first:10){nodes{login}} comments{totalCount}}}}}}}}}";

const DETAILS: &str = "query($id:ID!){node(id:$id){__typename
 ... on Issue{comments(last:50){totalCount nodes{author{login} body createdAt}}
  closedByPullRequestsReferences(first:10,includeClosedPrs:true){nodes{number title url state isDraft}}}
 ... on PullRequest{comments(last:50){totalCount nodes{author{login} body createdAt}}
  baseRefName headRefName additions deletions changedFiles reviewDecision
  commits(last:1){nodes{commit{statusCheckRollup{state}}}}
  closingIssuesReferences(first:10){nodes{number title url state stateReason}}}}}";

/// What the user typed to find a project: its link, or whose it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Owner(String),
    Project(String, u32),
}

/// `flyweightsoft`, `@me-myself`, or a project's address in the browser.
pub fn place(text: &str) -> Option<Place> {
    // (GitHub's own links carry a search: "…/projects?query=is%3Aopen".)
    let text = text.trim().split(['?', '#']).next()?;
    let name = |s: &str| {
        (!s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .then(|| s.to_string())
    };
    let Some((_, path)) = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .unwrap_or(text)
        .split_once('/')
    else {
        return name(text.trim_start_matches('@')).map(Place::Owner);
    };
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    if !matches!(parts.next(), Some("orgs" | "users")) {
        return None;
    }
    let owner = name(parts.next()?)?;
    match (parts.next(), parts.next()) {
        (Some("projects"), Some(number)) => Some(Place::Project(owner, number.parse().ok()?)),
        (None | Some("projects"), None) => Some(Place::Owner(owner)),
        _ => None,
    }
}

/// The projects this login has and the ones of its organisations, or with
/// `owner` that one's.
pub fn projects(source: &Source, owner: Option<&str>) -> Result<Listing, Problem> {
    let gh = Gh::new(source)?;
    if let Some(owner) = owner {
        let query = format!(
            "query($owner:String!){{viewer{{login}} repositoryOwner(login:$owner){{login \
             ... on ProjectV2Owner{{{PROJECTS}}}}}}}"
        );
        let (data, refused) = gh.ask(&query, &[("owner", owner)], &[])?;
        let found = &data["repositoryOwner"];
        if found.is_null() {
            return Err(missing(
                refused,
                format!("There is no “{owner}” on GitHub that this login can see."),
            ));
        }
        return Ok(Listing {
            login: text(&data["viewer"]["login"]),
            projects: listed(found),
            note: refused
                .map(|e| format!("GitHub says: {e}"))
                .or_else(|| cut_short(&[found])),
        });
    }
    let query = format!(
        "query{{viewer{{login {PROJECTS} organizations(first:50){{nodes{{login {PROJECTS}}}}}}}}}"
    );
    let (data, said) = match gh.ask(&query, &[], &[]) {
        // A token that can't list organisations can still list its own.
        Err(Problem::Other(e)) if lacks(&e, "read:org") => {
            let query = format!("query{{viewer{{login {PROJECTS}}}}}");
            (gh.ask(&query, &[], &[])?.0, Some(e))
        }
        other => other?,
    };
    let viewer = &data["viewer"];
    let mut owners = vec![viewer];
    owners.extend(nodes(&viewer["organizations"]));
    let projects = owners.iter().flat_map(|o| listed(o)).collect();
    Ok(Listing {
        login: text(&viewer["login"]),
        projects,
        note: said
            .map(|e| {
                format!("Some organisations aren't listed; type one's name to look there. ({e})")
            })
            .or_else(|| cut_short(&owners)),
    })
}

/// Why something isn't there: GitHub refused to show it, or it's just not.
fn missing(refused: Option<String>, otherwise: String) -> Problem {
    Problem::Other(match refused {
        Some(e) => format!("GitHub says: {e}"),
        None => otherwise,
    })
}

/// Whose list of projects has more than were read.
fn cut_short(owners: &[&Value]) -> Option<String> {
    let more: Vec<String> = owners
        .iter()
        .filter(|o| o["projectsV2"]["pageInfo"]["hasNextPage"] == true)
        .map(|o| text(&o["login"]))
        .collect();
    (!more.is_empty()).then(|| {
        format!(
            "Only 100 projects of {} are listed; paste another one's link to open it.",
            more.join(", ")
        )
    })
}

/// A project with its cards.
pub fn project(source: &Source, owner: &str, number: u32) -> Result<Project, Problem> {
    let gh = Gh::new(source)?;
    let mut out = Project::default();
    let mut after: Option<String> = None;
    let mut seen: HashSet<String> = HashSet::new();
    for page in 0..PAGES {
        let mut given = vec![("owner", owner)];
        if let Some(after) = &after {
            given.push(("after", after));
        }
        let (data, refused) = gh.ask(CARDS, &given, &[("number", number)])?;
        let found = &data["repositoryOwner"]["projectV2"];
        if found.is_null() {
            return Err(missing(
                refused,
                format!("There is no project #{number} of “{owner}” that this login can see."),
            ));
        }
        if page == 0 {
            out = Project {
                login: text(&data["viewer"]["login"]),
                owner: text(&data["repositoryOwner"]["login"]),
                number,
                title: text(&found["title"]),
                url: web(&found["url"]),
                fields: nodes(&found["fields"]).filter_map(field).collect(),
                ..Default::default()
            };
        }
        let items = &found["items"];
        // (Cards moved between two pages could come twice.)
        out.cards.extend(
            nodes(items)
                .filter_map(card)
                .filter(|c| seen.insert(c.id.clone())),
        );
        after = items["pageInfo"]["endCursor"].as_str().map(String::from);
        if items["pageInfo"]["hasNextPage"] != true || after.is_none() {
            return Ok(out);
        }
        if page + 1 == PAGES {
            out.more = items["totalCount"].as_u64();
        }
    }
    Ok(out)
}

/// A card's comments and links, by its content's id.
pub fn details(source: &Source, content: &str) -> Result<Details, Problem> {
    let (data, refused) = Gh::new(source)?.ask(DETAILS, &[("id", content)], &[])?;
    if data["node"].is_null() {
        return Err(missing(refused, "It is no longer on GitHub.".into()));
    }
    Ok(read_details(&data["node"], refused))
}

// ---- reading the answers ----

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// An address to open: only ever a web one.
fn web(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|u| u.starts_with("https://"))
        .map(String::from)
}

fn nodes(v: &Value) -> impl Iterator<Item = &Value> {
    v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| !n.is_null())
}

fn listed(owner: &Value) -> Vec<Listed> {
    nodes(&owner["projectsV2"])
        .filter(|p| p["closed"] != true)
        .filter_map(|p| {
            Some(Listed {
                owner: text(&owner["login"]),
                number: p["number"].as_u64()?.try_into().ok()?,
                title: text(&p["title"]),
                cards: p["items"]["totalCount"].as_u64().unwrap_or(0),
            })
        })
        .collect()
}

/// GitHub's names for a list's colours.
fn named_color(name: &str) -> u32 {
    match name {
        "BLUE" => 0x3b82f6,
        "GREEN" => 0x22a35a,
        "YELLOW" => 0xd4a017,
        "ORANGE" => 0xf08030,
        "RED" => 0xe5484d,
        "PINK" => 0xe0559a,
        "PURPLE" => 0x9b5de5,
        _ => 0x8e8e93,
    }
}

fn field(v: &Value) -> Option<Field> {
    let name = v["name"].as_str()?.to_string();
    let options = match v["__typename"].as_str()? {
        "ProjectV2SingleSelectField" => Some(
            v["options"]
                .as_array()?
                .iter()
                .map(|o| {
                    (
                        text(&o["name"]),
                        named_color(o["color"].as_str().unwrap_or_default()),
                    )
                })
                .collect(),
        ),
        "ProjectV2IterationField" => {
            let mut all: Vec<(String, String)> = ["completedIterations", "iterations"]
                .iter()
                .flat_map(|k| v["configuration"][*k].as_array().into_iter().flatten())
                .map(|i| (text(&i["startDate"]), text(&i["title"])))
                .collect();
            all.sort();
            // Cards only say the title: of two called the same, the later
            // one has the column.
            let mut titles: Vec<(String, u32)> = Vec::new();
            for (_, title) in all {
                titles.retain(|(t, _)| *t != title);
                titles.push((title, named_color("BLUE")));
            }
            Some(titles)
        }
        _ => None,
    };
    Some(Field { name, options })
}

/// 3.0 as "3", 2.5 as "2.5".
fn number(v: &Value) -> Option<String> {
    v.as_f64().map(|n| n.to_string())
}

fn card(v: &Value) -> Option<Card> {
    if v["isArchived"] == true {
        return None;
    }
    let c = &v["content"];
    let (kind, state) = match c["__typename"].as_str() {
        Some("Issue") => (Kind::Issue, issue_state(c)),
        Some("PullRequest") => (Kind::Pull, pull_state(c)),
        Some("DraftIssue") => (Kind::Draft, State::Open),
        _ => (Kind::Hidden, State::Open),
    };
    let values = nodes(&v["fieldValues"])
        .filter_map(|f| {
            let name = f["field"]["name"].as_str()?;
            let value = [&f["value"], &f["iteration"], &f["date"]]
                .into_iter()
                .find_map(|v| v.as_str().map(String::from))
                .or_else(|| number(&f["number"]))?;
            // (The title is the card's own.)
            (name != "Title" && !value.is_empty()).then(|| (name.to_string(), value))
        })
        .collect();
    let mut out = Card {
        id: v["id"].as_str()?.to_string(),
        content: text(&c["id"]),
        kind,
        state,
        number: c["number"].as_u64(),
        title: match kind {
            Kind::Hidden => "A card this login can't see".to_string(),
            _ => text(&c["title"]),
        },
        body: without_comments(c["body"].as_str().unwrap_or_default()),
        url: web(&c["url"]),
        repo: text(&c["repository"]["nameWithOwner"]),
        author: match c["author"]["login"].as_str() {
            Some(login) => login.to_string(),
            None => text(&c["creator"]["login"]),
        },
        created: text(&c["createdAt"]),
        updated: text(&c["updatedAt"]),
        labels: nodes(&c["labels"])
            .map(|l| Label {
                name: text(&l["name"]),
                color: l["color"]
                    .as_str()
                    .and_then(|c| u32::from_str_radix(c, 16).ok())
                    .unwrap_or(0x8e8e93),
            })
            .collect(),
        people: nodes(&c["assignees"]).map(|p| text(&p["login"])).collect(),
        milestone: c["milestone"]["title"].as_str().map(String::from),
        comments: c["comments"]["totalCount"].as_u64().unwrap_or(0),
        values,
        hay: String::new(),
    };
    let mut hay = vec![out.title.clone(), out.body.clone(), out.repo.clone()];
    hay.extend(out.number.map(|n| format!("#{n}")));
    hay.extend(out.labels.iter().map(|l| l.name.clone()));
    hay.extend(out.people.iter().map(|p| format!("@{p}")));
    hay.extend(out.milestone.clone());
    hay.extend(out.values.iter().map(|(_, value)| value.clone()));
    out.hay = hay.join("\n").to_lowercase();
    Some(out)
}

fn issue_state(v: &Value) -> State {
    match (v["state"].as_str(), v["stateReason"].as_str()) {
        (Some("CLOSED"), Some("NOT_PLANNED" | "DUPLICATE")) => State::NotPlanned,
        (Some("CLOSED"), _) => State::Closed,
        _ => State::Open,
    }
}

fn pull_state(v: &Value) -> State {
    match v["state"].as_str() {
        Some("MERGED") => State::Merged,
        Some("CLOSED") => State::Closed,
        _ if v["isDraft"] == true => State::Draft,
        _ => State::Open,
    }
}

/// Markdown without its `<!-- … -->`: templates are full of notes to
/// whoever fills them in.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("<!--") {
        let Some((_, after)) = after.split_once("-->") else {
            break;
        };
        out.push_str(before);
        rest = after;
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// `refused` is why GitHub kept a part of it back, when it did.
fn read_details(v: &Value, refused: Option<String>) -> Details {
    let pull = v["__typename"] == "PullRequest";
    let linked = if pull {
        &v["closingIssuesReferences"]
    } else {
        &v["closedByPullRequestsReferences"]
    };
    let mut facts = Vec::new();
    if pull {
        facts.push((
            "Branch",
            format!("{} ← {}", text(&v["baseRefName"]), text(&v["headRefName"])),
        ));
        let files = v["changedFiles"].as_u64().unwrap_or(0);
        facts.push((
            "Changes",
            format!(
                "+{} −{} in {files} file{}",
                v["additions"].as_u64().unwrap_or(0),
                v["deletions"].as_u64().unwrap_or(0),
                if files == 1 { "" } else { "s" }
            ),
        ));
        let checks = nodes(&v["commits"])
            .next()
            .and_then(|c| c["commit"]["statusCheckRollup"]["state"].as_str());
        facts.push((
            "Checks",
            match checks {
                Some("SUCCESS") => "Passed",
                Some("FAILURE" | "ERROR") => "Failed",
                Some(_) => "Running",
                // (Not there, and not allowed to know, look the same.)
                None if refused.is_some() => "Unknown",
                None => "None",
            }
            .to_string(),
        ));
        let review = match v["reviewDecision"].as_str() {
            Some("APPROVED") => Some("Approved"),
            Some("CHANGES_REQUESTED") => Some("Changes requested"),
            Some("REVIEW_REQUIRED") => Some("Review required"),
            _ => None,
        };
        facts.extend(review.map(|r| ("Review", r.to_string())));
    }
    Details {
        comments: nodes(&v["comments"])
            .map(|c| Comment {
                // (A deleted account's comments have no author.)
                author: c["author"]["login"].as_str().unwrap_or("ghost").to_string(),
                body: without_comments(c["body"].as_str().unwrap_or_default()),
                created: text(&c["createdAt"]),
            })
            .collect(),
        total: v["comments"]["totalCount"].as_u64().unwrap_or(0),
        linked: nodes(linked)
            .filter_map(|l| {
                Some(Linked {
                    number: l["number"].as_u64()?,
                    title: text(&l["title"]),
                    url: web(&l["url"]),
                    state: if pull { issue_state(l) } else { pull_state(l) },
                })
            })
            .collect(),
        facts,
        note: refused.map(|e| format!("GitHub kept a part of this back: {e}")),
    }
}

/// "just now", "5 min ago", "3 h ago", "12 days ago", then the date.
pub fn ago(when: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(when) else {
        return String::new();
    };
    let minutes = (now - at.with_timezone(&chrono::Utc)).num_minutes();
    match minutes {
        ..1 => "just now".to_string(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        1440..2880 => "yesterday".to_string(),
        2880..43200 => format!("{} days ago", minutes / 1440),
        _ => at
            .with_timezone(&chrono::Local)
            .format("%-d %b %Y")
            .to_string(),
    }
}

// ---- gh itself ----

struct Gh {
    program: PathBuf,
    access: Access,
}

impl Gh {
    fn new(source: &Source) -> Result<Gh, Problem> {
        let program = crate::acp_registry::which("gh").ok_or(Problem::NoGh)?;
        Ok(Gh {
            program,
            access: source.access()?,
        })
    }

    /// Ask GitHub one question. The answer, and what it said it left out.
    fn ask(
        &self,
        query: &str,
        texts: &[(&str, &str)],
        numbers: &[(&str, u32)],
    ) -> Result<(Value, Option<String>), Problem> {
        let variables: serde_json::Map<String, Value> = texts
            .iter()
            .map(|(name, value)| (name.to_string(), Value::from(*value)))
            .chain(
                numbers
                    .iter()
                    .map(|(name, value)| (name.to_string(), Value::from(*value))),
            )
            .collect();
        let body = serde_json::json!({ "query": query, "variables": variables }).to_string();
        // (Named, or gh would ask whichever server its settings put first.)
        let (ok, out, err) = self.run(
            &["api", "graphql", "--hostname", HOST, "--input", "-"],
            &body,
        )?;
        read_answer(ok, &out, &err, self.access.token.as_deref())
    }

    fn run(&self, args: &[&str], input: &str) -> Result<(bool, String, String), Problem> {
        let failed = |e: std::io::Error| Problem::Other(format!("gh didn't start: {e}"));
        let mut command = std::process::Command::new(&self.program);
        command
            .args(args)
            .env("PATH", crate::acp_registry::search_path())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        for name in &self.access.unset {
            command.env_remove(name);
        }
        command
            .envs(self.access.set.iter().cloned())
            // (Colours and a debug log would be in the way of the answer.)
            .env_remove("GH_HOST")
            .env_remove("GH_DEBUG")
            .env_remove("DEBUG")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("GH_FORCE_TTY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(failed)?;
        let (input, stdin) = (input.to_string(), child.stdin.take());
        std::thread::spawn(move || {
            // (Dropped here: the end of the question.)
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(input.as_bytes());
            }
        });
        let out = child.stdout.take().map(collect);
        let err = child.stderr.take().map(collect);
        let end = Instant::now() + WAIT;
        let status = loop {
            match child.try_wait().map_err(failed)? {
                Some(status) => break status,
                None if Instant::now() > end => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Problem::Other(
                        "GitHub didn't answer within a minute.".to_string(),
                    ));
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let all = |pipe: Option<std::thread::JoinHandle<String>>| {
            pipe.and_then(|p| p.join().ok()).unwrap_or_default()
        };
        Ok((status.success(), all(out), all(err)))
    }
}

/// Read a pipe to its end on a thread of its own, so `gh` never waits for
/// room in it.
fn collect(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// GitHub refused for want of a permission. (It names the ones the token
/// does have too, after "but".)
fn lacks(message: &str, scope: &str) -> bool {
    message
        .split_once("requires one of the following scopes:")
        .and_then(|(_, rest)| rest.split_once("but your token"))
        .is_some_and(|(wanted, _)| wanted.contains(scope))
}

/// `gh`'s answer: the data, with why GitHub kept a part of it back, or the
/// problem.
fn read_answer(
    ok: bool,
    out: &str,
    err: &str,
    token: Option<&str>,
) -> Result<(Value, Option<String>), Problem> {
    let answer: Value = serde_json::from_str(out).unwrap_or_default();
    let errors: Vec<&Value> = answer["errors"].as_array().into_iter().flatten().collect();
    let message = errors
        .iter()
        .find_map(|e| e["message"].as_str())
        .map(String::from);
    if errors
        .iter()
        .filter_map(|e| e["message"].as_str())
        .any(|m| lacks(m, "read:project"))
    {
        return Err(Problem::NoPermission(token.map(String::from)));
    }
    // Something asked for isn't there (its part of the answer is null), or
    // one organisation keeps its part back: the rest still counts.
    if answer["data"].as_object().is_some_and(|d| !d.is_empty())
        && errors
            .iter()
            .all(|e| e["type"] == "NOT_FOUND" || e["type"] == "FORBIDDEN")
    {
        let refused = errors
            .iter()
            .filter(|e| e["type"] == "FORBIDDEN")
            .find_map(|e| e["message"].as_str());
        return Ok((answer["data"].clone(), refused.map(String::from)));
    }
    let said = err.trim();
    let signed_out = [
        "gh auth login",
        "Bad credentials",
        "HTTP 401",
        "authentication token",
    ];
    if !ok
        && message.is_none()
        && signed_out
            .iter()
            .any(|s| said.contains(s) || out.contains(s))
    {
        return Err(match token {
            Some(name) => Problem::BadToken(name.to_string()),
            None => Problem::SignedOut,
        });
    }
    Err(Problem::Other(match message {
        Some(message) => format!("GitHub says: {message}"),
        None if !said.is_empty() => said.lines().take(3).collect::<Vec<_>>().join(" "),
        None => "GitHub's answer couldn't be read.".to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, content: Value, fields: Value) -> Value {
        json!({"id": id, "isArchived": false, "fieldValues": {"nodes": fields}, "content": content})
    }

    fn status(name: &str) -> Value {
        json!({"__typename": "ProjectV2ItemFieldSingleSelectValue", "value": name,
               "field": {"name": "Status"}})
    }

    fn sample() -> Project {
        let items = [
            item(
                "a",
                json!({"__typename": "Issue", "id": "I_1", "number": 12, "title": "Fix login",
                    "url": "https://github.com/acme/web/issues/12", "state": "OPEN",
                    "body": "<!-- say what is wrong -->\nIt fails.", "author": {"login": "ann"},
                    "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
                    "repository": {"nameWithOwner": "acme/web"}, "milestone": {"title": "v1"},
                    "labels": {"nodes": [{"name": "P1", "color": "ff0000"}, {"name": "bug", "color": "00ff00"}]},
                    "assignees": {"nodes": [{"login": "ann"}, {"login": "bob"}]},
                    "comments": {"totalCount": 3}}),
                json!([status("Doing"), {}, null,
                    {"__typename": "ProjectV2ItemFieldNumberValue", "number": 3.0, "field": {"name": "Points"}},
                    {"__typename": "ProjectV2ItemFieldTextValue", "value": "Fix login", "field": {"name": "Title"}}]),
            ),
            item(
                "b",
                json!({"__typename": "PullRequest", "id": "PR_1", "number": 13, "title": "New page",
                    "url": "javascript:alert(1)", "state": "MERGED", "isDraft": false,
                    "repository": {"nameWithOwner": "acme/web"}}),
                json!([status("Renamed since")]),
            ),
            item(
                "c",
                json!({"__typename": "DraftIssue", "title": "An idea"}),
                json!([]),
            ),
            item("d", Value::Null, json!([status("Todo")])),
        ];
        Project {
            title: "Roadmap".into(),
            fields: [
                json!({"__typename": "ProjectV2Field", "name": "Title"}),
                json!({"__typename": "ProjectV2SingleSelectField", "name": "Size",
                    "options": [{"name": "S", "color": "GRAY"}]}),
                json!({"__typename": "ProjectV2SingleSelectField", "name": "Status",
                    "options": [{"name": "Todo", "color": "GREEN"}, {"name": "Doing", "color": "YELLOW"},
                                {"name": "Done", "color": "PURPLE"}]}),
            ]
            .iter()
            .filter_map(field)
            .collect(),
            cards: items.iter().filter_map(card).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn cards_say_what_github_says() {
        let p = sample();
        let (a, b, c, d) = (&p.cards[0], &p.cards[1], &p.cards[2], &p.cards[3]);
        assert_eq!(
            (a.kind, a.state, a.number),
            (Kind::Issue, State::Open, Some(12))
        );
        assert_eq!(a.body, "It fails.");
        assert_eq!(a.value("Points"), Some("3"));
        assert_eq!(a.value("Title"), None);
        assert_eq!(a.people, ["ann", "bob"]);
        assert_eq!(p.priority(a), Some("P1"));
        assert_eq!((b.kind, b.state), (Kind::Pull, State::Merged));
        // Only a web address is ever opened.
        assert_eq!(b.url, None);
        assert_eq!((c.kind, c.number), (Kind::Draft, None));
        assert_eq!(d.kind, Kind::Hidden);
        let archived = json!({"id": "x", "isArchived": true, "content": {}});
        assert_eq!(card(&archived), None);
    }

    #[test]
    fn a_search_finds_every_word_anywhere() {
        let p = sample();
        let found = |words: &str| p.cards.iter().filter(|c| c.matches(words)).count();
        assert_eq!(found("login bug"), 1);
        assert_eq!(found("#12"), 1);
        assert_eq!(found("@bob fails"), 1);
        assert_eq!(found("acme"), 2);
        assert_eq!(found("login idea"), 0);
        assert_eq!(found(""), 4);
    }

    #[test]
    fn columns_are_the_statuses_in_the_projects_order() {
        let p = sample();
        assert_eq!(p.by(""), By::Field("Status".into()));
        assert_eq!(p.by("field:Gone"), By::Field("Status".into()));
        assert_eq!(p.by("assignee"), By::Assignee);
        let all = [0, 1, 2, 3];
        let names = |groups: &[Group]| -> Vec<(String, usize)> {
            groups
                .iter()
                .map(|g| (g.name.clone(), g.cards.len()))
                .collect()
        };
        let of = |name: &str, n: usize| (name.to_string(), n);
        let groups = p.groups(&p.by(""), &all, true);
        // A status that was renamed or deleted keeps its cards in sight,
        // and so does a card with none.
        assert_eq!(
            names(&groups),
            [
                of("Todo", 1),
                of("Doing", 1),
                of("Done", 0),
                of("Renamed since", 1),
                of("", 1)
            ]
        );
        assert_eq!(
            names(&p.groups(&p.by(""), &all, false)),
            [
                of("Todo", 1),
                of("Doing", 1),
                of("Renamed since", 1),
                of("", 1)
            ]
        );
        // Two people: the card is in both columns.
        assert_eq!(
            names(&p.groups(&By::Assignee, &all, true)),
            [of("ann", 1), of("bob", 1), of("", 3)]
        );
        assert_eq!(names(&p.groups(&By::Nothing, &all, false)), [of("", 4)]);
    }

    #[test]
    fn a_project_is_found_by_its_link_or_its_owner() {
        let project = |o: &str, n| Some(Place::Project(o.into(), n));
        assert_eq!(
            place("https://github.com/orgs/acme/projects/2/views/1"),
            project("acme", 2)
        );
        assert_eq!(
            place("github.com/users/me/projects/7?x=1"),
            project("me", 7)
        );
        assert_eq!(place(" @acme-co "), Some(Place::Owner("acme-co".into())));
        assert_eq!(
            place("https://github.com/orgs/acme"),
            Some(Place::Owner("acme".into()))
        );
        assert_eq!(
            place("https://github.com/orgs/acme/projects?query=is%3Aopen"),
            Some(Place::Owner("acme".into()))
        );
        for wrong in [
            "",
            "a b",
            "https://github.com/acme/web",
            "x/orgs/acme/projects/no",
        ] {
            assert_eq!(place(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn says_what_is_missing() {
        let refused = |wants: &str, has: &str| {
            json!({"errors": [{"type": "INSUFFICIENT_SCOPES", "message": format!(
                "The 'title' field requires one of the following scopes: ['{wants}'], but your \
                 token has only been granted the: ['{has}'] scopes.")}]})
            .to_string()
        };
        let read = |out: &str, err: &str, token| read_answer(false, out, err, token).unwrap_err();
        assert_eq!(
            read(&refused("read:project", "repo"), "", None),
            Problem::NoPermission(None)
        );
        assert_eq!(
            read(&refused("read:project", "repo"), "", Some("GH_TOKEN")),
            Problem::NoPermission(Some("GH_TOKEN".into()))
        );
        // It has read:project; what it wants is something else.
        assert!(matches!(
            read(&refused("read:org", "read:project"), "", None),
            Problem::Other(e) if lacks(&e, "read:org")
        ));
        let signed_out = "To get started with GitHub CLI, please run:  gh auth login";
        assert_eq!(read("", signed_out, None), Problem::SignedOut);
        let bad = r#"{"message":"Bad credentials","status":"401"}"#;
        assert_eq!(
            read(bad, "gh: Bad credentials (HTTP 401)", None),
            Problem::SignedOut
        );
        // Signing in wouldn't help: gh uses the variable's token first.
        assert_eq!(
            read(bad, "gh: Bad credentials (HTTP 401)", Some("GH_TOKEN")),
            Problem::BadToken("GH_TOKEN".into())
        );
        assert_eq!(
            read("", "error connecting to api.github.com", None),
            Problem::Other("error connecting to api.github.com".into())
        );
    }

    #[test]
    fn one_organisation_keeping_out_leaves_the_rest() {
        let out = json!({"data": {"viewer": {"login": "me"}},
            "errors": [{"type": "FORBIDDEN", "message": "SAML"}]});
        let (data, note) = read_answer(false, &out.to_string(), "gh: SAML", None).unwrap();
        assert_eq!(data["viewer"]["login"], "me");
        assert_eq!(note.as_deref(), Some("SAML"));
        assert_eq!(
            missing(note, "Not there.".into()),
            Problem::Other("GitHub says: SAML".into())
        );
        // Not there at all: our own words say it better.
        let out = json!({"data": {"repositoryOwner": null},
            "errors": [{"type": "NOT_FOUND", "message": "Could not resolve"}]});
        let (_, note) = read_answer(false, &out.to_string(), "", None).unwrap();
        assert_eq!(note, None);
    }

    #[test]
    fn says_whose_projects_were_cut_short() {
        let owner = |login: &str, more: bool| json!({"login": login, "projectsV2": {"pageInfo": {"hasNextPage": more}}});
        let (a, b) = (owner("acme", true), owner("me", false));
        assert!(cut_short(&[&a, &b]).unwrap().contains("of acme are"));
        assert_eq!(cut_short(&[&b]), None);
    }

    #[test]
    fn two_iterations_called_the_same_are_one_column() {
        let sprint = |title: &str, start: &str| json!({"title": title, "startDate": start});
        let f = field(&json!({"__typename": "ProjectV2IterationField", "name": "Sprint",
            "configuration": {"completedIterations": [sprint("A", "2026-01-01"), sprint("B", "2026-02-01")],
                "iterations": [sprint("A", "2026-03-01")]}}))
        .unwrap();
        let titles: Vec<String> = f.options.unwrap().into_iter().map(|(t, _)| t).collect();
        assert_eq!(titles, ["B", "A"]);
    }

    #[test]
    fn a_pull_requests_details_say_if_it_can_go_in() {
        let d = read_details(
            &json!({"__typename": "PullRequest",
            "comments": {"totalCount": 60, "nodes": [{"author": null, "body": "Nice",
                "createdAt": "2026-12-01T00:00:00Z"}]},
            "baseRefName": "main", "headRefName": "fix", "additions": 4, "deletions": 1,
            "changedFiles": 1, "reviewDecision": "APPROVED",
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "PENDING"}}}]},
            "closingIssuesReferences": {"nodes": [{"number": 12, "title": "Fix login",
                "url": "https://github.com/acme/web/issues/12", "state": "CLOSED",
                "stateReason": "COMPLETED"}]}}),
            None,
        );
        assert_eq!(d.note, None);
        assert_eq!(d.comments[0].author, "ghost");
        assert_eq!(d.total, 60);
        assert_eq!(d.linked[0].state, State::Closed);
        let facts: Vec<String> = d.facts.iter().map(|(_, v)| v.clone()).collect();
        assert_eq!(
            facts,
            ["main ← fix", "+4 −1 in 1 file", "Running", "Approved"]
        );
        // A login that may not see the checks doesn't say there are none.
        let checks = |refused: Option<&str>| {
            let d = read_details(
                &json!({"__typename": "PullRequest"}),
                refused.map(String::from),
            );
            let (_, checks) = d.facts.into_iter().find(|(n, _)| *n == "Checks").unwrap();
            (checks, d.note.is_some())
        };
        assert_eq!(checks(None), ("None".to_string(), false));
        assert_eq!(checks(Some("no access")), ("Unknown".to_string(), true));
    }

    #[test]
    fn says_how_long_ago() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        for (when, said) in [
            ("2026-12-19T12:00:30Z", "just now"),
            ("2026-12-19T11:55:00Z", "5 min ago"),
            ("2026-12-19T09:00:00Z", "3 h ago"),
            ("2026-12-18T10:00:00Z", "yesterday"),
            ("2026-12-07T12:00:00Z", "12 days ago"),
            ("nonsense", ""),
        ] {
            assert_eq!(ago(when, now), said);
        }
    }
}
