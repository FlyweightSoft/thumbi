//! One pull request, to review: what is said about it, its checks, what
//! keeps it from being merged, and the files it changes. Like all of
//! [`super`], this only reads.

use std::sync::Arc;

use base64::Engine as _;
use serde_json::Value;

use super::patch::{self, Line};
use super::{
    Comment, Gh, Problem, Source, State, lacks, missing, nodes, pull_state, text, web,
    without_comments,
};

/// GitHub lists files a hundred at a time, and no more than 3,000.
const FILE_PAGES: usize = 30;
/// More checks than come at first, a hundred at a time.
const CHECK_PAGES: usize = 9;
/// The largest file that is opened whole.
const LARGEST: usize = 5 * 1024 * 1024;

/// Which pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub owner: String,
    pub repo: String,
    pub number: u32,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}#{}", self.owner, self.repo, self.number)
    }
}

/// A pull request's address in the browser, or `owner/repo#12`.
pub fn place(typed: &str) -> Option<Place> {
    let typed = typed.trim();
    // (They go into an address: nothing that means something there.)
    let name = |s: &str| {
        (!s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !s.chars().all(|c| c == '.'))
        .then(|| s.to_string())
    };
    let (owner, repo, number) = match typed.split_once('#') {
        Some((before, number)) if before.split('/').count() == 2 => {
            let (owner, repo) = before.split_once('/')?;
            (owner, repo, number)
        }
        _ => {
            let path = typed
                .strip_prefix("https://")
                .or_else(|| typed.strip_prefix("http://"))
                .unwrap_or(typed);
            let mut parts = path.split(['?', '#']).next()?.split('/');
            if !matches!(parts.next()?, "github.com" | "www.github.com") {
                return None;
            }
            let (owner, repo) = (parts.next()?, parts.next()?);
            if !matches!(parts.next()?, "pull" | "pulls") {
                return None;
            }
            (owner, repo, parts.next()?)
        }
    };
    Some(Place {
        owner: name(owner)?,
        repo: name(repo)?,
        number: number.parse().ok().filter(|n| *n > 0)?,
    })
}

/// What a review came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A comment, with a review or without.
    Comment,
    Approved,
    Changes,
    /// A review that no longer counts.
    Dismissed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub verdict: Verdict,
    pub comment: Comment,
}

/// A discussion about lines of the code.
#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    /// GitHub's id of it, to answer in it.
    pub id: String,
    /// What the login may do with it.
    pub can_reply: bool,
    pub can_resolve: bool,
    pub can_unresolve: bool,
    pub path: String,
    /// The line it is at now, or was at when that is gone. `None`: it is
    /// about the whole file.
    pub line: Option<u32>,
    pub start: Option<u32>,
    /// The line is one of the file as it was before.
    pub old_side: bool,
    pub resolved: bool,
    /// The code has changed since.
    pub outdated: bool,
    /// The code it was written about.
    pub about: Vec<Line>,
    pub comments: Vec<Comment>,
    pub total: u64,
}

impl Thread {
    /// "src/main.rs, lines 3–7".
    pub fn place(&self) -> String {
        match (self.start, self.line) {
            (Some(a), Some(b)) if a != b => format!("{}, lines {a}–{b}", self.path),
            (_, Some(line)) => format!("{}, line {line}", self.path),
            _ => self.path.clone(),
        }
    }
}

/// In the order they are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Went {
    Failed,
    /// Asked for by the branch's rules, and not heard of yet.
    Missing,
    Running,
    Passed,
    Skipped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub went: Went,
    /// "Failed", "Timed out", "Cancelled"…
    pub said: &'static str,
    pub name: String,
    /// The workflow it is of.
    pub group: String,
    /// What it says about itself.
    pub about: String,
    /// Merging waits for it.
    pub required: bool,
    pub url: Option<String>,
    /// The Actions job it is, to read its log.
    pub job: Option<u64>,
    /// The workflow run it is of, to run again.
    pub run: Option<u64>,
}

/// Someone asked for a review who hasn't given one yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    /// A login, or a team's slug.
    pub who: String,
    pub team: bool,
}

/// One of its commits.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub oid: String,
    pub short: String,
    pub title: String,
    pub author: String,
    pub when: String,
}

/// What GitHub says about merging it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Merging {
    conflicts: bool,
    status: String,
    decision: String,
    /// What the branch asks for, where the login may know.
    approvals: Option<u64>,
    owners: bool,
    resolved: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pull {
    /// Who is signed in.
    pub login: String,
    pub place: Place,
    pub title: String,
    pub body: String,
    pub url: Option<String>,
    pub state: State,
    pub author: String,
    pub created: String,
    pub base: String,
    /// With its owner, from another copy of the repository.
    pub branch: String,
    /// The newest commit: which version all of this is of.
    pub head: String,
    pub commits: u64,
    pub files: u64,
    pub added: u64,
    pub removed: u64,
    /// Who was asked for a review and hasn't given one.
    pub waiting: Vec<String>,
    /// Comments and reviews, the oldest first.
    pub said: Vec<Said>,
    pub threads: Vec<Thread>,
    pub checks: Vec<Check>,
    /// Those are all there are.
    pub all_checks: bool,
    /// What isn't shown, and why.
    pub notes: Vec<String>,
    /// Who has approved it, and who asked for changes, as their latest
    /// reviews say.
    pub approved: Vec<String>,
    pub against: Vec<String>,
    /// The same asked for a review as `waiting`, to take back.
    pub asked: Vec<Asked>,
    pub labels: Vec<super::Label>,
    /// The login may change it: ask for reviews, make it ready.
    pub can_change: bool,
    pub can_label: bool,
    pub can_close: bool,
    pub can_reopen: bool,
    merging: Merging,
    /// GitHub's id of it, to merge it.
    pub id: String,
    /// Its branch is in another copy of the repository.
    pub fork: bool,
    /// GitHub's id of its branch, to delete it after; none from a fork.
    pub branch_id: Option<String>,
    /// How the repository lets it be merged, the one used last first.
    pub methods: Vec<Method>,
    /// The repository deletes branches once they are merged.
    pub deletes_branches: bool,
    /// The login started a review on GitHub and hasn't sent it: GitHub
    /// takes no other review from it until then.
    pub pending: bool,
    /// GitHub merges it by itself once it can: how, and who asked.
    pub auto_merge: Option<(Method, String)>,
    /// The login may ask GitHub to merge it by itself once it can.
    pub can_auto_merge: bool,
    /// The login may stop that.
    pub can_stop_auto_merge: bool,
    /// Its base has commits its branch lacks, and the login may bring them
    /// in.
    pub can_update: bool,
    /// The login may commit to its branch (to apply a suggestion).
    pub can_edit: bool,
    /// The repository its branch is in ("owner/name"), and the branch's own
    /// name there.
    pub head_repo: Option<String>,
    pub head_branch: String,
    /// Its commits, the oldest first (the first hundred).
    pub history: Vec<Commit>,
    /// The commit the login's last review was of, if it reviewed it.
    pub reviewed_at: Option<String>,
}

/// A way to merge a pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Merge,
    Squash,
    Rebase,
}

impl Method {
    fn api(self) -> &'static str {
        match self {
            Method::Merge => "MERGE",
            Method::Squash => "SQUASH",
            Method::Rebase => "REBASE",
        }
    }

    fn of(api: &str) -> Option<Method> {
        [Method::Merge, Method::Squash, Method::Rebase]
            .into_iter()
            .find(|m| m.api() == api)
    }

    /// As GitHub's button says it.
    pub fn label(self) -> &'static str {
        match self {
            Method::Merge => "Create a Merge Commit",
            Method::Squash => "Squash and Merge",
            Method::Rebase => "Rebase and Merge",
        }
    }

    /// What it does, in a sentence.
    pub fn said(self, commits: u64, base: &str) -> String {
        let them = match commits {
            1 => "Its commit".to_string(),
            n => format!("Its {n} commits"),
        };
        match self {
            Method::Merge => format!("{them} and a merge commit are added to {base}."),
            Method::Squash => format!("{them} become one commit on {base}."),
            Method::Rebase => {
                format!("{them} are added to {base} one by one, without a merge commit.")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Bad,
    Waiting,
    Over,
}

impl Pull {
    /// GitHub can't merge it into its base as it is.
    pub fn conflicts(&self) -> bool {
        self.merging.conflicts
    }

    /// It can't be merged now, but GitHub can be asked to merge it by
    /// itself once it can (when checks pass and approvals are in).
    pub fn can_merge_later(&self) -> bool {
        self.state == State::Open
            && !self.merging.conflicts
            && !self.methods.is_empty()
            && self.auto_merge.is_none()
            && self.can_auto_merge
            && !self.can_merge()
    }

    /// GitHub would merge it now (some checks may not have passed).
    pub fn can_merge(&self) -> bool {
        self.state == State::Open
            && !self.merging.conflicts
            && !self.methods.is_empty()
            && matches!(
                self.merging.status.as_str(),
                "CLEAN" | "HAS_HOOKS" | "UNSTABLE"
            )
    }

    pub fn open_threads(&self) -> usize {
        self.threads.iter().filter(|t| !t.resolved).count()
    }

    pub fn went(&self, went: Went) -> usize {
        self.checks.iter().filter(|c| c.went == went).count()
    }

    /// Whether it can be merged, and what is missing, in a sentence.
    pub fn standing(&self) -> (Tone, String) {
        let some = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        match self.state {
            State::Merged => return (Tone::Over, "Merged".into()),
            State::Closed | State::NotPlanned => {
                return (Tone::Over, "Closed without merging".into());
            }
            _ => {}
        }
        let m = &self.merging;
        let mut why: Vec<String> = Vec::new();
        if self.state == State::Draft {
            why.push("it is a draft".into());
        }
        if m.conflicts {
            why.push(format!("it conflicts with {}", self.base));
        }
        match m.decision.as_str() {
            "CHANGES_REQUESTED" => why.push(match self.against.is_empty() {
                true => "changes were requested".into(),
                false => format!("{} requested changes", self.against.join(" and ")),
            }),
            "REVIEW_REQUIRED" => {
                let have = self.approved.len() as u64;
                why.push(match m.approvals {
                    Some(n) if n > have => {
                        format!(
                            "needs {}",
                            some((n - have) as usize, "approval", "approvals")
                        )
                    }
                    _ if m.owners => "needs a code owner's approval".into(),
                    _ => "needs an approval".into(),
                });
            }
            _ => {}
        }
        let checks = |went: Went, only_required: bool| {
            self.checks
                .iter()
                .filter(|c| c.went == went && (c.required || !only_required))
                .count()
        };
        for (went, what) in [
            (Went::Failed, "failed"),
            (Went::Running, "still running"),
            (Went::Missing, "not started"),
        ] {
            match checks(went, true) {
                0 => {}
                n => why.push(format!(
                    "{} {what}",
                    some(n, "required check", "required checks")
                )),
            }
        }
        if m.resolved && self.open_threads() > 0 {
            why.push(format!(
                "{} to resolve",
                some(self.open_threads(), "discussion", "discussions")
            ));
        }
        if m.status == "BEHIND" {
            why.push(format!("{} has newer commits to bring in first", self.base));
        }
        let not_yet = |why: Vec<String>| format!("Can't merge yet: {}", why.join(", "));
        match m.status.as_str() {
            "CLEAN" | "HAS_HOOKS" if self.state != State::Draft => {
                (Tone::Good, "Ready to merge".into())
            }
            "UNSTABLE" if self.state != State::Draft => {
                let mut but = Vec::new();
                for (went, what) in [
                    (Went::Failed, "failed"),
                    (Went::Running, "still running"),
                    (Went::Missing, "not started"),
                ] {
                    match checks(went, false) {
                        0 => {}
                        n => but.push(format!("{} {what}", some(n, "check", "checks"))),
                    }
                }
                let but = match but.is_empty() {
                    true => "not every check passed".into(),
                    false => but.join(", "),
                };
                (Tone::Waiting, format!("Can be merged, but {but}"))
            }
            _ if !why.is_empty() => {
                // (Only waiting, or something to put right.)
                let wrong = m.conflicts
                    || m.decision == "CHANGES_REQUESTED"
                    || checks(Went::Failed, true) > 0;
                (if wrong { Tone::Bad } else { Tone::Waiting }, not_yet(why))
            }
            "BLOCKED" => (
                Tone::Waiting,
                format!(
                    "Can't merge yet: the rules of {} don't allow it, and this login can't see why",
                    self.base
                ),
            ),
            _ => (
                Tone::Waiting,
                "GitHub is still working out if it can be merged".into(),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Renamed,
    Modified,
}

/// A file that the pull request changes.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: String,
    /// What it was called.
    pub was: Option<String>,
    pub change: Change,
    pub added: u64,
    pub removed: u64,
    /// Which version of it this is.
    pub sha: String,
    /// `None`: GitHub left the changes out.
    pub lines: Option<Arc<Vec<Line>>>,
    /// All the changes GitHub announced are in `lines`.
    pub whole: bool,
    /// Ticked as read on GitHub; `None` when that isn't known.
    pub read: Option<bool>,
    /// It was ticked, and changed since.
    pub stale: bool,
    /// What a search looks in, in lower case.
    hay: String,
}

impl File {
    /// Another repository at a commit, not a file of this one.
    pub fn submodule(&self) -> bool {
        let lines = self.lines.iter().flat_map(|l| l.iter());
        let mut changed = lines.filter(|l| l.changed()).peekable();
        changed.peek().is_some() && changed.all(|l| l.text.starts_with("Subproject commit "))
    }

    /// `words` are in lower case.
    pub fn matches(&self, words: &str) -> bool {
        words.is_empty() || self.hay.contains(words)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files {
    pub files: Vec<File>,
    /// How many there are, the ones not listed too.
    pub total: u64,
}

// ---- the questions ----

const PULL: &str = "query($owner:String!,$repo:String!,$number:Int!){
viewer{login}
repository(owner:$owner,name:$repo){mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed
 deleteBranchOnMerge viewerDefaultMergeMethod autoMergeAllowed pullRequest(number:$number){
 id headRef{id} viewerCanUpdateBranch viewerCanEnableAutoMerge viewerCanDisableAutoMerge
 viewerCanEditFiles headRepository{nameWithOwner}
 viewerCanUpdate viewerCanClose viewerCanReopen viewerCanLabel labels(first:50){nodes{name color}}
 autoMergeRequest{mergeMethod enabledBy{login}} title url state isDraft body createdAt author{login}
 baseRefName headRefName headRefOid isCrossRepository headRepositoryOwner{login}
 additions deletions changedFiles mergeable mergeStateStatus reviewDecision
 baseRef{refUpdateRule{requiredApprovingReviewCount requiresCodeOwnerReviews
  requiresConversationResolution requiredStatusCheckContexts}}
 latestOpinionatedReviews(first:50,writersOnly:true){nodes{state author{login}}}
 reviewRequests(first:20){nodes{requestedReviewer{__typename
  ... on User{login} ... on Team{name} ... on Bot{login} ... on Mannequin{login}}}}
 comments(last:100){totalCount nodes{author{login} body createdAt}}
 reviews(last:100){totalCount nodes{author{login} body createdAt state commit{oid}}}
 history:commits(first:100){totalCount nodes{commit{oid abbreviatedOid messageHeadline
  committedDate author{name user{login}}}}}
 reviewThreads(first:100){totalCount nodes{id viewerCanReply viewerCanResolve viewerCanUnresolve
  path line startLine originalLine originalStartLine
  diffSide subjectType isResolved isOutdated
  comments(first:50){totalCount nodes{author{login} body createdAt diffHunk}}}}
 commits(last:1){totalCount nodes{commit{checkSuites(first:100){totalCount
  nodes{conclusion checkRuns{totalCount} workflowRun{databaseId url workflow{databaseId name}}}}
  statusCheckRollup{contexts(first:100){";

/// The end of both questions that ask for checks.
const CHECK: &str = "totalCount pageInfo{hasNextPage endCursor} nodes{__typename
 ... on CheckRun{databaseId name status conclusion detailsUrl title isRequired(pullRequestNumber:$number)
  checkSuite{workflowRun{databaseId event workflow{databaseId name}}}}
 ... on StatusContext{context state description targetUrl
  isRequired(pullRequestNumber:$number)}";

/// What a token without `read:org` may not ask for.
const TEAM: &str = " ... on Team{name slug}";

/// What closes them.
const END: &str = "}}}}}}}}}";

const MORE_CHECKS: &str = "query($owner:String!,$repo:String!,$number:Int!,$after:String){
repository(owner:$owner,name:$repo){pullRequest(number:$number){headRefOid
 commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100,after:$after){";

const READ: &str = "query($owner:String!,$repo:String!,$number:Int!,$after:String){
repository(owner:$owner,name:$repo){pullRequest(number:$number){headRefOid
 files(first:100,after:$after){pageInfo{hasNextPage endCursor} nodes{path viewerViewedState}}}}}";

/// The pull request with all that is said about it.
pub fn pull(source: &Source, place: &Place) -> Result<Pull, Problem> {
    let gh = Gh::new(source)?;
    let ask = |query: &str| {
        gh.ask(
            query,
            &[("owner", &place.owner), ("repo", &place.repo)],
            &[("number", place.number)],
        )
    };
    let query = format!("{PULL}{CHECK}{END}");
    let (mut data, mut refused) = match ask(&query) {
        // A token that may not name teams: one asked for a review is "a
        // team" then.
        Err(Problem::Other(e)) if lacks(&e, "read:org") => ask(&query.replace(TEAM, ""))?,
        answer => answer?,
    };
    let mut found = data["repository"]["pullRequest"].take();
    if found.is_null() {
        return Err(missing(
            refused,
            format!("There is no pull request {place} that this login can see."),
        ));
    }
    // The rest of the checks: one left out may be the one that failed.
    const CHECKS: &str = "/commits/nodes/0/commit/statusCheckRollup/contexts";
    for _ in 0..CHECK_PAGES {
        let page = &found.pointer(CHECKS).unwrap_or(&Value::Null)["pageInfo"];
        let (true, Some(after)) = (page["hasNextPage"] == true, text_of(&page["endCursor"])) else {
            break;
        };
        let (more, kept) = gh.ask(
            &format!("{MORE_CHECKS}{CHECK}{END}"),
            &[
                ("owner", &place.owner),
                ("repo", &place.repo),
                ("after", &after),
            ],
            &[("number", place.number)],
        )?;
        refused = refused.or(kept);
        let more = &more["repository"]["pullRequest"];
        // (Of another version by now: it says that some are missing.)
        let Some(next) = more
            .pointer(CHECKS)
            .filter(|_| more["headRefOid"] == found["headRefOid"])
        else {
            break;
        };
        let info = next["pageInfo"].clone();
        let nodes = next["nodes"].as_array().cloned().unwrap_or_default();
        let Some(all) = found.pointer_mut(CHECKS) else {
            break;
        };
        all["pageInfo"] = info;
        if let Some(all) = all["nodes"].as_array_mut() {
            all.extend(nodes);
        }
    }
    let mut pull = read_pull(
        &found,
        text(&data["viewer"]["login"]),
        place.clone(),
        refused,
    );
    rules(&mut pull, &data["repository"]);
    Ok(pull)
}

/// How the repository lets its pull requests be merged.
fn rules(pull: &mut Pull, repo: &Value) {
    let last = repo["viewerDefaultMergeMethod"]
        .as_str()
        .and_then(Method::of);
    pull.methods = [
        (Method::Merge, "mergeCommitAllowed"),
        (Method::Squash, "squashMergeAllowed"),
        (Method::Rebase, "rebaseMergeAllowed"),
    ]
    .into_iter()
    .filter(|(_, allowed)| repo[*allowed] == true)
    .map(|(m, _)| m)
    .collect();
    pull.methods.sort_by_key(|m| Some(*m) != last);
    pull.deletes_branches = repo["deleteBranchOnMerge"] == true;
    pull.can_auto_merge &= repo["autoMergeAllowed"] == true;
}

/// Merge it on GitHub, as it was read: if it changed since, GitHub says
/// so and nothing is merged. Its branch is deleted after if asked (and
/// the repository doesn't do that itself). What happened, in words.
pub fn merge(
    source: &Source,
    pull: &Pull,
    method: Method,
    delete_branch: bool,
) -> Result<String, Problem> {
    const MERGE: &str = "mutation($id:ID!,$method:PullRequestMergeMethod!,$head:GitObjectID!){
merged:mergePullRequest(input:{pullRequestId:$id,mergeMethod:$method,expectedHeadOid:$head}){
pullRequest{state}}}";
    const DELETE: &str =
        "mutation($ref:ID!){deleted:deleteRef(input:{refId:$ref}){clientMutationId}}";
    let gh = Gh::new(source)?;
    let (data, refused) = gh.ask(
        MERGE,
        &[
            ("id", &pull.id),
            ("method", method.api()),
            ("head", &pull.head),
        ],
        &[],
    )?;
    if data["merged"]["pullRequest"]["state"] != "MERGED" {
        return Err(missing(
            refused,
            "GitHub didn't merge it. Read it again to see why.".into(),
        ));
    }
    let merged = format!("Merged #{} into {}.", pull.place.number, pull.base);
    if pull.deletes_branches {
        return Ok(format!("{merged} GitHub deletes its branch."));
    }
    let Some(branch) = pull
        .branch_id
        .as_deref()
        .filter(|_| delete_branch && !pull.fork)
    else {
        return Ok(merged);
    };
    Ok(match gh.ask(DELETE, &[("ref", branch)], &[]) {
        Ok((_, None)) => format!("{merged} Its branch {} was deleted.", pull.branch),
        Ok((_, Some(why))) => format!("{merged} Its branch wasn't deleted: {why}"),
        Err(problem) => format!("{merged} Its branch wasn't deleted. {}", problem.explain()),
    })
}

/// Ask GitHub to merge it by itself, this way, once it can: unless it
/// changed since it was read.
pub fn merge_when_ready(source: &Source, pull: &Pull, method: Method) -> Result<String, Problem> {
    const AUTO: &str = "mutation($id:ID!,$method:PullRequestMergeMethod!,$head:GitObjectID!){
auto:enablePullRequestAutoMerge(input:{pullRequestId:$id,mergeMethod:$method,expectedHeadOid:$head}){
pullRequest{autoMergeRequest{mergeMethod}}}}";
    let gh = Gh::new(source)?;
    let (data, refused) = gh.ask(
        AUTO,
        &[
            ("id", &pull.id),
            ("method", method.api()),
            ("head", &pull.head),
        ],
        &[],
    )?;
    match data["auto"]["pullRequest"]["autoMergeRequest"]["mergeMethod"].is_string() {
        true => Ok(format!(
            "#{} merges into {} by itself once it can.",
            pull.place.number, pull.base
        )),
        false => Err(missing(refused, "GitHub didn't take it.".into())),
    }
}

/// Stop GitHub merging it by itself.
pub fn stop_merge_when_ready(source: &Source, pull: &Pull) -> Result<String, Problem> {
    const STOP: &str = "mutation($id:ID!){
stopped:disablePullRequestAutoMerge(input:{pullRequestId:$id}){pullRequest{number}}}";
    let gh = Gh::new(source)?;
    let (data, refused) = gh.ask(STOP, &[("id", &pull.id)], &[])?;
    match data["stopped"]["pullRequest"]["number"].is_u64() {
        true => Ok(format!("#{} won't merge by itself.", pull.place.number)),
        false => Err(missing(refused, "GitHub didn't change it.".into())),
    }
}

/// Bring the base's newer commits into its branch, with a merge commit:
/// unless the branch changed since it was read.
pub fn update_branch(source: &Source, pull: &Pull) -> Result<String, Problem> {
    const UPDATE: &str = "mutation($id:ID!,$head:GitObjectID!){
updated:updatePullRequestBranch(input:{pullRequestId:$id,expectedHeadOid:$head,updateMethod:MERGE}){
pullRequest{headRefOid}}}";
    let gh = Gh::new(source)?;
    let (data, refused) = gh.ask(UPDATE, &[("id", &pull.id), ("head", &pull.head)], &[])?;
    match data["updated"]["pullRequest"]["headRefOid"].as_str() {
        Some(head) if head != pull.head => Ok(format!(
            "{} is brought into {}. Its checks run again.",
            pull.base, pull.branch
        )),
        _ => Err(missing(refused, "GitHub didn't update it.".into())),
    }
}

/// Tick `path` as viewed on GitHub, or take the tick away.
pub fn set_viewed(source: &Source, pull: &Pull, path: &str, viewed: bool) -> Result<(), Problem> {
    const VIEWED: &str = "mutation($id:ID!,$path:String!){
done:markFileAsViewed(input:{pullRequestId:$id,path:$path}){clientMutationId}}";
    const UNVIEWED: &str = "mutation($id:ID!,$path:String!){
done:unmarkFileAsViewed(input:{pullRequestId:$id,path:$path}){clientMutationId}}";
    let gh = Gh::new(source)?;
    let query = if viewed { VIEWED } else { UNVIEWED };
    let (data, refused) = gh.ask(query, &[("id", &pull.id), ("path", path)], &[])?;
    match data.get("done").is_some_and(|d| !d.is_null()) {
        true => Ok(()),
        false => Err(missing(refused, "GitHub didn't keep the tick.".into())),
    }
}

/// The files of the version that `pull` is of. `None`: new commits came in
/// between, so it has to be read again.
pub fn files(source: &Source, pull: &Pull) -> Result<Option<Files>, Problem> {
    let gh = Gh::new(source)?;
    let Place {
        owner,
        repo,
        number,
    } = &pull.place;
    let mut out = Files {
        files: Vec::new(),
        total: pull.files,
    };
    for page in 1..=FILE_PAGES {
        let found = gh.get(&format!(
            "repos/{owner}/{repo}/pulls/{number}/files?per_page=100&page={page}"
        ))?;
        let found = found.as_array().map(Vec::as_slice).unwrap_or_default();
        out.files.extend(found.iter().filter_map(file));
        if found.len() < 100 {
            break;
        }
    }
    // Which are ticked as read. It says too which version it is of, so
    // that the files are never another one's than the discussions.
    let mut after: Option<String> = None;
    for _ in 0..FILE_PAGES {
        let mut given = vec![("owner", owner.as_str()), ("repo", repo.as_str())];
        if let Some(after) = &after {
            given.push(("after", after));
        }
        let (data, refused) = gh.ask(READ, &given, &[("number", *number)])?;
        let found = &data["repository"]["pullRequest"];
        if found.is_null() {
            return Err(missing(refused, format!("{} is gone.", pull.place)));
        }
        if found["headRefOid"] != pull.head.as_str() {
            return Ok(None);
        }
        tick(&mut out.files, &found["files"]);
        after = text_of(&found["files"]["pageInfo"]["endCursor"]);
        if found["files"]["pageInfo"]["hasNextPage"] != true || after.is_none() {
            break;
        }
    }
    Ok(Some(out))
}

/// The whole of one file, in the version listed.
/// The changes of one commit (`from` none), or from one commit to
/// another, as GitHub compares them.
pub fn files_between(
    source: &Source,
    place: &Place,
    from: Option<&str>,
    to: &str,
) -> Result<Files, Problem> {
    // (Only a name that fits in the address as it is.)
    let id = |oid: &str| !oid.is_empty() && oid.chars().all(|c| c.is_ascii_alphanumeric());
    if !id(to) || from.is_some_and(|f| !id(f)) {
        return Err(Problem::Other(
            "GitHub doesn't say which commit it is.".into(),
        ));
    }
    let Place { owner, repo, .. } = place;
    let found = Gh::new(source)?.get(&match from {
        None => format!("repos/{owner}/{repo}/commits/{to}"),
        Some(from) => format!("repos/{owner}/{repo}/compare/{from}...{to}"),
    })?;
    let files: Vec<File> = found["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(file)
        .collect();
    Ok(Files {
        total: files.len() as u64,
        files,
    })
}

pub fn whole_file(source: &Source, place: &Place, file: &File) -> Result<String, Problem> {
    if file.sha.is_empty() || !file.sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Problem::Other(
            "GitHub doesn't say which file it is.".into(),
        ));
    }
    let found = Gh::new(source)?.get(&format!(
        "repos/{}/{}/git/blobs/{}",
        place.owner, place.repo, file.sha
    ))?;
    read_blob(&found)
}

// ---- reading the answers ----

fn text_of(v: &Value) -> Option<String> {
    v.as_str().map(String::from)
}

fn line_number(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| n.try_into().ok())
}

fn body(v: &Value) -> String {
    without_comments(v["body"].as_str().unwrap_or_default())
}

fn comment(v: &Value) -> Comment {
    Comment {
        // (A deleted account's have no author.)
        author: v["author"]["login"].as_str().unwrap_or("ghost").into(),
        body: body(v),
        created: text(&v["createdAt"]),
    }
}

fn check(v: &Value) -> Option<Check> {
    let required = v["isRequired"] == true;
    if v["__typename"] == "StatusContext" {
        let (went, said) = match v["state"].as_str()? {
            "SUCCESS" => (Went::Passed, "Passed"),
            "PENDING" | "EXPECTED" => (Went::Running, "Running"),
            _ => (Went::Failed, "Failed"),
        };
        return Some(Check {
            went,
            said,
            name: text(&v["context"]),
            group: String::new(),
            about: text(&v["description"]),
            required,
            url: web(&v["targetUrl"]),
            job: None,
            run: None,
        });
    }
    let (went, said) = match (v["status"].as_str(), v["conclusion"].as_str()) {
        (Some("COMPLETED"), Some(end)) => match end {
            "SUCCESS" => (Went::Passed, "Passed"),
            "NEUTRAL" => (Went::Skipped, "Neutral"),
            "SKIPPED" => (Went::Skipped, "Skipped"),
            "CANCELLED" => (Went::Failed, "Cancelled"),
            "TIMED_OUT" => (Went::Failed, "Timed out"),
            "ACTION_REQUIRED" => (Went::Failed, "Needs you on GitHub"),
            "STARTUP_FAILURE" => (Went::Failed, "Couldn't start"),
            "STALE" => (Went::Failed, "Given up"),
            _ => (Went::Failed, "Failed"),
        },
        (Some("IN_PROGRESS"), _) => (Went::Running, "Running"),
        _ => (Went::Running, "Waiting to run"),
    };
    let run = v["checkSuite"]["workflowRun"]["databaseId"].as_u64();
    Some(Check {
        went,
        said,
        name: v["name"].as_str()?.to_string(),
        group: text(&v["checkSuite"]["workflowRun"]["workflow"]["name"]),
        about: text(&v["title"]),
        required,
        url: web(&v["detailsUrl"]),
        // (Only an Actions job has a log here.)
        job: run.is_some().then(|| v["databaseId"].as_u64()).flatten(),
        run,
    })
}

/// The checks without the runs that a newer run of the same workflow
/// took the place of. One that was skipped takes nobody's place: a label
/// starts a workflow too, and its jobs then have nothing to do.
fn latest(checks: &Value) -> Vec<&Value> {
    let run = |c: &Value| {
        let run = &c["checkSuite"]["workflowRun"];
        let of = (
            text(&c["name"]),
            run["workflow"]["databaseId"].as_u64(),
            text(&run["event"]),
        );
        run["databaseId"].as_u64().map(|id| (of, id))
    };
    let mut newest = std::collections::HashMap::new();
    for c in nodes(checks) {
        if let Some((of, id)) = run(c) {
            let did = (c["conclusion"] != "SKIPPED", id);
            let known = newest.entry(of).or_insert(did);
            *known = did.max(*known);
        }
    }
    nodes(checks)
        .filter(|c| run(c).is_none_or(|(of, id)| newest[&of].1 == id))
        .collect()
}

fn thread(v: &Value) -> Option<Thread> {
    let comments: Vec<Comment> = nodes(&v["comments"]).map(comment).collect();
    let about = nodes(&v["comments"])
        .next()
        .and_then(|c| c["diffHunk"].as_str())
        .unwrap_or_default();
    let on_file = v["subjectType"] == "FILE";
    let either = |now: &str, then: &str| line_number(&v[now]).or_else(|| line_number(&v[then]));
    let about = match on_file {
        true => Vec::new(),
        false => {
            // (It goes from the start of the change to the line; the end
            // of it is what was commented on.)
            let mut lines = patch::parse(about).0;
            lines.retain(|l| l.kind != patch::Kind::Place);
            let from = lines.len().saturating_sub(4);
            lines.split_off(from)
        }
    };
    Some(Thread {
        id: text(&v["id"]),
        can_reply: v["viewerCanReply"] == true,
        can_resolve: v["viewerCanResolve"] == true,
        can_unresolve: v["viewerCanUnresolve"] == true,
        path: v["path"].as_str()?.to_string(),
        line: (!on_file).then(|| either("line", "originalLine")).flatten(),
        start: (!on_file)
            .then(|| either("startLine", "originalStartLine"))
            .flatten(),
        old_side: v["diffSide"] == "LEFT",
        resolved: v["isResolved"] == true,
        outdated: v["isOutdated"] == true,
        about,
        total: v["comments"]["totalCount"].as_u64().unwrap_or(0),
        comments,
    })
}

fn read_pull(v: &Value, login: String, place: Place, refused: Option<String>) -> Pull {
    let mut notes: Vec<String> = Vec::new();
    let mut pending = false;
    let mut said: Vec<Said> = nodes(&v["comments"])
        .map(|c| Said {
            verdict: Verdict::Comment,
            comment: comment(c),
        })
        .collect();
    let mut reviewed_at = None;
    for review in nodes(&v["reviews"]) {
        if review["state"] != "PENDING"
            && review["author"]["login"].as_str() == Some(login.as_str())
            && let Some(oid) = text_of(&review["commit"]["oid"])
        {
            // (The last one: they come oldest first.)
            reviewed_at = Some(oid);
        }
        let verdict = match review["state"].as_str() {
            Some("APPROVED") => Verdict::Approved,
            Some("CHANGES_REQUESTED") => Verdict::Changes,
            Some("DISMISSED") => Verdict::Dismissed,
            // (Only its writer sees one that isn't sent.)
            Some("PENDING") => {
                pending = true;
                notes.push("You started a review on GitHub that isn't sent yet.".into());
                continue;
            }
            _ => Verdict::Comment,
        };
        let comment = comment(review);
        // (One without words only holds discussions, which show anyway.)
        if verdict != Verdict::Comment || !comment.body.is_empty() {
            said.push(Said { verdict, comment });
        }
    }
    said.sort_by(|a, b| a.comment.created.cmp(&b.comment.created));
    let rollup = &v["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    let threads: Vec<Thread> = nodes(&v["reviewThreads"]).filter_map(thread).collect();
    for (list, what, last) in [
        (&v["comments"], "comments", true),
        (&v["reviews"], "reviews", true),
        (&v["reviewThreads"], "discussions about the code", false),
        (rollup, "checks", false),
        (
            &v["commits"]["nodes"][0]["commit"]["checkSuites"],
            "groups of checks",
            false,
        ),
    ] {
        let (all, read) = (
            list["totalCount"].as_u64().unwrap_or(0),
            list["nodes"].as_array().map_or(0, Vec::len) as u64,
        );
        if all > read {
            let end = if last { "last" } else { "first" };
            notes.push(format!("Only the {end} {read} of {all} {what} are shown."));
        }
    }
    let rule = &v["baseRef"]["refUpdateRule"];
    let mut checks: Vec<Check> = latest(rollup).into_iter().filter_map(check).collect();
    let open = v["state"] == "OPEN";
    let read_all = rollup["nodes"].as_array().map_or(0, Vec::len) as u64
        >= rollup["totalCount"].as_u64().unwrap_or(0);
    // Asked for by the branch, and not there: that is waited for too.
    // (Unless not all were read.)
    if open && read_all && refused.is_none() {
        let asked = rule["requiredStatusCheckContexts"].as_array();
        for name in asked.into_iter().flatten().filter_map(Value::as_str) {
            if !checks.iter().any(|c| c.name == name) {
                checks.push(Check {
                    went: Went::Missing,
                    said: "Not started",
                    name: name.to_string(),
                    group: String::new(),
                    about: String::new(),
                    required: true,
                    url: None,
                    job: None,
                    run: None,
                });
            }
        }
    }
    // Workflows that wait for a maintainer's yes haven't a check yet.
    let suites = &v["commits"]["nodes"][0]["commit"]["checkSuites"];
    let mut waiting: Vec<&Value> = nodes(suites)
        .filter(|s| open && s["conclusion"] == "ACTION_REQUIRED")
        .filter(|s| s["checkRuns"]["totalCount"] == 0)
        .map(|s| &s["workflowRun"])
        .collect();
    // (Each once, by its newest run.)
    waiting.sort_by_key(|run| std::cmp::Reverse(run["databaseId"].as_u64()));
    let mut known = std::collections::HashSet::new();
    for run in waiting {
        let workflow = run["workflow"]["databaseId"].as_u64();
        if workflow.is_none_or(|id| known.insert(id)) {
            checks.push(Check {
                went: Went::Missing,
                said: "Needs approval",
                name: run["workflow"]["name"]
                    .as_str()
                    .unwrap_or("A workflow")
                    .into(),
                group: String::new(),
                about: "Waits for a maintainer to let it run".into(),
                required: false,
                url: web(&run["url"]),
                job: None,
                run: None,
            });
        }
    }
    checks.sort_by(|a, b| {
        (a.went, !a.required, a.name.to_lowercase()).cmp(&(
            b.went,
            !b.required,
            b.name.to_lowercase(),
        ))
    });
    if let Some(refused) = refused {
        notes.push(format!("GitHub kept a part of this back: {refused}"));
    }
    let opinions = |state: &str| -> Vec<String> {
        nodes(&v["latestOpinionatedReviews"])
            .filter(|r| r["state"] == state)
            .map(|r| r["author"]["login"].as_str().unwrap_or("ghost").into())
            .collect()
    };
    let branch = match (
        v["isCrossRepository"] == true,
        v["headRepositoryOwner"]["login"].as_str(),
    ) {
        (true, Some(owner)) => format!("{owner}:{}", text(&v["headRefName"])),
        _ => text(&v["headRefName"]),
    };
    let count = |name: &str| v[name].as_u64().unwrap_or(0);
    Pull {
        login,
        place,
        title: text(&v["title"]),
        body: body(v),
        url: web(&v["url"]),
        state: pull_state(v),
        author: v["author"]["login"].as_str().unwrap_or("ghost").into(),
        created: text(&v["createdAt"]),
        base: text(&v["baseRefName"]),
        branch,
        head: text(&v["headRefOid"]),
        id: text(&v["id"]),
        fork: v["isCrossRepository"] == true,
        branch_id: text_of(&v["headRef"]["id"]),
        methods: Vec::new(),
        deletes_branches: false,
        pending,
        commits: v["commits"]["totalCount"].as_u64().unwrap_or(0),
        files: count("changedFiles"),
        added: count("additions"),
        removed: count("deletions"),
        waiting: nodes(&v["reviewRequests"])
            .filter_map(|r| {
                let who = &r["requestedReviewer"];
                match who["__typename"].as_str() {
                    Some("Team") => Some(match who["name"].as_str() {
                        Some(name) => format!("{name} team"),
                        None => "a team".to_string(),
                    }),
                    _ => text_of(&who["login"]),
                }
            })
            .collect(),
        said,
        threads,
        checks,
        all_checks: read_all,
        notes,
        asked: nodes(&v["reviewRequests"])
            .filter_map(|r| {
                let who = &r["requestedReviewer"];
                let team = who["__typename"] == "Team";
                let who = text_of(&who[if team { "slug" } else { "login" }])?;
                Some(Asked { who, team })
            })
            .collect(),
        labels: nodes(&v["labels"]).map(super::label).collect(),
        can_change: v["viewerCanUpdate"] == true,
        can_label: v["viewerCanLabel"] == true,
        can_close: v["viewerCanClose"] == true,
        can_reopen: v["viewerCanReopen"] == true,
        approved: opinions("APPROVED"),
        against: opinions("CHANGES_REQUESTED"),
        auto_merge: v["autoMergeRequest"]["mergeMethod"]
            .as_str()
            .and_then(Method::of)
            .map(|m| (m, text(&v["autoMergeRequest"]["enabledBy"]["login"]))),
        can_auto_merge: v["viewerCanEnableAutoMerge"] == true,
        can_stop_auto_merge: v["viewerCanDisableAutoMerge"] == true,
        can_update: v["viewerCanUpdateBranch"] == true,
        can_edit: v["viewerCanEditFiles"] == true,
        head_repo: text_of(&v["headRepository"]["nameWithOwner"]),
        head_branch: text(&v["headRefName"]),
        history: nodes(&v["history"])
            .filter_map(|n| {
                let c = &n["commit"];
                Some(Commit {
                    oid: text_of(&c["oid"])?,
                    short: text(&c["abbreviatedOid"]),
                    title: text(&c["messageHeadline"]),
                    author: text_of(&c["author"]["user"]["login"])
                        .or_else(|| text_of(&c["author"]["name"]))
                        .unwrap_or_else(|| "someone".into()),
                    when: text(&c["committedDate"]),
                })
            })
            .collect(),
        reviewed_at,
        merging: Merging {
            conflicts: v["mergeable"] == "CONFLICTING" || v["mergeStateStatus"] == "DIRTY",
            status: text(&v["mergeStateStatus"]),
            decision: text(&v["reviewDecision"]),
            approvals: rule["requiredApprovingReviewCount"].as_u64(),
            owners: rule["requiresCodeOwnerReviews"] == true,
            resolved: rule["requiresConversationResolution"] == true,
        },
    }
}

fn file(v: &Value) -> Option<File> {
    let path = v["filename"].as_str()?.to_string();
    let was = text_of(&v["previous_filename"]).filter(|was| *was != path);
    let patch = v["patch"].as_str();
    let parsed = patch.map(patch::parse);
    let mut hay = path.clone();
    for more in [was.as_deref(), patch].into_iter().flatten() {
        hay.push('\n');
        hay.push_str(more);
    }
    let hay = hay.to_lowercase();
    Some(File {
        change: match v["status"].as_str() {
            Some("added" | "copied") => Change::Added,
            Some("removed") => Change::Removed,
            Some("renamed") => Change::Renamed,
            _ => Change::Modified,
        },
        added: v["additions"].as_u64().unwrap_or(0),
        removed: v["deletions"].as_u64().unwrap_or(0),
        sha: text(&v["sha"]),
        whole: parsed.as_ref().is_some_and(|(_, whole)| *whole),
        lines: parsed.map(|(lines, _)| Arc::new(lines)),
        read: None,
        stale: false,
        path,
        was,
        hay,
    })
}

fn tick(files: &mut [File], ticks: &Value) {
    let read: std::collections::HashMap<&str, &str> = nodes(ticks)
        .filter_map(|t| Some((t["path"].as_str()?, t["viewerViewedState"].as_str()?)))
        .collect();
    for file in files {
        if let Some(&state) = read.get(file.path.as_str()) {
            file.read = Some(state == "VIEWED");
            // (Ticked, and changed since.)
            file.stale = state == "DISMISSED";
        }
    }
}

fn read_blob(v: &Value) -> Result<String, Problem> {
    let other = |s: &str| Problem::Other(s.to_string());
    let size = v["size"].as_u64().unwrap_or(0) as usize;
    if size > LARGEST {
        return Err(other("It is larger than 5 MB. Open it on GitHub instead."));
    }
    let packed: String = v["content"]
        .as_str()
        .ok_or_else(|| other("GitHub's answer couldn't be read."))?
        .split_whitespace()
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(packed)
        .map_err(|_| other("GitHub's answer couldn't be read."))?;
    if bytes.contains(&0) {
        return Err(other("It isn't a text file. Open it on GitHub instead."));
    }
    String::from_utf8(bytes).map_err(|_| other("It isn't a text file. Open it on GitHub instead."))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// A pull request with these commits, the oldest first, and the
    /// login's last review of the first.
    pub(crate) fn sample_with_commits(oids: &[&str]) -> Pull {
        let nodes: Vec<Value> = oids
            .iter()
            .map(|oid| {
                json!({"commit": {"oid": oid, "abbreviatedOid": oid,
                    "messageHeadline": format!("Commit {oid}"),
                    "committedDate": "2026-12-01T00:00:00Z",
                    "author": {"name": "Ann", "user": null}}})
            })
            .collect();
        let first = oids.first().copied().unwrap_or_default();
        sample(|v| {
            v["history"] = json!({"totalCount": oids.len(), "nodes": nodes});
            v["reviews"]["nodes"].as_array_mut().unwrap().push(
                json!({"author": {"login": "me"}, "body": "", "state": "COMMENTED",
                    "createdAt": "2026-12-04T00:00:00Z", "commit": {"oid": first}}),
            );
        })
    }

    #[test]
    fn reads_its_commits_and_what_the_login_reviewed_last() {
        let p = sample_with_commits(&["a1", "b2"]);
        let read: Vec<_> = p
            .history
            .iter()
            .map(|c| (c.oid.as_str(), c.author.as_str()))
            .collect();
        assert_eq!(read, [("a1", "Ann"), ("b2", "Ann")]);
        assert_eq!(p.reviewed_at.as_deref(), Some("a1"));
        // (Someone else's, or one not sent, isn't the login's review.)
        assert_eq!(sample(|_| {}).reviewed_at, None);
    }

    #[test]
    fn merging_is_offered_as_the_repository_allows() {
        let mut ready = sample(|v| v["mergeStateStatus"] = json!("CLEAN"));
        // Nothing is allowed until the repository says how.
        assert!(!ready.can_merge());
        rules(
            &mut ready,
            &json!({"mergeCommitAllowed": true, "squashMergeAllowed": true,
                "rebaseMergeAllowed": false, "deleteBranchOnMerge": true,
                "viewerDefaultMergeMethod": "SQUASH"}),
        );
        assert!(ready.can_merge());
        // The one used last first.
        assert_eq!(ready.methods, [Method::Squash, Method::Merge]);
        assert!(ready.deletes_branches);
        // Not with conflicts, while blocked, or as a draft.
        for status in ["DIRTY", "BLOCKED", "UNKNOWN"] {
            let mut p = ready.clone();
            p.merging.status = status.into();
            assert!(!p.can_merge(), "{status}");
        }
        let mut draft = ready.clone();
        draft.state = State::Draft;
        assert!(!draft.can_merge());
        assert_eq!(
            Method::Squash.said(3, "main"),
            "Its 3 commits become one commit on main."
        );
    }

    #[test]
    fn merging_by_itself_is_offered_only_while_it_waits() {
        let repo = json!({"squashMergeAllowed": true, "autoMergeAllowed": true});
        let mut waiting = sample(|v| v["viewerCanEnableAutoMerge"] = json!(true));
        rules(&mut waiting, &repo);
        assert!(waiting.can_merge_later());
        // Not when it can be merged now, nor when it is asked for already.
        let mut ready = waiting.clone();
        ready.merging.status = "CLEAN".into();
        assert!(!ready.can_merge_later());
        let asked = sample(|v| {
            v["viewerCanEnableAutoMerge"] = json!(true);
            v["autoMergeRequest"] = json!({"mergeMethod": "SQUASH", "enabledBy": {"login": "bob"}});
        });
        assert_eq!(asked.auto_merge, Some((Method::Squash, "bob".into())));
        let mut asked = asked;
        rules(&mut asked, &repo);
        assert!(!asked.can_merge_later());
        // Nor where the repository doesn't allow it.
        let mut off = sample(|v| v["viewerCanEnableAutoMerge"] = json!(true));
        rules(&mut off, &json!({"squashMergeAllowed": true}));
        assert!(!off.can_merge_later());
        // Nor with conflicts.
        let mut dirty = waiting.clone();
        dirty.merging.conflicts = true;
        assert!(!dirty.can_merge_later());
    }

    fn at() -> Place {
        place("acme/web#7").unwrap()
    }

    fn sample(change: impl FnOnce(&mut Value)) -> Pull {
        let mut v = json!({
            "title": "Fix login", "url": "https://github.com/acme/web/pull/7", "state": "OPEN",
            "isDraft": false, "body": "<!-- why -->\nIt failed.", "author": {"login": "ann"},
            "baseRefName": "main", "headRefName": "fix", "headRefOid": "abc",
            "changedFiles": 2, "mergeable": "MERGEABLE", "mergeStateStatus": "BLOCKED",
            "reviewDecision": "REVIEW_REQUIRED"
        });
        v["baseRef"] = json!({"refUpdateRule": {"requiredApprovingReviewCount": 2,
            "requiresConversationResolution": false,
            "requiredStatusCheckContexts": ["build", "deploy"]}});
        v["latestOpinionatedReviews"] =
            json!({"nodes": [{"state": "APPROVED", "author": {"login": "bob"}}]});
        v["reviewRequests"] = json!({"nodes": [
            {"requestedReviewer": {"__typename": "Team", "name": "web"}},
            {"requestedReviewer": null}]});
        v["comments"] = json!({"totalCount": 1, "nodes": [
            {"author": null, "body": "Nice", "createdAt": "2026-12-02T00:00:00Z"}]});
        let review = |who: &str, day: u8, state: &str| {
            json!({"author": {"login": who}, "body": "",
                "createdAt": format!("2026-12-0{day}T00:00:00Z"), "state": state})
        };
        v["reviews"] = json!({"totalCount": 3, "nodes": [review("bob", 1, "APPROVED"),
            review("bob", 3, "COMMENTED"), review("me", 3, "PENDING")]});
        let hunk = json!({"author": {"login": "bob"}, "body": "Why?",
            "createdAt": "2026-12-01T00:00:00Z", "diffHunk": "@@ -1,9 +1,9 @@\n a\n-b\n+c"});
        v["reviewThreads"] = json!({"totalCount": 120, "nodes": [
            {"path": "a.rs", "line": null, "originalLine": 3, "originalStartLine": 2,
             "diffSide": "RIGHT", "subjectType": "LINE", "isResolved": false,
             "isOutdated": true, "comments": {"totalCount": 1, "nodes": [hunk]}},
            {"path": "b.rs", "line": 1, "subjectType": "FILE", "isResolved": true,
             "comments": {"nodes": []}}]});
        let contexts = json!({"totalCount": 3, "nodes": [
            {"__typename": "CheckRun", "name": "lint", "status": "COMPLETED",
             "conclusion": "SUCCESS", "isRequired": false},
            {"__typename": "CheckRun", "name": "build", "status": "COMPLETED",
             "conclusion": "FAILURE", "isRequired": true,
             "checkSuite": {"workflowRun": {"workflow": {"name": "CI"}}}},
            {"__typename": "StatusContext", "context": "site", "state": "PENDING",
             "targetUrl": "javascript:x"}]});
        v["commits"] = json!({"totalCount": 4, "nodes": [
            {"commit": {"statusCheckRollup": {"contexts": contexts}}}]});
        change(&mut v);
        read_pull(&v, "me".into(), at(), None)
    }

    #[test]
    fn a_pull_request_is_found_by_its_link() {
        for typed in [
            "acme/web#7",
            " https://github.com/acme/web/pull/7 ",
            "github.com/acme/web/pull/7/files?w=1#diff-12",
            "https://www.github.com/acme/web/pull/7#issuecomment-1",
        ] {
            assert_eq!(place(typed), Some(at()), "{typed}");
        }
        assert_eq!(at().to_string(), "acme/web#7");
        for wrong in [
            "",
            "7",
            "acme/web",
            "acme/web#0",
            "acme/..#7",
            "acme/we b#7",
            "https://github.com/acme/web/issues/7",
            "https://example.com/acme/web/pull/7",
            "https://github.com.example.com/acme/web/pull/7",
            "https://github.com@example.com/acme/web/pull/7",
        ] {
            assert_eq!(place(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn reads_what_is_said_and_names_what_is_left_out() {
        let p = sample(|_| {});
        assert_eq!(p.body, "It failed.");
        let said: Vec<_> = p
            .said
            .iter()
            .map(|s| (s.verdict, s.comment.author.as_str()))
            .collect();
        assert_eq!(
            said,
            [(Verdict::Approved, "bob"), (Verdict::Comment, "ghost")]
        );
        assert_eq!(p.waiting, ["web team"]);
        assert_eq!(p.notes.len(), 2, "{:?}", p.notes);
        assert!(p.notes[0].contains("isn't sent"));
        assert!(p.notes[1].contains("first 2 of 120 discussions"));
        let t = &p.threads[0];
        assert_eq!(t.place(), "a.rs, lines 2–3");
        assert!(t.outdated && t.about.last().unwrap().text == "c");
        assert_eq!(p.threads[1].place(), "b.rs");
        assert_eq!(p.open_threads(), 1);
    }

    #[test]
    fn checks_that_need_something_come_first() {
        let p = sample(|_| {});
        let checks: Vec<_> = p
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.went, c.required))
            .collect();
        assert_eq!(
            checks,
            [
                ("build", Went::Failed, true),
                ("deploy", Went::Missing, true),
                ("site", Went::Running, false),
                ("lint", Went::Passed, false),
            ]
        );
        assert_eq!(p.checks[2].url, None);
    }

    #[test]
    fn only_the_newest_run_of_a_check_counts() {
        const CHECKS: &str = "/commits/nodes/0/commit";
        let p = sample(|v| {
            let run = |id: u32, end: &str| {
                json!({"__typename": "CheckRun", "name": "plan", "status": "COMPLETED",
                    "conclusion": end, "checkSuite": {"workflowRun": {"databaseId": id,
                        "event": "push", "workflow": {"name": "Release"}}}})
            };
            let commit = v.pointer_mut(CHECKS).unwrap();
            commit["statusCheckRollup"]["contexts"] = json!({"totalCount": 4, "nodes": [
                run(1, "FAILURE"), run(2, "SUCCESS"), run(2, "CANCELLED"), run(1, "FAILURE")]});
            let suite = |end: &str, runs: u32| {
                json!({"conclusion": end, "checkRuns": {"totalCount": runs},
                    "workflowRun": {"workflow": {"databaseId": 7, "name": "Tests"}}})
            };
            commit["checkSuites"] = json!({"totalCount": 4, "nodes": [
                suite("ACTION_REQUIRED", 0), suite("ACTION_REQUIRED", 0), suite("ACTION_REQUIRED", 1), suite("SUCCESS", 0)]});
            v["baseRef"] = Value::Null;
            v["mergeStateStatus"] = "UNSTABLE".into();
        });
        let said: Vec<_> = p.checks.iter().map(|c| (c.name.as_str(), c.said)).collect();
        // (Two of one run are two checks.)
        assert_eq!(
            said,
            [
                ("plan", "Cancelled"),
                ("Tests", "Needs approval"),
                ("plan", "Passed")
            ]
        );
        assert_eq!(
            p.standing().1,
            "Can be merged, but 1 check failed, 1 check not started"
        );
    }

    #[test]
    fn a_skipped_run_hides_no_failure() {
        let run = |id: u32, workflow: u32, end: &str| {
            json!({"name": "build", "conclusion": end, "checkSuite": {"workflowRun":
                {"databaseId": id, "event": "push", "workflow": {"databaseId": workflow}}}})
        };
        let left = |runs: Value| {
            let runs = json!({"nodes": runs});
            let ends = latest(&runs).into_iter().map(|c| text(&c["conclusion"]));
            ends.collect::<Vec<_>>()
        };
        assert_eq!(
            left(json!([
                run(1, 1, "SUCCESS"),
                run(2, 1, "FAILURE"),
                run(3, 1, "SKIPPED")
            ])),
            ["FAILURE"]
        );
        assert_eq!(
            left(json!([run(1, 1, "SKIPPED"), run(2, 1, "SKIPPED")])),
            ["SKIPPED"]
        );
        // Two workflows may have the same name.
        assert_eq!(
            left(json!([run(1, 1, "FAILURE"), run(2, 2, "SUCCESS")])),
            ["FAILURE", "SUCCESS"]
        );
    }

    #[test]
    fn says_in_a_sentence_if_it_can_be_merged() {
        let standing = |change: fn(&mut Value)| sample(change).standing();
        assert_eq!(
            standing(|_| {}),
            (
                Tone::Bad,
                "Can't merge yet: needs 1 approval, 1 required check failed, \
                 1 required check not started"
                    .into()
            )
        );
        let no_rules = |v: &mut Value| {
            v["baseRef"] = Value::Null;
            v["commits"] = Value::Null;
            v["reviewDecision"] = Value::Null;
        };
        assert_eq!(
            sample(|v| {
                no_rules(v);
                v["mergeStateStatus"] = "CLEAN".into();
            })
            .standing(),
            (Tone::Good, "Ready to merge".into())
        );
        // Nothing to say why: that isn't "ready".
        let (tone, text) = sample(no_rules).standing();
        assert!(tone == Tone::Waiting && text.contains("can't see why"));
        let (tone, text) = sample(|v| {
            no_rules(v);
            v["mergeStateStatus"] = "UNKNOWN".into();
        })
        .standing();
        assert!(tone == Tone::Waiting && text.contains("still working"));
        assert_eq!(
            standing(|v| {
                v["mergeStateStatus"] = "UNSTABLE".into();
                v["baseRef"] = Value::Null;
            }),
            (
                Tone::Waiting,
                "Can be merged, but 1 check failed, 1 check still running".into()
            )
        );
        let (tone, text) = standing(|v| {
            v["mergeable"] = "CONFLICTING".into();
            v["mergeStateStatus"] = "DIRTY".into();
            v["isDraft"] = true.into();
        });
        assert_eq!(tone, Tone::Bad);
        assert!(text.starts_with("Can't merge yet: it is a draft, it conflicts with main,"));
        // A draft GitHub calls clean is still a draft.
        let (_, text) = sample(|v| {
            no_rules(v);
            v["mergeStateStatus"] = "CLEAN".into();
            v["isDraft"] = true.into();
        })
        .standing();
        assert_eq!(text, "Can't merge yet: it is a draft");
        assert_eq!(
            standing(|v| v["state"] = "MERGED".into()),
            (Tone::Over, "Merged".into())
        );
    }

    #[test]
    fn files_say_what_github_left_out() {
        let f = file(
            &json!({"filename": "src/New.rs", "previous_filename": "src/Old.rs",
            "status": "renamed", "additions": 1, "deletions": 1, "sha": "aa",
            "patch": "@@ -1 +1 @@\n-Foo\n+Bar"}),
        )
        .unwrap();
        assert_eq!(f.change, Change::Renamed);
        assert!(f.whole && f.lines.as_ref().unwrap().len() == 3);
        assert!(f.matches("bar") && f.matches("old.rs") && !f.matches("baz"));
        assert!(!f.submodule());
        let sub = file(&json!({"filename": "lib", "status": "modified",
            "patch": "@@ -1 +1 @@\n-Subproject commit aa\n+Subproject commit bb"}));
        assert!(sub.unwrap().submodule());
        let mut files = [
            f,
            file(&json!({"filename": "big.txt", "status": "modified", "changes": 9000})).unwrap(),
        ];
        assert_eq!((&files[1].lines, files[1].whole), (&None, false));
        tick(
            &mut files,
            &json!({"nodes": [{"path": "src/New.rs", "viewerViewedState": "VIEWED"},
                {"path": "big.txt", "viewerViewedState": "DISMISSED"}]}),
        );
        assert_eq!((files[0].read, files[1].read), (Some(true), Some(false)));
        assert_eq!((files[0].stale, files[1].stale), (false, true));
    }

    /// Run by hand, with the pull requests to read in `THUMBI_PULLS`
    /// ("owner/repo#1 owner/repo#2").
    #[test]
    #[ignore = "reads GitHub"]
    fn real_ones_add_up_to_githubs_totals() {
        let source = Source {
            workspace: Default::default(),
            profile: String::new(),
        };
        for at in std::env::var("THUMBI_PULLS").unwrap().split_whitespace() {
            let p = pull(&source, &place(at).unwrap()).unwrap();
            let found = files(&source, &p).unwrap().expect("no new commits");
            println!("{at}: {:?} {:?}", p.standing(), p.notes);
            assert_eq!(found.files.len() as u64, p.files, "{at}");
            let sum = |of: fn(&File) -> u64| found.files.iter().map(of).sum::<u64>();
            assert_eq!((sum(|f| f.added), sum(|f| f.removed)), (p.added, p.removed));
            for f in &found.files {
                let Some(lines) = &f.lines else {
                    let whole = whole_file(&source, &p.place, f).map(|t| t.lines().count());
                    println!("  left out: {} {:?} {whole:?}", f.path, f.change);
                    continue;
                };
                let count = |kind| lines.iter().filter(|l| l.kind == kind).count() as u64;
                assert!(f.whole, "{}", f.path);
                assert_eq!(
                    (count(patch::Kind::Added), count(patch::Kind::Removed)),
                    (f.added, f.removed),
                    "{}",
                    f.path
                );
            }
            // The changes fit the file they are of.
            let modified = found.files.iter().filter(|f| f.change == Change::Modified);
            for f in modified
                .filter(|f| f.lines.is_some() && !f.submodule())
                .take(3)
            {
                let whole = whole_file(&source, &p.place, f).unwrap();
                assert!(patch::within(f.lines.as_ref().unwrap(), &whole).is_some());
            }
        }
    }

    #[test]
    fn opens_only_text() {
        let blob = |bytes: &[u8]| {
            let mut packed = base64::engine::general_purpose::STANDARD.encode(bytes);
            packed.insert(2, '\n');
            read_blob(&json!({"size": bytes.len(), "content": packed}))
        };
        assert_eq!(blob("héllo\n".as_bytes()).unwrap(), "héllo\n");
        assert!(blob(&[0, 1, 2]).is_err() && blob(&[0xff, 0xfe]).is_err());
        assert!(read_blob(&json!({"size": 6_000_000, "content": ""})).is_err());
        assert!(read_blob(&json!({})).is_err());
    }
}
