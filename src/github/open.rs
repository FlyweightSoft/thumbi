//! A workspace's open pull requests: those of its repositories, read with
//! one search of GitHub. Like all of [`super`], this only reads.

use std::path::Path;

use serde_json::Value;

use super::{Gh, Label, Problem, Source, nodes, text, web};

/// Repositories asked about in one search (GitHub's search takes no more
/// than five ORs, and a short query).
const BATCH: usize = 5;
/// The most pull requests one search gives.
const MOST: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    /// Who is signed in.
    pub login: String,
    pub pulls: Vec<Item>,
    /// Repositories that this login can't see, or that are gone.
    pub unseen: Vec<String>,
    /// Some repository has more open pull requests than were read.
    pub more: bool,
}

impl Open {
    /// What the pull requests need the login to do, one need each.
    pub fn needs(&self) -> Vec<Need> {
        self.pulls
            .iter()
            .filter_map(|p| p.need(&self.login))
            .collect()
    }
}

/// What a pull request waits for you to do. Only one, the first that
/// stands in its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Need {
    /// Someone asked you to review it.
    Review,
    /// Yours conflicts with its base.
    Conflicts,
    /// Yours has failing checks.
    Failing,
    /// Changes were asked for on yours.
    Changes,
    /// Yours is approved, or needs nobody's review, and its checks passed:
    /// only merging is left.
    Merge,
}

impl Need {
    /// All of them, the most pressing first.
    pub const ALL: [Need; 5] = [
        Need::Review,
        Need::Conflicts,
        Need::Failing,
        Need::Changes,
        Need::Merge,
    ];

    /// What to do, as a button would say it.
    pub fn action(self) -> &'static str {
        match self {
            Need::Review => "Review it",
            Need::Conflicts => "Fix conflicts",
            Need::Failing => "Fix failing checks",
            Need::Changes => "Answer requested changes",
            Need::Merge => "Ready to merge",
        }
    }

    /// The same, said of a pull request: "acme/web #41 needs your review".
    pub fn told(self) -> &'static str {
        match self {
            Need::Review => "needs your review",
            Need::Conflicts => "has conflicts to fix",
            Need::Failing => "has failing checks",
            Need::Changes => "has changes requested",
            Need::Merge => "is ready to merge",
        }
    }

    /// The same, for a count: "2 to review".
    pub fn counted(self, n: usize) -> String {
        let what = match self {
            Need::Review => "to review",
            Need::Conflicts => "with conflicts",
            Need::Failing => "with failing checks",
            Need::Changes => "with changes requested",
            Need::Merge => "ready to merge",
        };
        format!("{n} {what}")
    }
}

/// How far its checks are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checks {
    Passed,
    Failed,
    Running,
}

/// What its reviews decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    Approved,
    Changes,
    Required,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// "owner/name".
    pub repo: String,
    pub number: u32,
    pub title: String,
    pub url: Option<String>,
    pub draft: bool,
    pub author: String,
    pub updated: String,
    /// "main ← fix".
    pub branch: String,
    pub review: Option<Review>,
    pub checks: Option<Checks>,
    /// GitHub can't merge it into its base as it is.
    pub conflicts: bool,
    pub comments: u64,
    pub labels: Vec<Label>,
    pub people: Vec<String>,
    /// Who is asked to review it (people and teams).
    pub reviewers: Vec<String>,
    pub added: u64,
    pub removed: u64,
    /// When it was opened.
    pub created: String,
    /// Who was asked for a review, and when; the latest last.
    pub asked: Vec<(String, String)>,
    /// The issues that merging it closes ("owner/name#12").
    pub closes: Vec<String>,
}

impl Item {
    /// When `login` was last asked to review it, or else when it was
    /// opened (a team asked, or the asking is too far back to see).
    pub fn asked_at(&self, login: &str) -> &str {
        let of = self.asked.iter().rev().find(|(who, _)| who == login);
        of.map_or(&self.created, |(_, when)| when)
    }

    /// Every word is found in it ("#12" finds its number).
    pub fn matches(&self, words: &str) -> bool {
        let mut hay = vec![
            self.title.clone(),
            self.repo.clone(),
            format!("#{}", self.number),
            format!("@{}", self.author),
            self.branch.clone(),
        ];
        hay.extend(self.labels.iter().map(|l| l.name.clone()));
        let hay = hay.join("\n").to_lowercase();
        words.split_whitespace().all(|word| hay.contains(word))
    }

    /// `login` is asked to review it.
    pub fn asks(&self, login: &str) -> bool {
        self.reviewers.iter().any(|r| r == login)
    }

    /// The branch it is of.
    pub fn head(&self) -> &str {
        self.branch.rsplit(" ← ").next().unwrap_or(&self.branch)
    }

    /// `login` opened it or is assigned to it.
    pub fn is_of(&self, login: &str) -> bool {
        self.author == login || self.people.iter().any(|p| p == login)
    }

    /// What it waits for `login` to do, if anything. A draft is still
    /// being written: nothing is asked of anyone yet.
    pub fn need(&self, login: &str) -> Option<Need> {
        if self.draft || login.is_empty() {
            return None;
        }
        if self.asks(login) {
            return Some(Need::Review);
        }
        if !self.is_of(login) {
            return None;
        }
        if self.conflicts {
            Some(Need::Conflicts)
        } else if self.checks == Some(Checks::Failed) {
            Some(Need::Failing)
        } else if self.review == Some(Review::Changes) {
            Some(Need::Changes)
        } else if self.checks != Some(Checks::Running)
            && (self.review == Some(Review::Approved) || self.needs_nobody(login))
        {
            Some(Need::Merge)
        } else {
            None
        }
    }

    /// `login`'s own, with no review required or asked for (working alone,
    /// nobody else is coming).
    fn needs_nobody(&self, login: &str) -> bool {
        self.author == login && self.review.is_none() && self.reviewers.is_empty()
    }

    /// It can be merged only for want of anything to wait for: no review,
    /// and no checks (or none yet).
    pub fn waited_for_nothing(&self) -> bool {
        self.review.is_none() && self.checks.is_none()
    }

    /// What it waits for from others, in a few words.
    pub fn waits_for(&self) -> &'static str {
        if self.checks == Some(Checks::Running) {
            "Checks running"
        } else {
            match self.review {
                Some(Review::Required) | None => "Waiting for review",
                Some(Review::Changes) => "Changes requested",
                Some(Review::Approved) => "Approved",
            }
        }
    }
}

/// "owner/name" from what names a repository on github.com: that, its
/// address, or a remote's (`git@github.com:owner/name.git`).
pub fn repo_of(text: &str) -> Option<String> {
    let text = text.trim();
    let path = match [
        "https://github.com/",
        "http://github.com/",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|start| text.strip_prefix(start))
    {
        Some(rest) => rest,
        None => match text.strip_prefix("git@github.com:") {
            Some(rest) => rest,
            None if text.contains("://") || text.contains('@') => return None,
            None => text.strip_prefix("github.com/").unwrap_or(text),
        },
    };
    let path = path.split(['?', '#']).next()?;
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let fine = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    // ("owner/name/pull/12" is still the repository; a third part of a
    // bare name is not.)
    let more = parts.next();
    let address = path != text || text.starts_with("github.com/");
    (fine(owner) && fine(name) && (more.is_none() || address)).then(|| format!("{owner}/{name}"))
}

/// The GitHub repositories a folder's git remotes point at.
pub fn remotes(folder: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, repo) in named_remotes(folder) {
        if !out.contains(&repo) {
            out.push(repo);
        }
    }
    out
}

/// A folder's git remotes that point at GitHub: each remote's name and
/// its repository, in the order its settings give them.
pub fn named_remotes(folder: &Path) -> Vec<(String, String)> {
    let git = folder.join(".git");
    // A worktree's `.git` is a file that says where its repository is.
    let config = match std::fs::read_to_string(&git) {
        Ok(file) => {
            let Some(dir) = file.trim().strip_prefix("gitdir:").map(str::trim) else {
                return Vec::new();
            };
            let dir = folder.join(dir);
            let common = std::fs::read_to_string(dir.join("commondir"))
                .map(|c| dir.join(c.trim()))
                .unwrap_or(dir);
            common.join("config")
        }
        Err(_) => git.join("config"),
    };
    let Ok(config) = std::fs::read_to_string(config) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let mut remote: Option<String> = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            // `[remote "origin"]`
            remote = line
                .strip_prefix("[remote")
                .and_then(|rest| rest.trim().strip_prefix('"'))
                .and_then(|rest| rest.strip_suffix("\"]"))
                .map(String::from);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if let Some(name) = &remote
            && key.trim() == "url"
            && let Some(repo) = repo_of(value)
            && !out.iter().any(|(n, _)| n == name)
        {
            out.push((name.clone(), repo));
        }
    }
    out
}

/// The open pull requests of these repositories, the last updated first.
pub fn open(source: &Source, repos: &[String]) -> Result<Open, Problem> {
    let gh = Gh::new(source)?;
    let mut out = Open {
        login: String::new(),
        pulls: Vec::new(),
        unseen: Vec::new(),
        more: false,
    };
    for batch in repos.chunks(BATCH) {
        let (query, given) = question(batch);
        let texts: Vec<(&str, &str)> = given
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let (data, _) = gh.ask(&query, &texts, &[])?;
        read_batch(&data, batch, &mut out);
    }
    out.pulls.sort_by(|a, b| b.updated.cmp(&a.updated));
    Ok(out)
}

/// Where these pull requests are: "OPEN", "MERGED" or "CLOSED", by
/// ("owner/name", number); one GitHub can't find is left out.
pub fn states(
    source: &Source,
    pulls: &[(String, u32)],
) -> Result<std::collections::HashMap<(String, u32), String>, Problem> {
    let gh = Gh::new(source)?;
    let mut out = std::collections::HashMap::new();
    for batch in pulls.chunks(20) {
        let (mut vars, mut asks) = (Vec::new(), String::new());
        let mut texts: Vec<(String, String)> = Vec::new();
        let mut numbers: Vec<(String, u32)> = Vec::new();
        for (ix, (repo, number)) in batch.iter().enumerate() {
            let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
            texts.push((format!("o{ix}"), owner.to_string()));
            texts.push((format!("n{ix}"), name.to_string()));
            numbers.push((format!("p{ix}"), *number));
            vars.push(format!("$o{ix}:String!,$n{ix}:String!,$p{ix}:Int!"));
            asks.push_str(&format!(
                " r{ix}:repository(owner:$o{ix},name:$n{ix}){{pullRequest(number:$p{ix}){{state}}}}"
            ));
        }
        let query = format!("query({}){{{asks}}}", vars.join(","));
        let texts: Vec<(&str, &str)> = texts
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let numbers: Vec<(&str, u32)> = numbers.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let (data, _) = gh.ask(&query, &texts, &numbers)?;
        for (ix, pull) in batch.iter().enumerate() {
            let state = text(&data[format!("r{ix}")]["pullRequest"]["state"]);
            if !state.is_empty() {
                out.insert(pull.clone(), state);
            }
        }
    }
    Ok(out)
}

/// One search for these repositories, and whether each is there.
fn question(batch: &[String]) -> (String, Vec<(String, String)>) {
    let repos: Vec<String> = batch.iter().map(|r| format!("repo:{r}")).collect();
    let mut given = vec![(
        "q".to_string(),
        format!(
            "is:pr is:open archived:false sort:updated-desc {}",
            repos.join(" ")
        ),
    )];
    let mut vars = vec!["$q:String!".to_string()];
    let mut asks = String::new();
    for (ix, repo) in batch.iter().enumerate() {
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        given.push((format!("o{ix}"), owner.to_string()));
        given.push((format!("n{ix}"), name.to_string()));
        vars.push(format!("$o{ix}:String!,$n{ix}:String!"));
        asks.push_str(&format!(
            " r{ix}:repository(owner:$o{ix},name:$n{ix}){{nameWithOwner}}"
        ));
    }
    let query = format!(
        "query({}){{viewer{{login}}{asks}
 search(query:$q,type:ISSUE,first:{MOST}){{issueCount nodes{{... on PullRequest{{
  number title url isDraft createdAt updatedAt author{{login}} repository{{nameWithOwner}}
  baseRefName headRefName reviewDecision mergeable additions deletions comments{{totalCount}}
  labels(first:10){{nodes{{name color}}}} assignees(first:5){{nodes{{login}}}}
  reviewRequests(first:10){{nodes{{requestedReviewer{{... on User{{login}} ... on Team{{name}}}}}}}}
  closingIssuesReferences(first:5){{nodes{{number repository{{nameWithOwner}}}}}}
  timelineItems(last:10,itemTypes:[REVIEW_REQUESTED_EVENT]){{nodes{{... on ReviewRequestedEvent{{
   createdAt requestedReviewer{{... on User{{login}}}}}}}}}}
  commits(last:1){{nodes{{commit{{statusCheckRollup{{state}}}}}}}}}}}}}}}}",
        vars.join(",")
    );
    (query, given)
}

fn read_batch(data: &Value, batch: &[String], out: &mut Open) {
    if out.login.is_empty() {
        out.login = text(&data["viewer"]["login"]);
    }
    for (ix, repo) in batch.iter().enumerate() {
        if data[format!("r{ix}")].is_null() {
            out.unseen.push(repo.clone());
        }
    }
    let search = &data["search"];
    let pulls: Vec<Item> = nodes(search).filter_map(item).collect();
    if search["issueCount"].as_u64().unwrap_or(0) > pulls.len() as u64 {
        out.more = true;
    }
    out.pulls.extend(pulls);
}

fn item(v: &Value) -> Option<Item> {
    let checks = nodes(&v["commits"])
        .next()
        .and_then(|c| c["commit"]["statusCheckRollup"]["state"].as_str())
        .map(|s| match s {
            "SUCCESS" => Checks::Passed,
            "FAILURE" | "ERROR" => Checks::Failed,
            _ => Checks::Running,
        });
    Some(Item {
        repo: text(&v["repository"]["nameWithOwner"]),
        number: v["number"].as_u64()?.try_into().ok()?,
        title: text(&v["title"]),
        url: web(&v["url"]),
        draft: v["isDraft"] == true,
        // (A deleted account's pull requests have no author.)
        author: v["author"]["login"].as_str().unwrap_or("ghost").to_string(),
        updated: text(&v["updatedAt"]),
        branch: format!("{} ← {}", text(&v["baseRefName"]), text(&v["headRefName"])),
        review: match v["reviewDecision"].as_str() {
            Some("APPROVED") => Some(Review::Approved),
            Some("CHANGES_REQUESTED") => Some(Review::Changes),
            Some("REVIEW_REQUIRED") => Some(Review::Required),
            _ => None,
        },
        checks,
        conflicts: v["mergeable"] == "CONFLICTING",
        comments: v["comments"]["totalCount"].as_u64().unwrap_or(0),
        labels: nodes(&v["labels"])
            .map(|l| Label {
                name: text(&l["name"]),
                color: l["color"]
                    .as_str()
                    .and_then(|c| u32::from_str_radix(c, 16).ok())
                    .unwrap_or(0x8e8e93),
            })
            .collect(),
        people: nodes(&v["assignees"]).map(|p| text(&p["login"])).collect(),
        reviewers: nodes(&v["reviewRequests"])
            .filter_map(|r| {
                let who = &r["requestedReviewer"];
                who["login"]
                    .as_str()
                    .or(who["name"].as_str())
                    .map(String::from)
            })
            .collect(),
        added: v["additions"].as_u64().unwrap_or(0),
        removed: v["deletions"].as_u64().unwrap_or(0),
        created: text(&v["createdAt"]),
        asked: nodes(&v["timelineItems"])
            .filter_map(|e| {
                let who = e["requestedReviewer"]["login"].as_str()?;
                Some((who.to_string(), text(&e["createdAt"])))
            })
            .collect(),
        closes: nodes(&v["closingIssuesReferences"])
            .filter_map(|i| {
                let repo = i["repository"]["nameWithOwner"].as_str()?;
                Some(format!("{repo}#{}", i["number"].as_u64()?))
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Run by hand, with the repositories to read in `THUMBI_REPOS`
    /// ("owner/repo owner/repo").
    #[test]
    #[ignore = "reads GitHub"]
    fn reads_real_ones() {
        let source = Source {
            workspace: Default::default(),
            profile: String::new(),
        };
        let repos: Vec<String> = std::env::var("THUMBI_REPOS")
            .unwrap()
            .split_whitespace()
            .map(String::from)
            .collect();
        let found = open(&source, &repos).unwrap();
        println!(
            "as {}: {} open, unseen {:?}, more {}",
            found.login,
            found.pulls.len(),
            found.unseen,
            found.more
        );
        for p in found.pulls.iter().take(5) {
            println!(
                "{} #{} {:?} {:?} {}",
                p.repo, p.number, p.review, p.checks, p.title
            );
        }
        assert!(!found.login.is_empty());
    }

    #[test]
    fn a_repository_is_found_by_its_name_or_any_address() {
        let found = |t: &str| repo_of(t);
        let acme = Some("acme/web".to_string());
        for t in [
            "acme/web",
            " acme/web.git ",
            "https://github.com/acme/web",
            "https://github.com/acme/web.git",
            "https://github.com/acme/web/pull/12",
            "github.com/acme/web?tab=x",
            "git@github.com:acme/web.git",
            "ssh://git@github.com/acme/web.git",
        ] {
            assert_eq!(found(t), acme, "{t}");
        }
        for wrong in [
            "",
            "acme",
            "acme/web/extra",
            "https://gitlab.com/acme/web",
            "git@gitlab.com:acme/web.git",
            "acme/../x",
            "a b/c",
        ] {
            assert_eq!(found(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn remotes_are_read_from_the_folders_git() {
        let dir = std::env::temp_dir().join(format!("thumbi-remotes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("main/.git")).unwrap();
        std::fs::write(
            dir.join("main/.git/config"),
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:acme/web.git\n\
             [remote \"up\"]\n\turl = https://github.com/acme/web\n\
             [remote \"other\"]\n\turl = https://gitlab.com/x/y\n\
             [remote \"fork\"]\n\turl = https://github.com/me/web.git\n",
        )
        .unwrap();
        assert_eq!(remotes(&dir.join("main")), ["acme/web", "me/web"]);
        assert_eq!(
            named_remotes(&dir.join("main")),
            [
                ("origin".to_string(), "acme/web".to_string()),
                ("up".to_string(), "acme/web".to_string()),
                ("fork".to_string(), "me/web".to_string()),
            ]
        );
        // A worktree finds its repository's settings.
        std::fs::create_dir_all(dir.join("main/.git/worktrees/wt")).unwrap();
        std::fs::write(dir.join("main/.git/worktrees/wt/commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(dir.join("wt")).unwrap();
        std::fs::write(dir.join("wt/.git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        assert_eq!(remotes(&dir.join("wt")), ["acme/web", "me/web"]);
        assert!(remotes(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn says_what_waits_for_you_first() {
        let item = |f: &dyn Fn(&mut Item)| {
            let mut it = Item {
                repo: "acme/web".into(),
                number: 1,
                title: "T".into(),
                url: None,
                draft: false,
                author: "me".into(),
                updated: String::new(),
                branch: String::new(),
                review: Some(Review::Required),
                checks: Some(Checks::Passed),
                conflicts: false,
                comments: 0,
                labels: Vec::new(),
                people: Vec::new(),
                reviewers: Vec::new(),
                added: 0,
                removed: 0,
                created: String::new(),
                asked: Vec::new(),
                closes: Vec::new(),
            };
            f(&mut it);
            it
        };
        // Mine, waiting for a review: nothing for me to do.
        let waiting = item(&|_| {});
        assert_eq!(waiting.need("me"), None);
        assert_eq!(waiting.waits_for(), "Waiting for review");
        // Conflicts come before failing checks and asked-for changes.
        let all = item(&|i| {
            i.conflicts = true;
            i.checks = Some(Checks::Failed);
            i.review = Some(Review::Changes);
        });
        assert_eq!(all.need("me"), Some(Need::Conflicts));
        let failing = item(&|i| {
            i.checks = Some(Checks::Failed);
            i.review = Some(Review::Changes);
        });
        assert_eq!(failing.need("me"), Some(Need::Failing));
        let approved = item(&|i| i.review = Some(Review::Approved));
        assert_eq!(approved.need("me"), Some(Need::Merge));
        let running = item(&|i| {
            i.review = Some(Review::Approved);
            i.checks = Some(Checks::Running);
        });
        assert_eq!(running.need("me"), None);
        assert_eq!(running.waits_for(), "Checks running");
        // Working alone, nobody's review is waited for: only the checks.
        let alone = |checks| {
            item(&|i| {
                i.review = None;
                i.checks = checks;
            })
        };
        assert_eq!(alone(None).need("me"), Some(Need::Merge));
        assert_eq!(alone(Some(Checks::Passed)).need("me"), Some(Need::Merge));
        assert_eq!(alone(Some(Checks::Running)).need("me"), None);
        assert_eq!(alone(Some(Checks::Failed)).need("me"), Some(Need::Failing));
        // One I asked for is, though not required; and another's isn't mine
        // to merge for being assigned to me.
        let mut asked = alone(None);
        asked.reviewers = vec!["you".into()];
        assert_eq!(asked.need("me"), None);
        let mut theirs = alone(None);
        theirs.author = "bob".into();
        theirs.people = vec!["me".into()];
        assert_eq!(theirs.need("me"), None);
        // Someone else's: only a review asked of me is mine to do.
        assert_eq!(all.need("you"), None);
        let asked = item(&|i| i.reviewers = vec!["you".into()]);
        assert_eq!(asked.need("you"), Some(Need::Review));
        // Assigned to me counts as mine.
        let assigned = item(&|i| {
            i.author = "bob".into();
            i.people = vec!["me".into()];
            i.conflicts = true;
        });
        assert_eq!(assigned.need("me"), Some(Need::Conflicts));
        // A draft asks nothing yet.
        let draft = item(&|i| {
            i.draft = true;
            i.conflicts = true;
        });
        assert_eq!(draft.need("me"), None);
        assert_eq!(Need::Review.counted(2), "2 to review");
    }

    #[test]
    fn one_search_asks_about_each_repository() {
        let repos = ["acme/web".to_string(), "acme/api".to_string()];
        let (query, given) = question(&repos);
        assert!(query.contains("r1:repository(owner:$o1,name:$n1)"));
        assert_eq!(
            given[0].1,
            "is:pr is:open archived:false sort:updated-desc repo:acme/web repo:acme/api"
        );
        assert!(given.contains(&("n1".into(), "api".into())));
    }

    #[test]
    fn says_what_each_pull_request_waits_for() {
        let data = json!({"viewer": {"login": "ann"}, "r0": {"nameWithOwner": "acme/web"},
        "r1": null,
        "search": {"issueCount": 3, "nodes": [
            {"number": 12, "title": "Fix login", "url": "https://github.com/acme/web/pull/12",
             "isDraft": false, "updatedAt": "2026-12-20T00:00:00Z", "author": {"login": "bob"},
             "createdAt": "2026-12-01T00:00:00Z",
             "timelineItems": {"nodes": [
                 {"createdAt": "2026-12-02T00:00:00Z", "requestedReviewer": {"login": "ann"}},
                 {"createdAt": "2026-12-03T00:00:00Z", "requestedReviewer": {"name": "core"}},
                 {"createdAt": "2026-12-04T00:00:00Z", "requestedReviewer": {"login": "ann"}}]},
             "repository": {"nameWithOwner": "acme/web"}, "baseRefName": "main",
             "headRefName": "fix", "reviewDecision": "CHANGES_REQUESTED", "additions": 4,
             "mergeable": "CONFLICTING",
             "deletions": 1, "comments": {"totalCount": 2},
             "labels": {"nodes": [{"name": "bug", "color": "d73a4a"}]},
             "assignees": {"nodes": [{"login": "cara"}]},
             "reviewRequests": {"nodes": [{"requestedReviewer": {"login": "ann"}},
                 {"requestedReviewer": {"name": "core"}}]},
             "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]}},
            {"number": 13, "title": "Draft", "isDraft": true, "author": null,
             "url": "javascript:x", "repository": {"nameWithOwner": "acme/web"}},
            {}
        ]}});
        let mut out = Open {
            login: String::new(),
            pulls: Vec::new(),
            unseen: Vec::new(),
            more: false,
        };
        read_batch(&data, &["acme/web".into(), "acme/gone".into()], &mut out);
        assert_eq!(out.login, "ann");
        assert_eq!(out.unseen, ["acme/gone"]);
        assert!(out.more);
        let (a, b) = (&out.pulls[0], &out.pulls[1]);
        assert_eq!(a.branch, "main ← fix");
        assert_eq!(
            (a.review, a.checks),
            (Some(Review::Changes), Some(Checks::Failed))
        );
        assert_eq!(a.reviewers, ["ann", "core"]);
        assert!(a.asks("ann") && !a.asks("bob"));
        // (Asked twice: the latest counts. A team's asking, when it was opened.)
        assert_eq!(a.asked_at("ann"), "2026-12-04T00:00:00Z");
        assert_eq!(a.asked_at("core"), "2026-12-01T00:00:00Z");
        assert!(a.is_of("bob") && a.is_of("cara") && !a.is_of("ann"));
        assert!(a.matches("#12 bug") && a.matches("@bob fix") && !a.matches("draft"));
        assert!(b.draft && b.url.is_none() && b.author == "ghost");
        // (#12 asks ann to review it; for bob, its author, it conflicts.)
        assert_eq!(out.needs(), [Need::Review]);
        out.login = "bob".into();
        assert_eq!(out.needs(), [Need::Conflicts]);
        // The draft asks nothing of anyone.
        assert_eq!(out.pulls[1].need("ghost"), None);
        assert_eq!((b.review, b.checks), (None, None));
    }
}
