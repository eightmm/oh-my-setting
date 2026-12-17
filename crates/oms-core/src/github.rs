//! What GitHub says about the commit that is checked out: its checks, and the pull
//! request of its branch. Asked through `gh`, which owns login, host and transport.
//! Reading is all this does.
use crate::{
    cache::{self, Reading},
    process::{self, Spec},
    scrub,
    store::Store,
    types::{Failure, FailureKind, Result},
    workspace::git,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, time::Duration};

/// Seconds a reading counts while checks run, and while nothing is due.
const BUSY: i64 = 25;
const QUIET: i64 = 300;
/// Checks of a new commit take a while to show up.
const NEW: i64 = 600;
const MOST_NAMED: usize = 10;

const QUERY: &str = "query($owner:String!,$name:String!,$branch:String!,$oid:GitObjectID!){
viewer{login} repository(owner:$owner,name:$name){nameWithOwner
pullRequests(headRefName:$branch,first:20,orderBy:{field:UPDATED_AT,direction:DESC}){nodes{
number title url state isDraft baseRefName headRefOid isCrossRepository reviewDecision mergeable mergeStateStatus
mergeCommit{oid} reviewThreads(first:100){nodes{isResolved}} reviews(last:50){nodes{author{login}}}
commits(last:1){nodes{commit{oid statusCheckRollup{state}}}}}}
object(oid:$oid){...on Commit{
checkSuites(first:50){nodes{status workflowRun{event workflow{name}}}} statusCheckRollup{contexts(first:100){totalCount nodes{__typename
...on CheckRun{name status conclusion startedAt detailsUrl checkSuite{workflowRun{event workflow{name}}}}
...on StatusContext{context state targetUrl}}}}}}}}";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Passed,
    Failed,
    Pending,
    Cancelled,
    Skipped,
    NoChecks,
    #[default]
    Unknown,
}

/// One check that needs a look.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub workflow: Option<String>,
    pub state: CheckState,
    pub url: Option<String>,
}

/// The newest run of every check of one commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    pub state: CheckState,
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub cancelled: usize,
    pub skipped: usize,
    /// Checks beyond the first hundred, which nobody looked at.
    pub unseen: u64,
    /// Failed and cancelled ones, some of them.
    pub bad: Vec<Check>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `open`, `draft`, `closed` or `merged`.
    pub state: String,
    pub base: String,
    /// The commit it is about, and whether that is the one checked out here.
    pub commit: String,
    pub here: bool,
    /// Of that commit, which need not be the one `checks` is about.
    pub checks: CheckState,
    /// `approved`, `changes_requested` or `review_required`.
    pub review: Option<String>,
    /// Review threads nobody has resolved, of the first hundred.
    pub unresolved: usize,
    /// Reviews by others than the user, of the last fifty.
    pub reviews: usize,
    /// GitHub's word for it, such as `clean`, `blocked`, `behind` or `dirty`.
    pub merge: Option<String>,
    /// The commit it became in its base. Its checks are its own.
    pub merged_as: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosted {
    pub repo: String,
    /// The commit checked out here, the one `checks` is about.
    pub commit: String,
    /// False while GitHub does not know this commit.
    pub pushed: bool,
    pub checks: Checks,
    pub pull: Option<Pull>,
    pub committed_at: i64,
}

impl Hosted {
    /// Seconds after which it is worth looking again without being asked, if at all.
    pub fn again(&self, now: i64) -> Option<i64> {
        let open = self.pull.as_ref().is_none_or(|p| !over(p));
        let new = self.pushed && self.checks.state == CheckState::NoChecks;
        let due = self.checks.state == CheckState::Pending || new && now - self.committed_at < NEW;
        (open && due).then_some(BUSY + 5)
    }
    fn fresh(&self, age: i64) -> bool {
        // A push may come at any moment.
        let soon = !self.pushed || self.again(crate::now()).is_some();
        age < if soon { BUSY } else { QUIET }
    }
}

pub fn over(pull: &Pull) -> bool {
    matches!(pull.state.as_str(), "closed" | "merged")
}

/// What is checked out, as far as it matters to GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    pub root: String,
    pub commit: String,
    /// The branch under its name on the remote.
    pub branch: Option<String>,
    committed_at: i64,
}

/// None without a commit, or without a remote on GitHub.
pub async fn here(cwd: &Path) -> Result<Option<Here>> {
    let remotes = ["config", "--get-regexp", r"^remote\..*\.url$"];
    let Ok(remotes) = git(cwd, &remotes, &[]).await else {
        return Ok(None);
    };
    if !remotes.to_ascii_lowercase().contains("github") {
        return Ok(None);
    }
    let Ok(head) = git(cwd, &["log", "-1", "--format=%H %ct"], &[]).await else {
        return Ok(None);
    };
    let (commit, made) = head.trim().split_once(' ').unwrap_or_default();
    let common = git(cwd, &["rev-parse", "--git-common-dir"], &[]).await?;
    let root = cwd.join(common.trim()).canonicalize()?;
    let own = git(cwd, &["symbolic-ref", "-q", "HEAD"], &[]).await.ok();
    let own = own.as_deref().map(str::trim);
    let mut branch = own
        .and_then(|b| b.strip_prefix("refs/heads/"))
        .map(String::from);
    if let Some(name) = &branch {
        let key = format!("branch.{name}.merge");
        if let Ok(there) = git(cwd, &["config", "--get", &key], &[]).await {
            branch = there.trim().strip_prefix("refs/heads/").map(String::from);
        }
    }
    Ok(Some(Here {
        root: root.display().to_string(),
        commit: commit.into(),
        branch,
        committed_at: made.parse().unwrap_or(0),
    }))
}

/// None where GitHub has no part. Sessions share one reading per commit.
pub async fn status(store: &Store, cwd: &Path, refresh: bool) -> Result<Option<Reading<Hosted>>> {
    let Some(here) = here(cwd).await? else {
        return Ok(None);
    };
    let branch = here.branch.as_deref().unwrap_or_default();
    let name = cache::name("github", &[&here.root, &here.commit, branch]);
    let read = async || ask(cwd, &here).await;
    let reading = cache::shared(store, &name, refresh, Hosted::fresh, read).await?;
    Ok(Some(reading))
}

async fn ask(cwd: &Path, here: &Here) -> Result<Hosted> {
    let branch = format!("branch={}", here.branch.as_deref().unwrap_or_default());
    let (oid, query) = (format!("oid={}", here.commit), format!("query={QUERY}"));
    let args = [
        "api",
        "graphql",
        "-F",
        "owner={owner}",
        "-F",
        "name={repo}",
        "-f",
        &branch,
        "-f",
        &oid,
        "-f",
        &query,
    ];
    let text = gh(cwd, &args).await?;
    let reply = serde_json::from_str(&text)
        .map_err(|e| Failure::new(FailureKind::MalformedOutput, format!("gh: {e}")))?;
    parse(&reply, here).ok_or_else(|| {
        Failure::new(
            FailureKind::MalformedOutput,
            "gh answered without a repository",
        )
    })
}

/// Runs the user's own `gh`, which never asks anything here.
pub async fn gh(cwd: &Path, args: &[&str]) -> Result<String> {
    let mut env: Vec<_> = std::env::vars()
        .filter(|(name, _)| name != process::RUN_ENV)
        .collect();
    for (name, value) in [
        ("GH_PROMPT_DISABLED", "1"),
        ("GH_NO_UPDATE_NOTIFIER", "1"),
        ("NO_COLOR", "1"),
        ("GH_PAGER", "cat"),
    ] {
        env.push((name.into(), value.into()));
    }
    let (code, out, err) = process::capture(Spec {
        program: "gh".into(),
        args: args.iter().map(Into::into).collect(),
        env,
        merged: false,
        cwd: cwd.into(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(30),
    })
    .await?;
    if code == 0 {
        return Ok(out);
    }
    let said = format!("{err}\n{out}").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| said.contains(w));
    let kind = if code == 4 || has(&["gh auth login", "bad credentials", "http 401"]) {
        FailureKind::AuthRequired
    } else if has(&["rate limit", "http 429"]) {
        FailureKind::RateLimited
    } else if has(&["error connecting", "dial tcp", "timeout", "http 5"]) {
        FailureKind::TransportError
    } else {
        FailureKind::CommandFailed
    };
    let line = err
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("no message");
    let line = scrub::redact(line);
    Err(Failure::new(
        kind,
        format!("gh: {}", scrub::head(&line, 200)),
    ))
}

fn words<'a>(row: &'a Value, path: &str) -> Option<&'a str> {
    row.pointer(path)?.as_str().filter(|s| !s.is_empty())
}

fn parse(reply: &Value, here: &Here) -> Option<Hosted> {
    let repo = reply
        .pointer("/data/repository")
        .filter(|r| r.is_object())?;
    let object = repo.get("object").filter(|o| o.is_object());
    let none = Vec::new();
    let pulls = repo
        .pointer("/pullRequests/nodes")
        .and_then(Value::as_array);
    let me = words(reply, "/data/viewer/login");
    let mut pulls: Vec<_> = pulls
        .unwrap_or(&none)
        .iter()
        // Anyone can open one from a fork whose branch has the same name.
        .filter(|p| {
            let same = words(p, "/headRefOid") == Some(&here.commit);
            let ours = p.get("isCrossRepository") == Some(&Value::Bool(false));
            let open = words(p, "/state") == Some("OPEN");
            same || ours && open
        })
        .collect();
    pulls.sort_by_key(|p| words(p, "/state") != Some("OPEN"));
    Some(Hosted {
        repo: words(repo, "/nameWithOwner")?.into(),
        commit: here.commit.clone(),
        pushed: object.is_some(),
        checks: match object {
            Some(object) => checks(object),
            None => Checks::default(),
        },
        pull: pulls.first().and_then(|p| pull(p, here, me)),
        committed_at: here.committed_at,
    })
}

fn pull(row: &Value, here: &Here, me: Option<&str>) -> Option<Pull> {
    let lower = |path: &str| words(row, path).map(str::to_lowercase);
    let commit = words(row, "/headRefOid")?;
    let last = row.pointer("/commits/nodes/0/commit");
    let rollup = last.filter(|c| words(c, "/oid") == Some(commit));
    let rollup = rollup.map(|c| words(c, "/statusCheckRollup/state"));
    let threads = row
        .pointer("/reviewThreads/nodes")
        .and_then(Value::as_array);
    let reviews = row.pointer("/reviews/nodes").and_then(Value::as_array);
    let others = |r: &&Value| words(r, "/author/login") != me;
    let open = |t: &&Value| t.get("isResolved") == Some(&Value::Bool(false));
    Some(Pull {
        number: row.get("number")?.as_u64()?,
        title: words(row, "/title").unwrap_or_default().into(),
        url: words(row, "/url").unwrap_or_default().into(),
        state: match row.get("isDraft") {
            Some(Value::Bool(true)) if words(row, "/state") == Some("OPEN") => "draft".into(),
            _ => lower("/state")?,
        },
        base: words(row, "/baseRefName").unwrap_or_default().into(),
        commit: commit.into(),
        here: commit == here.commit,
        checks: match rollup {
            None => CheckState::Unknown,
            Some(None) => CheckState::NoChecks,
            Some(Some("SUCCESS")) => CheckState::Passed,
            Some(Some("PENDING" | "EXPECTED")) => CheckState::Pending,
            Some(Some(_)) => CheckState::Failed,
        },
        review: lower("/reviewDecision"),
        unresolved: threads.map_or(0, |t| t.iter().filter(open).count()),
        reviews: reviews.map_or(0, |r| r.iter().filter(others).count()),
        merge: lower("/mergeStateStatus").filter(|m| m != "unknown"),
        merged_as: words(row, "/mergeCommit/oid").map(Into::into),
    })
}

fn checks(object: &Value) -> Checks {
    let none = Value::Null;
    let all = object
        .pointer("/statusCheckRollup/contexts")
        .unwrap_or(&none);
    // A workflow that ran again has several runs of one name; the newest counts.
    let mut newest = BTreeMap::new();
    let rows = all.get("nodes").and_then(Value::as_array);
    for row in rows.into_iter().flatten() {
        let suite = "/checkSuite/workflowRun";
        let name = words(row, "/name").or_else(|| words(row, "/context"));
        let workflow = words(row, &format!("{suite}/workflow/name"));
        let key = (workflow, name, words(row, &format!("{suite}/event")));
        // Not started yet: newer than any that has.
        let began = words(row, "/startedAt").unwrap_or("9");
        let seen = newest.entry(key).or_insert((began, row));
        if began > seen.0 {
            *seen = (began, row);
        }
    }
    let mut out = Checks {
        unseen: (all.get("totalCount").and_then(Value::as_u64).unwrap_or(0))
            .saturating_sub(rows.map_or(0, Vec::len) as u64),
        ..Checks::default()
    };
    for ((workflow, name, _), (_, row)) in newest {
        let state = match words(row, "/state") {
            Some(state) => match state {
                "SUCCESS" => CheckState::Passed,
                "PENDING" | "EXPECTED" => CheckState::Pending,
                _ => CheckState::Failed,
            },
            None if words(row, "/status") != Some("COMPLETED") => CheckState::Pending,
            None => match words(row, "/conclusion") {
                Some("SUCCESS") => CheckState::Passed,
                Some("SKIPPED" | "NEUTRAL") => CheckState::Skipped,
                Some("CANCELLED" | "STALE") => CheckState::Cancelled,
                _ => CheckState::Failed,
            },
        };
        *match state {
            CheckState::Passed => &mut out.passed,
            CheckState::Pending => &mut out.pending,
            CheckState::Skipped => &mut out.skipped,
            CheckState::Cancelled => &mut out.cancelled,
            _ => &mut out.failed,
        } += 1;
        if matches!(state, CheckState::Failed | CheckState::Cancelled) {
            let url = words(row, "/detailsUrl").or_else(|| words(row, "/targetUrl"));
            out.bad.push(Check {
                name: name.unwrap_or("unnamed").into(),
                workflow: workflow.map(Into::into),
                state,
                url: url.map(Into::into),
            });
        }
    }
    // A job that waits for another has no check yet, but its workflow still runs.
    // Suites of other apps may stay queued for ever and do not count.
    let suites = object
        .pointer("/checkSuites/nodes")
        .and_then(Value::as_array);
    let more = suites.into_iter().flatten().any(|s| {
        s.get("workflowRun").is_some_and(Value::is_object)
            && words(s, "/status") != Some("COMPLETED")
    });
    if more && out.pending == 0 {
        out.pending = 1;
    }
    out.bad.sort_by_key(|c| c.state != CheckState::Failed);
    out.bad.truncate(MOST_NAMED);
    out.state = match &out {
        c if c.failed > 0 => CheckState::Failed,
        c if c.pending > 0 => CheckState::Pending,
        c if c.cancelled > 0 => CheckState::Cancelled,
        c if c.unseen > 0 => CheckState::Unknown,
        c if c.passed > 0 => CheckState::Passed,
        c if c.skipped > 0 => CheckState::Skipped,
        _ => CheckState::NoChecks,
    };
    out
}
