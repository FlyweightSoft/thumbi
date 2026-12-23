//! Make a pull request of a branch that is pushed.

use super::{Gh, Problem, Source, missing, nodes};

/// What the pull request is to be.
#[derive(Clone, Debug)]
pub struct Ask {
    /// "owner/name".
    pub repo: String,
    pub branch: String,
    pub base: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
}

/// Made, or there was one already for the branch: its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    New(u32),
    There(u32),
}

const FIND: &str = "query($owner:String!,$name:String!,$branch:String!){
repository(owner:$owner,name:$name){id
pullRequests(headRefName:$branch,states:OPEN,first:1){nodes{number}}}}";

const CREATE: &str =
    "mutation($repo:ID!,$base:String!,$head:String!,$title:String!,$body:String!,$draft:Boolean!){
made:createPullRequest(input:{repositoryId:$repo,baseRefName:$base,headRefName:$head,
title:$title,body:$body,draft:$draft}){pullRequest{number}}}";

/// Make it, unless the branch has an open one already.
pub fn create(source: &Source, ask: &Ask) -> Result<Made, Problem> {
    let gh = Gh::new(source)?;
    let (owner, name) = ask.repo.split_once('/').unwrap_or((&ask.repo, ""));
    let (found, refused) = gh.ask(
        FIND,
        &[("owner", owner), ("name", name), ("branch", &ask.branch)],
        &[],
    )?;
    let repo = &found["repository"];
    let Some(id) = repo["id"].as_str() else {
        return Err(missing(
            refused,
            format!("{} can't be seen with this login.", ask.repo),
        ));
    };
    if let Some(n) = nodes(&repo["pullRequests"]).find_map(|p| p["number"].as_u64()) {
        return Ok(Made::There(n as u32));
    }
    let (made, refused) = gh.ask_raw(
        CREATE,
        serde_json::json!({
            "repo": id,
            "base": ask.base,
            "head": ask.branch,
            "title": ask.title,
            "body": ask.body,
            "draft": ask.draft,
        }),
    )?;
    match made["made"]["pullRequest"]["number"].as_u64() {
        Some(n) => Ok(Made::New(n as u32)),
        None => Err(missing(refused, "GitHub didn't make it.".into())),
    }
}

/// A branch's pull request that was merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    pub number: u32,
    /// The branch's last commit that was in it.
    pub head: String,
    /// The branch it went into.
    pub base: String,
}

const FIND_MERGED: &str = "query($owner:String!,$name:String!,$branch:String!){
repository(owner:$owner,name:$name){
merged:pullRequests(headRefName:$branch,states:MERGED,first:5,
orderBy:{field:CREATED_AT,direction:DESC}){
nodes{number headRefOid baseRefName isCrossRepository}}}}";

/// The newest merged pull request of a repository's own branch.
pub fn merged(source: &Source, repo: &str, branch: &str) -> Result<Option<Merged>, Problem> {
    let gh = Gh::new(source)?;
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    let (found, _) = gh.ask(
        FIND_MERGED,
        &[("owner", owner), ("name", name), ("branch", branch)],
        &[],
    )?;
    Ok(read_merged(&found))
}

/// (A fork's branch may have the same name: that isn't this one.)
fn read_merged(found: &serde_json::Value) -> Option<Merged> {
    let text = |v: &serde_json::Value| v.as_str().map(String::from);
    nodes(&found["repository"]["merged"])
        .filter(|p| p["isCrossRepository"] == false)
        .find_map(|p| {
            Some(Merged {
                number: p["number"].as_u64()? as u32,
                head: text(&p["headRefOid"])?,
                base: text(&p["baseRefName"])?,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_forks_branch_is_not_this_one() {
        let pull = |n: u32, fork: bool| {
            serde_json::json!({"number": n, "headRefOid": "abc", "baseRefName": "main",
                "isCrossRepository": fork})
        };
        let of = |all: Vec<serde_json::Value>| {
            read_merged(&serde_json::json!({"repository": {"merged": {"nodes": all}}}))
        };
        assert_eq!(of(vec![pull(9, true), pull(7, false)]).unwrap().number, 7);
        assert_eq!(of(vec![pull(9, true)]), None);
        assert_eq!(read_merged(&serde_json::json!({"repository": null})), None);
    }
}
