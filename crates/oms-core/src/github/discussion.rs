//! Review messages are keyed by GitHub's ID and the revision actually read.
//! Only fingerprints are durable. The text of a comment is never an instruction.
use super::{Here, Pull, graphql, incomplete, rows, words};
use crate::{
    cache, scrub,
    store::Store,
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, time::Duration};

const COMMENT: usize = 600;
const PAGES: usize = 20;
pub(super) const SAID: &str = "fragment said on Comment{body authorAssociation author{__typename login} updatedAt ...on Node{id}}";

#[derive(Default, Serialize, Deserialize)]
struct Told {
    stamp: String,
    ids: BTreeSet<String>,
}

fn told(store: &Store, pull: &Pull) -> Result<Option<Told>> {
    let Some(data) = store.recall("told", &[&pull.url]) else {
        return Ok(None);
    };
    if !data.starts_with('{') {
        // A timestamp alone cannot distinguish a simultaneous comment or an edit.
        return Ok(Some(Told::default()));
    }
    serde_json::from_str(&data).map(Some).map_err(|e| {
        Failure::new(
            FailureKind::MalformedOutput,
            format!("review receipts: {e}"),
        )
    })
}

impl Told {
    fn save(&self, store: &Store, pull: &Pull) -> Result<()> {
        let data = serde_json::to_string(self).map_err(|e| Failure::invalid(e.to_string()))?;
        store.remember("told", &[&pull.url], &data)
    }
}

/// Existing closed conversations precede the first watch. Start a receipt even
/// before reporting a failing check, so new comments meanwhile cannot be lost.
pub async fn begin_watch(store: &Store, here: &Here, pull: &Pull) -> Result<()> {
    if pull.unresolved == 0
        && pull.review.as_deref() != Some("changes_requested")
        && told(store, pull)?.is_none()
    {
        if pull.remarked_at.is_some() {
            feedback(here, pull, Some(store)).await?;
        } else {
            Told {
                stamp: pull.stamp.clone(),
                ..Default::default()
            }
            .save(store, pull)?;
        }
    }
    Ok(())
}

/// On a large PR an edit to an old comment might leave the last page alone.
pub fn changed(store: &Store, pull: &Pull) -> Result<bool> {
    Ok(pull.stamp.is_empty() || told(store, pull)?.is_none_or(|old| old.stamp != pull.stamp))
}

pub struct Remark {
    pub author: String,
    pub role: String,
    pub text: String,
    pub at: String,
}

#[derive(Default)]
pub struct Discussion {
    pub remarks: Vec<Remark>,
    pub more_threads: usize,
}

/// Without a store this is a one-time look and does not consume anything.
pub async fn feedback(here: &Here, pull: &Pull, store: Option<&Store>) -> Result<Discussion> {
    tokio::time::timeout(Duration::from_secs(55), read(here, pull, store))
        .await
        .map_err(|_| incomplete("comments timed out"))?
}

fn clean(value: &str, multiline: bool) -> String {
    let visible = scrub::visible(value, multiline);
    scrub::head(&scrub::redact(&visible), COMMENT).to_string()
}

async fn read(here: &Here, pull: &Pull, store: Option<&Store>) -> Result<Discussion> {
    let reply = super::remarks(here, pull).await?;
    let me = words(&reply, "/data/viewer/login").ok_or_else(|| incomplete("missing viewer"))?;
    let mut next = Told {
        stamp: pull.stamp.clone(),
        ..Default::default()
    };
    let mut notes = Vec::new();
    let mut note = |row: &Value, at: String, topic: &str| {
        let author = words(row, "/author/login").unwrap_or("unknown");
        if author == me {
            return;
        }
        let text = match words(row, "/body").unwrap_or_default().trim() {
            "" if words(row, "/state") == Some("CHANGES_REQUESTED") => "Requested changes",
            "" => return,
            body => body,
        };
        let id = words(row, "/id").unwrap_or(author);
        let revised = words(row, "/updatedAt")
            .or_else(|| words(row, "/createdAt"))
            .or_else(|| words(row, "/submittedAt"))
            .unwrap_or_default();
        let key = cache::name("remark", &[topic, id, revised, text]);
        if next.ids.insert(key.clone()) {
            let role = words(row, "/authorAssociation").unwrap_or_default();
            notes.push((
                key,
                Remark {
                    author: clean(author, false),
                    role: clean(role, false).to_lowercase(),
                    text: clean(text, true),
                    at,
                },
            ));
        }
    };
    for name in ["reviews", "comments"] {
        let mut page = &reply["data"]["repository"]["pullRequest"][name];
        let mut cursors = BTreeSet::new();
        let mut later;
        for n in 1..=PAGES {
            let nodes = page["nodes"]
                .as_array()
                .filter(|list| list.len() <= 25)
                .ok_or_else(|| incomplete("missing review or comment page"))?;
            for row in nodes {
                if name == "reviews" {
                    note(
                        row,
                        clean(words(row, "/state").unwrap_or_default(), false).to_lowercase(),
                        name,
                    );
                } else if words(row, "/author/__typename") != Some("Bot") {
                    note(row, "commented".into(), name);
                }
            }
            let info = &page["pageInfo"];
            if !info["hasNextPage"]
                .as_bool()
                .ok_or_else(|| incomplete("missing comment page info"))?
            {
                break;
            }
            let cursor = words(info, "/endCursor")
                .filter(|s| s.len() <= 1024)
                .ok_or_else(|| incomplete("missing comment cursor"))?;
            if !cursors.insert(cursor.to_string()) || n == PAGES || nodes.is_empty() {
                return Err(incomplete("comment page limit or stalled cursor"));
            }
            let (owner, repo) = pull.repo.split_once('/').unwrap_or_default();
            let fields = if name == "reviews" {
                "state submittedAt"
            } else {
                "createdAt"
            };
            let query = [
                "query Conversation($owner:String!,$name:String!,$pr:Int!,$cursor:String!){
                repository(owner:$owner,name:$name){pullRequest(number:$pr){headRefOid ",
                name,
                "(first:25,after:$cursor){pageInfo{hasNextPage endCursor} nodes{",
                fields,
                " ...said}}}}}",
                SAID,
            ]
            .concat();
            let number = format!("pr={}", pull.number);
            let after = format!("cursor={cursor}");
            later = graphql(here, &query, [owner, repo], &["-F", &number, "-f", &after]).await?;
            let pr = &later["data"]["repository"]["pullRequest"];
            if words(pr, "/headRefOid") != Some(&pull.commit) {
                return Err(incomplete("pull request head changed"));
            }
            page = &pr[name];
        }
    }
    // A thread may have gained several replies between observations. Keep
    // those distinct even when the author and timestamp are the same.
    let mut pages_left = PAGES;
    for row in rows(&reply, "/data/nodes") {
        let id = words(row, "/id").unwrap_or_default();
        let path = clean(words(row, "/path").unwrap_or_default(), false);
        let line = row["line"]
            .as_u64()
            .map_or(String::new(), |n| format!(":{n}"));
        let at = format!("at {path}{line}");
        let mut page = &row["last"];
        let mut later;
        let mut cursors = BTreeSet::new();
        let mut answered = false;
        loop {
            let nodes = page["nodes"]
                .as_array()
                .filter(|list| !list.is_empty() && list.len() <= 25)
                .ok_or_else(|| incomplete("missing thread replies"))?;
            for message in nodes.iter().rev() {
                if words(message, "/author/login") == Some(me) {
                    answered = true;
                } else {
                    let position = if answered {
                        format!("{at}, answered by {}", clean(me, false))
                    } else {
                        at.clone()
                    };
                    note(message, position, id);
                }
            }
            let info = &page["pageInfo"];
            if !info["hasPreviousPage"]
                .as_bool()
                .ok_or_else(|| incomplete("missing reply page info"))?
            {
                break;
            }
            let cursor = words(info, "/startCursor")
                .filter(|s| s.len() <= 1024)
                .ok_or_else(|| incomplete("missing reply cursor"))?;
            if pages_left == 0 || !cursors.insert(cursor.to_string()) {
                return Err(incomplete("reply page limit or stalled cursor"));
            }
            pages_left -= 1;
            let (owner, repo) = pull.repo.split_once('/').unwrap_or_default();
            let query = [
                "query Replies($owner:String!,$name:String!,$pr:Int!,$thread:ID!,$cursor:String!){
                repository(owner:$owner,name:$name){pullRequest(number:$pr){headRefOid number}}
                node(id:$thread){...on PullRequestReviewThread{
                  id isResolved comments(last:25,before:$cursor){pageInfo{hasPreviousPage startCursor} nodes{...said}}
                }}}", SAID,
            ].concat();
            let number = format!("pr={}", pull.number);
            let before = format!("cursor={cursor}");
            let thread = format!("thread={id}");
            later = graphql(
                here,
                &query,
                [owner, repo],
                &["-F", &number, "-f", &thread, "-f", &before],
            )
            .await?;
            if words(&later, "/data/repository/pullRequest/headRefOid") != Some(&pull.commit)
                || words(&later, "/data/node/id") != Some(id)
                || later["data"]["node"]["isResolved"] != false
            {
                return Err(incomplete("thread or pull request head changed"));
            }
            page = &later["data"]["node"]["comments"];
        }
    }
    if let Some(store) = store {
        // Never hold a repository-wide lock while waiting for the network.
        let _turn = store.hold("cache/told.lock", "is recording a review")?;
        if let Some(prior) = told(store, pull)? {
            notes.retain(|(id, _)| !prior.ids.contains(id));
        }
        next.save(store, pull)?;
    }
    Ok(Discussion {
        remarks: notes.into_iter().map(|(_, r)| r).collect(),
        more_threads: pull.unresolved.saturating_sub(pull.open_threads.len()),
    })
}
