//! An explicit issue link belongs to one live owner, even across worktrees.
//! Only the local link is written. GitHub decides state and assignment.
use super::{Here, Pull, Update, incomplete, words};
use crate::{
    store::{RequestClaim, Store},
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Issue {
    #[serde(default)] // Older local links were keyed only by repository name.
    repository: String,
    id: String,
    closed: bool,
    assigned: BTreeSet<String>,
}

pub(super) fn parse(reply: &Value, number: u64) -> Result<Issue> {
    let issue = &reply["data"]["repository"]["issue"];
    let invalid = || incomplete("missing issue, state or assignees");
    if issue["number"].as_u64() != Some(number) {
        return Err(invalid());
    }
    let repository = words(reply, "/data/repository/id")
        .filter(|s| s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| incomplete("missing repository ID"))?
        .to_owned();
    let id = words(issue, "/id").ok_or_else(invalid)?.to_string();
    let closed = match words(issue, "/state") {
        Some("OPEN") => false,
        Some("CLOSED") => true,
        _ => return Err(invalid()),
    };
    let members = &issue["assignees"];
    let assigned: BTreeSet<_> = members["nodes"]
        .as_array()
        .filter(|nodes| nodes.len() <= 50)
        .ok_or_else(invalid)?
        .iter()
        .map(|node| words(node, "/id").map(String::from).ok_or_else(invalid))
        .collect::<Result<_>>()?;
    if members["totalCount"].as_u64() != Some(assigned.len() as u64) {
        return Err(invalid());
    }
    Ok(Issue {
        repository,
        id,
        closed,
        assigned,
    })
}

pub(super) struct Link {
    _held: RequestClaim,
    identity: Option<(String, RequestClaim)>,
    source: String,
    number: u64,
    run: Option<String>,
    session: Option<String>,
    previous: Option<(Issue, String)>,
}

impl Link {
    fn hold(store: &Store, key: &str, number: u64) -> Result<RequestClaim> {
        store
            .claim_request(&format!("issue:{key}"))
            .map_err(|error| {
                if error.kind == FailureKind::LimitReached {
                    Failure::invalid(format!(
                        "another session already owns issue #{number} in this repository"
                    ))
                } else {
                    error
                }
            })
    }

    pub(super) fn claim(store: &Store, here: &Here, number: u64, me: Option<&str>) -> Result<Self> {
        let source = format!("{}/{}/{}#{number}", here.host, here.owner, here.name).to_lowercase();
        let held = Self::hold(store, &source, number)?;
        let session = if let Some(run) = me {
            store.known(run)?.and_then(|r| r.session)
        } else {
            None
        };
        Ok(Self {
            _held: held,
            identity: None,
            source,
            number,
            run: me.map(String::from),
            session,
            previous: None,
        })
    }

    fn previous(store: &Store, key: &str) -> Result<Option<(Issue, String)>> {
        store
            .recall("issue", &[key])
            .map(|data| {
                let mut prior: Value = serde_json::from_str(&data)
                    .map_err(|_| Failure::invalid("unreadable issue link"))?;
                if prior["issue"] != key {
                    return Err(Failure::invalid("issue link is for a different repository"));
                }
                let state = serde_json::from_value::<Issue>(prior["state"].take())
                    .map_err(|_| Failure::invalid("unreadable issue state"))?;
                // Keep the old assignment and identity across a restart but
                // establish a fresh link to this session and run.
                Ok((state, String::new()))
            })
            .transpose()
    }

    pub(super) fn observe(
        &mut self,
        store: &Store,
        here: &Here,
        pull: &Pull,
        issue: &Issue,
    ) -> Result<Option<Update>> {
        let source = format!("{}/{}#{}", here.host, pull.repo, self.number);
        if !source.eq_ignore_ascii_case(&self.source) || issue.repository.is_empty() {
            return Err(incomplete("issue is in another or unidentified repository"));
        }
        // Keep the early name lock for older controllers, then pin GitHub's
        // case-sensitive repository ID before announcing checks or writing state.
        let key = format!(
            "repo:{}:{}#{}",
            here.host.to_ascii_lowercase(),
            issue.repository,
            self.number
        );
        if let Some((pinned, _)) = &self.identity {
            if *pinned != key {
                return Err(incomplete("repository identity changed"));
            }
        } else {
            let held = Self::hold(store, &key, self.number)?;
            self.previous = Self::previous(store, &key)?;
            if self.previous.is_none() {
                self.previous = Self::previous(store, &self.source)?;
            }
            self.identity = Some((key.clone(), held));
        }
        let previous = self.previous.as_ref();
        let changed = previous.is_none_or(|(old, head)| old != issue || *head != pull.commit);
        if !changed {
            return Ok(issue.closed.then_some(Update::Unchanged));
        }
        if previous.is_some_and(|(old, _)| old.id != issue.id) {
            return Err(incomplete("issue identity changed"));
        }
        let reassigned = previous.is_some_and(|(old, _)| old.assigned != issue.assigned);
        let reopened = previous.is_some_and(|(old, _)| old.closed && !issue.closed);
        let record = json!({
            "issue":key, "state":issue, "worktree":here.worktree, "pr":pull.number,
            "head":pull.commit, "run":self.run, "session":self.session, "observed_at":crate::now()
        });
        store.remember("issue", &[&key], &record.to_string())?;
        self.previous = Some((issue.clone(), pull.commit.clone()));
        Ok(if reassigned {
            Some(Update::Reassigned(self.number))
        } else if issue.closed {
            Some(Update::Paused(self.number))
        } else if reopened {
            Some(Update::Reopened(self.number))
        } else {
            None
        })
    }
}
