//! GitHub Projects, read through the GitHub CLI (`gh`) with the login of
//! a workspace's profile or of this computer: which projects there are, a
//! project's cards, and what a card's details show. One thing here changes
//! something on GitHub: [`set_status`], which moves a card to another
//! status. Every other call is a GraphQL query, or a GET.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::workspaces::Workspace;

pub mod checkout;
pub mod commit;
pub mod create;
pub mod issue;
pub mod open;
pub mod patch;
pub mod pull;
pub mod review;
pub mod tend;

/// GitHub hands out cards a hundred at a time; a project with more than
/// this many pages is shown in part, and the board says so.
const PAGES: usize = 20;
/// The one GitHub that boards are read from.
pub const HOST: &str = "github.com";
/// The most that is taken of one answer.
const MOST: u64 = 64 * 1024 * 1024;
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
    /// Shown as cards in columns; else (the default) as a table. (A
    /// `table` kept by older versions is let go: every board starts as a
    /// table.)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cards: bool,
    /// What the board's columns stand for ([`By::key`]; empty: the
    /// project's status field).
    pub columns: String,
    /// What the table's rows are grouped by.
    pub groups: String,
}

/// Whose logins a workspace reads pull requests with (kept in
/// `workspaces.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Logins {
    /// The profile (by id; empty: this computer's own login) chosen for
    /// pull requests opened by their link.
    pub profile: Option<String>,
    /// The account that each profile's login was. Another one is never
    /// shown unasked.
    pub accounts: std::collections::BTreeMap<String, String>,
}

impl Logins {
    pub fn is_empty(&self) -> bool {
        *self == Logins::default()
    }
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
    /// The same for a login that may read projects, but not change them.
    ReadOnly(Option<String>),
    Other(String),
}

impl Problem {
    pub fn explain(&self) -> String {
        match self {
            Problem::NoGh => "GitHub is read with the GitHub CLI (gh), which isn't installed.",
            Problem::SignedOut => "The GitHub CLI (gh) isn't signed in here.",
            Problem::NoLogin => {
                "This profile's GitHub CLI (gh) has no login of its own. Sign in, so that \
                 GitHub is never read with another account of this computer."
            }
            Problem::BadToken(name) => {
                return format!(
                    "GitHub no longer accepts the token in {name}. Replace it with a new one \
                     (boards need the read:project scope)."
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
            Problem::ReadOnly(None) => {
                "This GitHub login may read projects, but not change them. Give it the \
                 permission in a terminal here: it opens GitHub in your browser to confirm."
            }
            Problem::ReadOnly(Some(name)) => {
                return format!(
                    "The token in {name} may read projects, but not change them. Give the token \
                     the project scope on GitHub, or replace it with one that has it."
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
                "The profile whose login this used was deleted. Choose another login.".to_string(),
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
    /// GitHub's own name for it.
    pub id: String,
    pub name: String,
    /// A list to choose from (or the iterations), with its colours.
    pub options: Option<Vec<(String, u32)>>,
    /// A list's choices and GitHub's ids of them (none for iterations).
    pub ids: Vec<(String, String)>,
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

    /// Gather what a search looks in.
    fn gather(&mut self) {
        let mut hay = vec![self.title.clone(), self.body.clone(), self.repo.clone()];
        hay.extend(self.number.map(|n| format!("#{n}")));
        hay.extend(self.labels.iter().map(|l| l.name.clone()));
        hay.extend(self.people.iter().map(|p| format!("@{p}")));
        hay.extend(self.milestone.clone());
        hay.extend(self.values.iter().map(|(_, value)| value.clone()));
        self.hay = hay.join("\n").to_lowercase();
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
    /// GitHub's own name for it.
    pub id: String,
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

    /// The status field, when a card's can be changed here: a list, and
    /// not iterations.
    pub fn changeable(&self) -> Option<&Field> {
        self.status().filter(|f| !f.ids.is_empty())
    }

    /// What to ask GitHub to give this card that status (None: no status).
    /// Nothing when it can't be, or has it already.
    pub fn change(&self, card: &str, to: Option<&str>) -> Option<Change> {
        let field = self.changeable()?;
        let card = self
            .cards
            .iter()
            .find(|c| c.id == card && c.kind != Kind::Hidden)?;
        if card.value(&field.name) == to {
            return None;
        }
        let option = match to {
            Some(to) => Some(field.ids.iter().find(|(name, _)| name == to)?.1.clone()),
            None => None,
        };
        Some(Change {
            project: self.id.clone(),
            card: card.id.clone(),
            field: field.id.clone(),
            option,
        })
    }

    /// Show a card with that status. The one it had, to put it back.
    pub fn put(&mut self, card: &str, to: Option<String>) -> Option<String> {
        let field = self.status()?.name.clone();
        let card = self.cards.iter_mut().find(|c| c.id == card)?;
        let at = card.values.iter().position(|(name, _)| *name == field);
        let had = at.map(|at| card.values[at].1.clone());
        match (at, to) {
            (Some(at), Some(to)) => card.values[at].1 = to,
            (Some(at), None) => {
                card.values.remove(at);
            }
            (None, Some(to)) => card.values.push((field, to)),
            (None, None) => {}
        }
        card.gather();
        had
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
        out.extend([By::Next, By::Assignee, By::Milestone, By::Repository]);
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

/// A card's new status, in GitHub's ids.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    project: String,
    card: String,
    field: String,
    /// None: the card is left without one.
    option: Option<String>,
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
    /// What happens next with it, from its pull requests: the cards place
    /// themselves. (Those aren't the project's, so the board makes these
    /// groups.)
    Next,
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
            By::Next => "next".into(),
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
            By::Next => "What's Next".into(),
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
            By::Next => "Everything else".into(),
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
            By::Next | By::Nothing => Vec::new(),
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
 id title url
 fields(first:50){nodes{__typename ... on ProjectV2FieldCommon{id name}
  ... on ProjectV2SingleSelectField{options{id name color}}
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

const SET: &str = "mutation($project:ID!,$card:ID!,$field:ID!,$option:String!){
changed:updateProjectV2ItemFieldValue(input:{projectId:$project,itemId:$card,fieldId:$field,
 value:{singleSelectOptionId:$option}}){projectV2Item{id}}}";

const CLEAR: &str = "mutation($project:ID!,$card:ID!,$field:ID!){
changed:clearProjectV2ItemFieldValue(input:{projectId:$project,itemId:$card,fieldId:$field}){
 projectV2Item{id}}}";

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
                id: text(&found["id"]),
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

/// Give a card another status, on GitHub.
pub fn set_status(source: &Source, change: &Change) -> Result<(), Problem> {
    let mut given = vec![
        ("project", change.project.as_str()),
        ("card", &change.card),
        ("field", &change.field),
    ];
    let query = match &change.option {
        Some(option) => {
            given.push(("option", option));
            SET
        }
        None => CLEAR,
    };
    let (data, refused) = Gh::new(source)?.ask(query, &given, &[])?;
    changed(&data, refused)
}

/// GitHub made the change, or said why not. (A refusal can come as an
/// answer with nothing in it.)
fn changed(data: &Value, refused: Option<String>) -> Result<(), Problem> {
    match data["changed"]["projectV2Item"]["id"].is_string() {
        true => Ok(()),
        false => Err(missing(
            refused,
            "The card, or that status, is no longer in the project.".into(),
        )),
    }
}

// ---- reading the answers ----

fn text(v: &Value) -> String {
    printable(v.as_str().unwrap_or_default())
}

/// Without control characters.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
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
    let mut ids = Vec::new();
    let options = match v["__typename"].as_str()? {
        "ProjectV2SingleSelectField" => Some(
            v["options"]
                .as_array()?
                .iter()
                .map(|o| {
                    if let Some(id) = o["id"].as_str() {
                        ids.push((text(&o["name"]), id.to_string()));
                    }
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
    Some(Field {
        id: text(&v["id"]),
        name,
        options,
        ids,
    })
}

/// 3.0 as "3", 2.5 as "2.5".
/// A label as GitHub gives it (`name color`).
fn label(l: &Value) -> Label {
    Label {
        name: text(&l["name"]),
        color: l["color"]
            .as_str()
            .and_then(|c| u32::from_str_radix(c, 16).ok())
            .unwrap_or(0x8e8e93),
    }
}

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
        labels: nodes(&c["labels"]).map(label).collect(),
        people: nodes(&c["assignees"]).map(|p| text(&p["login"])).collect(),
        milestone: c["milestone"]["title"].as_str().map(String::from),
        comments: c["comments"]["totalCount"].as_u64().unwrap_or(0),
        values,
        hay: String::new(),
    };
    out.gather();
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

/// A text as it is shown: without its HTML comments, and with its
/// pictures as links, since nothing is fetched from where a stranger's
/// text says. Code keeps all it has.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['`', '~', '<', '!']) {
        let starts_line = {
            let before = rest[..at].trim_end_matches(' ');
            match before.is_empty() {
                true => {
                    out.trim_end_matches(' ').is_empty()
                        || out.trim_end_matches(' ').ends_with('\n')
                }
                false => before.ends_with('\n'),
            }
        };
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let taken = match rest.as_bytes()[0] {
            // (One with a backslash before it is only a mark.)
            b'`' if out.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1 => {
                out.push('`');
                1
            }
            b'`' | b'~' => {
                let n = code_end(rest, starts_line);
                out.push_str(&rest[..n]);
                n
            }
            b'!' => match rest.strip_prefix("![") {
                // "![words](address)" is a link but for the mark.
                Some(words) if is_picture(words) => {
                    out.push_str(match words.starts_with(']') {
                        true => "[Image: open in the browser",
                        false => "[Image: ",
                    });
                    2
                }
                // "vec![]": so that it reads as that, and never as a picture.
                Some(_) => {
                    out.push_str("!\\[");
                    2
                }
                // (Before a link that is made here it would make a picture.)
                None => {
                    let next = rest.trim_start_matches('!');
                    out.push_str(match next.starts_with(['[', '<']) {
                        true => "&#33;",
                        false => "!",
                    });
                    1
                }
            },
            _ => match (rest.strip_prefix("<!--"), rest.get(..4)) {
                (Some(comment), _) if comment.contains("-->") => {
                    4 + comment.find("-->").unwrap_or(0) + 3
                }
                (None, Some(tag)) if tag.eq_ignore_ascii_case("<img") && rest.contains('>') => {
                    let end = rest.find('>').unwrap_or(0);
                    let address = ["src=\"", "src='"].iter().find_map(|mark| {
                        let from = rest[..end].to_ascii_lowercase().find(mark)? + mark.len();
                        rest[from..end].split(['"', '\'']).next()
                    });
                    out.push_str(&match address.filter(|a| a.starts_with("http")) {
                        Some(address) => {
                            format!("[Image: open in the browser]({})", encoded(address))
                        }
                        None => "Image".to_string(),
                    });
                    end + 1
                }
                _ => {
                    out.push('<');
                    1
                }
            },
        };
        rest = &rest[taken..];
    }
    out.push_str(rest);
    printable(out.trim())
}

/// An address that can't end the link it is put in.
fn encoded(address: &str) -> String {
    let mut out = String::with_capacity(address.len());
    for c in address.chars() {
        match c {
            '(' | ')' | '<' | '>' | '[' | ']' | '!' | '\\' | '\0'..=' ' => {
                out.push_str(&format!("%{:02X}", c as u32))
            }
            _ => out.push(c),
        }
    }
    out
}

/// After "![": its words end, and an address or a name of one follows.
fn is_picture(words: &str) -> bool {
    let mut depth = 1;
    // (Nobody's words for a picture are longer.)
    for (at, c) in words.char_indices().take(1000) {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return words[at + 1..].starts_with(['(', '[']);
        }
    }
    false
}

/// How far the code goes that starts here: a block between fences, or
/// words between backticks. Only the marks, when nothing ends it.
fn code_end(text: &str, starts_line: bool) -> usize {
    let mark = text.as_bytes()[0];
    let run = |s: &str| s.bytes().take_while(|b| *b == mark).count();
    let n = run(text);
    let first = text.lines().next().unwrap_or_default();
    if n >= 3 && starts_line && !(mark == b'`' && first[n..].contains('`')) {
        let mut at = 0;
        for (ix, line) in text.split_inclusive('\n').enumerate() {
            at += line.len();
            let line = line.trim();
            if ix > 0 && run(line) >= n && run(line) == line.len() {
                break;
            }
        }
        return at;
    }
    if mark == b'~' {
        return n;
    }
    let mut at = n;
    while let Some(next) = text[at..].find('`') {
        // (An empty line ends the paragraph, and what was open in it.)
        let between = text[at..at + next].split_once('\n');
        let mut lines = between.map_or("", |(_, rest)| rest).split_inclusive('\n');
        if lines.any(|l| l.ends_with('\n') && l.trim().is_empty()) {
            return n;
        }
        at += next;
        let found = run(&text[at..]);
        at += found;
        if found == n {
            return at;
        }
    }
    n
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
        self.ask_raw(query, Value::Object(variables))
    }

    /// The same, with the variables as they are sent.
    fn ask_raw(&self, query: &str, variables: Value) -> Result<(Value, Option<String>), Problem> {
        let body = serde_json::json!({ "query": query, "variables": variables }).to_string();
        // (Named, or gh would ask whichever server its settings put first.)
        let (ok, out, err) = self.run(
            &["api", "graphql", "--hostname", HOST, "--input", "-"],
            &body,
        )?;
        read_answer(ok, &out, &err, self.access.token.as_deref())
    }

    /// Read one of GitHub's addresses (`repos/…`).
    fn get(&self, path: &str) -> Result<Value, Problem> {
        let (ok, out, err) = self.run(&["api", "--method", "GET", "--hostname", HOST, path], "")?;
        read_page(ok, &out, &err, self.access.token.as_deref())
    }

    /// Read one of GitHub's addresses that answers with text, not JSON
    /// (a job's log).
    fn get_text(&self, path: &str) -> Result<String, Problem> {
        let (ok, out, err) = self.run(&["api", "--method", "GET", "--hostname", HOST, path], "")?;
        match ok {
            true => Ok(out),
            false => Err(read_page(ok, &out, &err, self.access.token.as_deref())
                .err()
                .unwrap_or_else(|| failure(ok, &out, &err, None))),
        }
    }

    /// Change something at one of GitHub's addresses (`POST`, `DELETE`),
    /// with these fields (`name[]` for each of a list).
    fn send(&self, method: &str, path: &str, fields: &[(&str, &str)]) -> Result<Value, Problem> {
        let mut args = vec!["api", "--method", method, "--hostname", HOST, path];
        let fields: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
        for field in &fields {
            args.extend(["-f", field.as_str()]);
        }
        let (ok, out, err) = self.run(&args, "")?;
        // (Some answer with nothing at all.)
        if ok && out.trim().is_empty() {
            return Ok(Value::Null);
        }
        read_page(ok, &out, &err, self.access.token.as_deref())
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
        let out = all(out);
        if out.len() as u64 >= MOST {
            return Err(Problem::Other(
                "It is too much to show here. Open it on GitHub instead.".to_string(),
            ));
        }
        Ok((status.success(), out, all(err)))
    }
}

/// Read a pipe to its end on a thread of its own, so `gh` never waits for
/// room in it.
fn collect(pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::io::Read::read_to_end(&mut pipe.take(MOST), &mut bytes);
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
    // First, as a refused change can want both, and this one has the other
    // in it. (With its quotes: "read:project" ends the same.)
    if errors
        .iter()
        .filter_map(|e| e["message"].as_str())
        .any(|m| lacks(m, "'project'"))
    {
        return Err(Problem::ReadOnly(token.map(String::from)));
    }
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
    Err(match message {
        Some(message) => Problem::Other(format!("GitHub says: {message}")),
        None => failure(ok, out, err, token),
    })
}

/// The same for an address that was read: what is there, or the problem.
fn read_page(ok: bool, out: &str, err: &str, token: Option<&str>) -> Result<Value, Problem> {
    match serde_json::from_str::<Value>(out) {
        Ok(page) if ok => Ok(page),
        Ok(page) if page["status"] != "401" && page["message"].is_string() => Err(Problem::Other(
            format!("GitHub says: {}", text(&page["message"])),
        )),
        _ => Err(failure(ok, out, err, token)),
    }
}

/// Why `gh` has no answer, from what it printed.
fn failure(ok: bool, out: &str, err: &str, token: Option<&str>) -> Problem {
    let signed_out = [
        "gh auth login",
        "Bad credentials",
        "HTTP 401",
        "authentication token",
    ];
    if !ok
        && signed_out
            .iter()
            .any(|s| err.contains(s) || out.contains(s))
    {
        return match token {
            Some(name) => Problem::BadToken(name.to_string()),
            None => Problem::SignedOut,
        };
    }
    // (After the error come its hints on using gh, for scripts.)
    let said: Vec<&str> = err
        .lines()
        .map(str::trim)
        .take_while(|l| !l.starts_with("hint:"))
        .filter(|l| !l.is_empty())
        .take(3)
        .collect();
    Problem::Other(match said.is_empty() {
        true => "GitHub's answer couldn't be read.".to_string(),
        false => said.join(" "),
    })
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
            id: "P_1".into(),
            title: "Roadmap".into(),
            fields: [
                json!({"__typename": "ProjectV2Field", "name": "Title"}),
                json!({"__typename": "ProjectV2SingleSelectField", "name": "Size",
                    "options": [{"name": "S", "color": "GRAY"}]}),
                json!({"__typename": "ProjectV2SingleSelectField", "name": "Status", "id": "F_1",
                    "options": [{"id": "o1", "name": "Todo", "color": "GREEN"},
                                {"id": "o2", "name": "Doing", "color": "YELLOW"},
                                {"id": "o3", "name": "Done", "color": "PURPLE"}]}),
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
    fn a_card_gets_another_status() {
        let mut p = sample();
        let change = |card: &str, option: Option<&str>| {
            Some(Change {
                project: "P_1".into(),
                card: card.into(),
                field: "F_1".into(),
                option: option.map(String::from),
            })
        };
        assert_eq!(p.change("a", Some("Done")), change("a", Some("o3")));
        assert_eq!(p.change("a", None), change("a", None));
        // Nothing to ask: it has that status, or there is no such one, or
        // it is a card that this login can't see.
        assert_eq!(p.change("a", Some("Doing")), None);
        assert_eq!(p.change("c", None), None);
        assert_eq!(p.change("a", Some("Renamed since")), None);
        assert_eq!(p.change("d", Some("Done")), None);
        assert_eq!(p.change("gone", Some("Done")), None);

        // Shown at once, found by a search, and put back if GitHub refuses.
        assert_eq!(p.put("a", Some("Done".into())).as_deref(), Some("Doing"));
        assert_eq!(p.cards[0].value("Status"), Some("Done"));
        assert!(p.cards[0].matches("done") && !p.cards[0].matches("doing"));
        assert_eq!(p.put("a", Some("Doing".into())).as_deref(), Some("Done"));
        assert_eq!(p, sample());
        // A card that had none.
        assert_eq!(p.put("c", Some("Todo".into())), None);
        assert_eq!(p.put("c", None).as_deref(), Some("Todo"));
        assert_eq!(p, sample());
    }

    #[test]
    fn iterations_are_not_a_status_to_change() {
        let sprint = field(
            &json!({"__typename": "ProjectV2IterationField", "name": "Sprint",
            "id": "F_2", "configuration": {"iterations": [{"title": "A", "startDate": "x"}]}}),
        );
        let p = Project {
            fields: sprint.into_iter().collect(),
            cards: sample().cards,
            ..Default::default()
        };
        assert!(p.status().is_some() && p.changeable().is_none());
        assert_eq!(p.change("a", Some("A")), None);
    }

    #[test]
    fn a_change_github_did_not_make_is_not_taken_for_made() {
        let done = json!({"changed": {"projectV2Item": {"id": "a"}}});
        assert_eq!(changed(&done, None), Ok(()));
        assert_eq!(
            changed(&json!({"changed": null}), Some("SAML".into())),
            Err(Problem::Other("GitHub says: SAML".into()))
        );
        assert!(changed(&json!({"changed": null}), None).is_err());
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
        // It may read, but not change.
        assert_eq!(
            read(&refused("project", "read:project"), "", None),
            Problem::ReadOnly(None)
        );
        // A change is refused for both, where the login has neither.
        let both = json!({"errors": [
            {"message": "The 'id' field requires one of the following scopes: ['read:project'], \
                but your token has only been granted the: ['repo'] scopes."},
            {"message": "The 'x' field requires one of the following scopes: ['project'], \
                but your token has only been granted the: ['repo'] scopes."}]});
        assert_eq!(read(&both.to_string(), "", None), Problem::ReadOnly(None));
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
    fn pictures_become_links_and_comments_go() {
        let shown = |text: &str, as_: &str| assert_eq!(without_comments(text), as_);
        shown(
            "a ![my shot](https://x.y/a.png) b ![](https://x.y/b.png)\n",
            "a [Image: my shot](https://x.y/a.png) b \
             [Image: open in the browser](https://x.y/b.png)",
        );
        shown(
            "<IMG width=\"9\"\n SRC=\"https://x.y/a.png\"/> é! <img broken",
            "[Image: open in the browser](https://x.y/a.png) é! <img broken",
        );
        shown("a <!-- x\n```\n--> b <b> <!-- open", "a  b <b> <!-- open");
        shown(
            "use vec![] and #![allow(x)], ![a [b]][c]",
            "use vec!\\[] and #!\\[allow(x)], [Image: a [b]][c]",
        );
        // Nothing around them makes a picture again.
        shown(
            "a!<img src='https://x.y'> b!![c](d) !<!-- -->[e](f) g!!",
            "a&#33;[Image: open in the browser](https://x.y) b&#33;[Image: c](d) \
             &#33;[e](f) g!!",
        );
        shown(
            "<img src='https://x)![p](https://y'> <img src='data:x'>",
            "[Image: open in the browser](https://x%29%21%5Bp%5D%28https://y) Image",
        );
        shown(
            "it`s\n \n![a](b)\n\ndon`t",
            "it`s\n \n[Image: a](b)\n\ndon`t",
        );
        shown("\\`![a](b)\\`", "\\`[Image: a](b)\\`");
        let long = "![".repeat(50_000);
        assert_eq!(without_comments(&long).len(), 150_000);
        // In code they are what is talked about.
        for code in [
            "```html\n![a](b) <!-- c -->\n```\nd",
            "use `<!-- prettier-ignore -->` and ``a ` <img>`` here",
            "~~~\n<!-- c -->",
        ] {
            shown(code, code);
        }
        shown(
            "```npm test``` fails\n![a](b)\n~~old~~ ` <!-- c -->!",
            "```npm test``` fails\n[Image: a](b)\n~~old~~ ` !",
        );
    }

    #[test]
    fn reads_an_address_or_says_why_not() {
        assert_eq!(read_page(true, "[1]", "", None), Ok(json!([1])));
        let gone = r#"{"message":"Not Found","status":"404"}"#;
        assert_eq!(
            read_page(false, gone, "gh: Not Found (HTTP 404)", None),
            Err(Problem::Other("GitHub says: Not Found".into()))
        );
        let bad = r#"{"message":"Bad credentials","status":"401"}"#;
        assert_eq!(
            read_page(
                false,
                bad,
                "gh: Bad credentials (HTTP 401)",
                Some("GH_TOKEN")
            ),
            Err(Problem::BadToken("GH_TOKEN".into()))
        );
        // The hints gh prints for scripts aren't the reason.
        assert_eq!(
            read_page(false, "", "error connecting\nhint: do this", None),
            Err(Problem::Other("error connecting".into()))
        );
        assert_eq!(
            read_page(true, "", "hint: do this", None),
            Err(Problem::Other("GitHub's answer couldn't be read.".into()))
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
