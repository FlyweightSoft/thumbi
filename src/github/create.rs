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
