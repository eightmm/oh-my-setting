//! What GitHub says about the commit that is checked out: its checks, and the pull
//! request of its branch. Asked through `gh`, which owns login, host and transport.
//! Reading is all this does.
mod discussion;
mod issue;
mod lifecycle;
use crate::{
    cache::{self, Reading},
    process::{self, Spec},
    scrub,
    store::Store,
    types::{Failure, FailureKind, Result},
    workspace::git,
};
pub use discussion::{Discussion, begin_watch, changed, feedback};
pub use lifecycle::{Following, Update};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

/// Seconds a reading counts while checks run, and while nothing is due.
const BUSY: i64 = 25;
const QUIET: i64 = 300;
/// Checks of a pushed commit take a while to show up.
const NEW: i64 = 600;
/// What is still pending after this long may never report.
const STUCK: i64 = 7200;
const MOST_NAMED: usize = 10;

/// GitHub itself links pull requests to a branch and to a commit, also those of a
/// fork and those whose branch is gone; a name alone would fit other people's too.
const QUERY: &str = "query($owner:String!,$name:String!,$ref:String!,$cursor:String,$oid:GitObjectID!){
viewer{login} repository(owner:$owner,name:$name){nameWithOwner
ref(qualifiedName:$ref){...required associatedPullRequests(first:5,states:OPEN,orderBy:{field:UPDATED_AT,direction:DESC}){nodes{...pull}}}
object(oid:$oid){...on Commit{...checks associatedPullRequests(first:5){nodes{...pull}}}}}}
fragment required on Ref{branchProtectionRule{requiresStatusChecks requiredStatusChecks{context app{slug}}}}
fragment pull on PullRequest{
baseRef{...required}
number title url state isDraft baseRefName baseRefOid headRefOid reviewDecision mergeStateStatus
repository{nameWithOwner} mergeCommit{oid} commits(last:1){nodes{commit{oid ...checks}}}
...threads
updatedAt reviews(last:100){totalCount nodes{id submittedAt updatedAt author{login}}} comments(last:100){totalCount nodes{id createdAt updatedAt author{__typename login}}}}
fragment checks on Commit{
checkSuites(first:50){totalCount nodes{status conclusion createdAt workflowRun{event url workflow{name}}}}
statusCheckRollup{state contexts(first:100){totalCount nodes{__typename
...on CheckRun{name status conclusion startedAt detailsUrl checkSuite{createdAt app{slug} workflowRun{event workflow{name}}}}
...on StatusContext{context state targetUrl}}}}}";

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
    /// Where it is, which for work in a fork is not the repository pushed to.
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `open`, `draft`, `closed` or `merged`.
    pub state: String,
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    /// The commit it is about, and whether that is the one checked out here.
    pub commit: String,
    pub here: bool,
    /// Of that commit, which need not be the one `checks` is about.
    pub checks: CheckState,
    /// `approved`, `changes_requested` or `review_required`.
    pub review: Option<String>,
    /// Counted across every page at this head.
    pub threads: usize,
    pub unresolved: usize,
    /// IDs for the CLI to read the same threads, never their text in the cache.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) open_threads: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) stamp: String,
    /// When somebody else last reviewed, or a person commented.
    pub remarked_at: Option<String>,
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
    /// When this commit was first seen on GitHub; none while it is not there.
    pub pushed_at: Option<i64>,
    pub checks: Checks,
    pub pull: Option<Pull>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issue: Option<issue::Issue>,
}

impl Hosted {
    /// Seconds between two looks while something is due.
    fn pace(&self, now: i64) -> Option<i64> {
        let age = now - self.pushed_at?;
        match self.checks.state {
            CheckState::Pending => Some(if age < STUCK { BUSY } else { QUIET }),
            CheckState::NoChecks if age < NEW => Some(BUSY),
            _ => None,
        }
    }
    /// Seconds after which it is worth looking again without being asked, if at all.
    pub fn again(&self, now: i64) -> Option<i64> {
        Some(self.pace(now)? + 5)
    }
    fn fresh(&self, age: i64) -> bool {
        let pace = self.pace(crate::now());
        // A push may come at any moment.
        age < pace.unwrap_or(if self.pushed_at.is_none() {
            BUSY
        } else {
            QUIET
        })
    }
}

impl Here {
    /// `owner/name#N` of a pull request asked for by number, in lower case.
    pub fn asked(&self) -> Option<String> {
        let n = self.number?;
        Some(format!("{}/{}#{n}", self.owner, self.name).to_lowercase())
    }
}

pub fn over(pull: &Pull) -> bool {
    matches!(pull.state.as_str(), "closed" | "merged")
}

/// What is checked out, and where Git would push it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    pub worktree: PathBuf,
    pub commit: String,
    pub host: String,
    owner: String,
    name: String,
    /// The branch under its name there; empty when detached.
    branch: String,
    /// The pull request asked about by number, whose head this commit was.
    pub number: Option<u64>,
    issue: Option<u64>,
}

/// None without a commit, or where Git would not push to GitHub.
pub async fn here(cwd: &Path) -> Result<Option<Here>> {
    let args = [
        "rev-parse",
        "--show-toplevel",
        "HEAD",
        "--symbolic-full-name",
        "HEAD",
    ];
    let Ok(found) = git(cwd, &args, &[]).await else {
        return Ok(None);
    };
    // Detached HEAD prints `HEAD`. An ambiguous name (e.g. a tag HEAD)
    // can omit the symbolic line even with a successful exit status.
    let found = found.trim_end_matches('\n');
    let fallback;
    let (prefix, full) = match found.rsplit_once('\n') {
        Some((prefix, name)) if name == "HEAD" || name.starts_with("refs/") => (prefix, name),
        _ => {
            fallback = git(cwd, &["symbolic-ref", "-q", "HEAD"], &[])
                .await
                .unwrap_or_default();
            (found, fallback.trim())
        }
    };
    let Some((worktree, commit)) = prefix.rsplit_once('\n') else {
        return Ok(None);
    };
    let mut remote = String::new();
    let mut branch = full.strip_prefix("refs/heads/").unwrap_or_default();
    let target;
    if !branch.is_empty() {
        // A branch made from `origin/main` has that as its upstream, but is not
        // pushed there. Only Git knows all the settings that decide this.
        let format = "--format=%(push:remotename)%09%(push)";
        target = git(cwd, &["for-each-ref", format, full], &[]).await?;
        let (name, there) = target
            .trim_matches('\n')
            .split_once('\t')
            .unwrap_or_default();
        remote = name.into();
        let there = there.strip_prefix(&format!("refs/remotes/{name}/"));
        branch = there.unwrap_or(branch);
    }
    // `.` is this repository, as for a branch that follows a local one.
    if remote.is_empty() || remote == "." {
        let all = git(cwd, &["remote"], &[]).await?;
        let all: Vec<_> = all.lines().collect();
        match &all[..] {
            [only] => remote = only.to_string(),
            all if all.contains(&"origin") => remote = "origin".into(),
            _ => return Ok(None),
        }
    }
    // Instead of a name there may be the address itself.
    let url = git(cwd, &["remote", "get-url", "--push", "--", &remote], &[]).await;
    let own = std::env::var("GH_HOST").ok();
    let place = address(url.as_deref().unwrap_or(&remote).trim(), own.as_deref());
    Ok(place.map(|(host, owner, name)| Here {
        worktree: worktree.into(),
        commit: commit.into(),
        host,
        owner,
        name,
        branch: branch.into(),
        number: None,
        issue: None,
    }))
}

fn sha(commit: &str) -> bool {
    commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A pull request by its number in the repository of `cwd`, or by its address on
/// github.com; there it is followed at its head as it is now.
pub async fn pull_request(cwd: &Path, asked: &str) -> Result<Here> {
    let refuse = || {
        Failure::invalid(format!(
            "`{asked}` is no pull request: give its number, or https://github.com/OWNER/REPO/pull/N"
        ))
    };
    let (mut here, number) = if let Ok(number) = asked.parse::<u64>() {
        let here = self::here(cwd).await?.ok_or_else(|| {
            Failure::invalid("a number needs a repository here that is pushed to GitHub")
        })?;
        (here, number)
    } else {
        let path = asked
            .strip_prefix("https://github.com/")
            .ok_or_else(refuse)?;
        let parts: Vec<&str> = path.strip_suffix('/').unwrap_or(path).split('/').collect();
        let plain = |w: &str| {
            !w.is_empty()
                && !w.starts_with('.')
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        let [owner, name, "pull", number] = parts[..] else {
            return Err(refuse());
        };
        let number = number.parse().ok().filter(|_| plain(owner) && plain(name));
        let worktree = git(cwd, &["rev-parse", "--show-toplevel"], &[]).await;
        let here = Here {
            worktree: worktree.map_or_else(|_| cwd.into(), |w| w.trim().into()),
            commit: String::new(),
            host: "github.com".into(),
            owner: owner.into(),
            name: name.into(),
            branch: String::new(),
            number: None,
            issue: None,
        };
        (here, number.ok_or_else(refuse)?)
    };
    let query = "query($owner:String!,$name:String!,$pr:Int!){repository(owner:$owner,name:$name){pullRequest(number:$pr){headRefOid}}}";
    let pr = format!("pr={number}");
    let repo = [&*here.owner, &*here.name];
    let reply = graphql(&here, query, repo, &["-F", &pr]).await?;
    let found = words(&reply, "/data/repository/pullRequest/headRefOid");
    let found = found.filter(|c| sha(c));
    here.commit = found
        .ok_or_else(|| {
            Failure::invalid(format!(
                "{}/{} has no pull request #{number}",
                here.owner, here.name
            ))
        })?
        .into();
    // Its branch may be in a fork, and one of the same name here is another.
    here.branch.clear();
    here.number = Some(number);
    Ok(here)
}

/// Host, owner and name in the address of a remote, if the host is a GitHub.
/// `own` is one that does not say so in its name.
fn address(url: &str, own: Option<&str>) -> Option<(String, String, String)> {
    let (place, path) = match url.split_once("://") {
        Some(("https" | "http" | "ssh" | "git", rest)) => rest.split_once('/')?,
        Some(_) => return None,
        None => url
            .split_once(':')
            .filter(|(host, _)| !host.contains('/'))?,
    };
    let host = place.rsplit('@').next()?.split(':').next()?;
    let host = host.to_ascii_lowercase();
    let host = match host.as_str() {
        "ssh.github.com" | "www.github.com" => "github.com".into(),
        // An alias in the SSH configuration.
        alias if !alias.contains('.') && alias.contains("github") => "github.com".into(),
        alias if alias.starts_with("github.com-") => "github.com".into(),
        _ => host,
    };
    if !host.contains("github") && !host.ends_with(".ghe.com") && own != Some(&*host) {
        return None;
    }
    let path = path.trim_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    let plain = !owner.is_empty() && !name.is_empty() && !name.contains('/');
    plain.then(|| (host, owner.into(), name.into()))
}

/// Sessions share one reading per commit.
pub async fn status(store: &Store, here: &Here, refresh: bool) -> Result<Reading<Hosted>> {
    Ok(read(store, here, refresh, Hosted::fresh).await?.0)
}

/// What the base of the pull request that was last seen open at a commit requires of it. A
/// later one takes its place; nothing is added up.
#[derive(Default)]
struct Due {
    /// The address of that pull request, and the name of its base.
    of: (String, String),
    /// That base as `checks` takes it: the names it requires, each with its app if it has one.
    base: Value,
}

impl Due {
    /// Whether a reading that another session made is not enough. It counts the checks, and
    /// names neither those that are required nor those that passed.
    fn asks_more_than(&self, seen: &Hosted) -> bool {
        let open = seen.pull.as_ref().filter(|p| p.here && !over(p));
        let new = open.is_some_and(|p| (&p.url, &p.base) != (&self.of.0, &self.of.1));
        let good = matches!(seen.checks.state, CheckState::Passed | CheckState::Skipped);
        new || good && self.base["branchProtectionRule"]["requiresStatusChecks"] == true
    }
}

/// Follows the checks of one commit. What the base of its pull request required while that was
/// open there stays due when the pull request goes on or ends, or when its base is gone, though
/// GitHub then shows no such requirement. Only this watch knows it: the reading that sessions
/// share is without it.
pub struct Watch<'a> {
    store: &'a Store,
    here: &'a Here,
    due: Due,
}

impl<'a> Watch<'a> {
    pub fn new(store: &'a Store, here: &'a Here) -> Self {
        let due = Due::default();
        Self { store, here, due }
    }
    /// As `status`, but where another session's answer is not enough it asks `gh` itself. One
    /// look includes the remaining review pages of the chosen pull request.
    pub async fn look(&mut self, refresh: bool) -> Result<Reading<Hosted>> {
        let usable = |seen: &Hosted, age| seen.fresh(age) && !self.due.asks_more_than(seen);
        let (mut reading, reply) = read(self.store, self.here, refresh, usable).await?;
        if let (Some(reply), Some(seen)) = (reply, &mut reading.value)
            && let Some((adjusted, _)) = parse(&reply, self.here, Some(seen), &mut self.due)
        {
            seen.checks = adjusted.checks;
            if let (Some(p), Some(other)) = (&mut seen.pull, adjusted.pull) {
                p.checks = other.checks;
            }
        }
        Ok(reading)
    }
}

/// The shared reading, and what `gh` said if this call is the one that asked.
async fn read(
    store: &Store,
    here: &Here,
    refresh: bool,
    fresh: impl Fn(&Hosted, i64) -> bool,
) -> Result<(Reading<Hosted>, Option<Value>)> {
    let parts = [
        &here.host,
        &here.owner,
        &here.name,
        &here.commit,
        &here.branch,
    ];
    let number = here.number.map(|n| n.to_string()).unwrap_or_default();
    let by_number = here.number.map(|_| &*number);
    let issue = here.issue.map(|n| format!("issue={n}"));
    let parts: Vec<&str> = parts
        .iter()
        .map(|p| p.as_str())
        .chain(by_number)
        .chain(issue.as_deref())
        .collect();
    let name = cache::name("github", &parts);
    let mut said = None;
    let ask = async |before: Option<Hosted>| {
        let (branch, oid) = (
            format!("ref=refs/heads/{}", here.branch),
            format!("oid={}", here.commit),
        );
        let repo = [&*here.owner, &*here.name];
        let (mut query, mut more) = (QUERY.to_string(), vec!["-f", &branch, "-f", &oid]);
        let pr = here.number.map(|n| format!("pr={n}"));
        if let Some(pr) = &pr {
            query = query
                .replacen("$oid:GitObjectID!)", "$oid:GitObjectID!,$pr:Int!)", 1)
                .replacen(
                    "{nameWithOwner\n",
                    "{nameWithOwner pullRequest(number:$pr){...pull}\n",
                    1,
                );
            more.extend(["-F", pr]);
        }
        if let Some(issue) = &issue {
            query = query
                .replacen("$pr:Int!)", "$pr:Int!,$issue:Int!)",1)
                .replacen("{nameWithOwner pullRequest", "{nameWithOwner id issue(number:$issue){id number state assignees(first:50){totalCount nodes{id}}} pullRequest",1);
            more.extend(["-F", issue]);
        }
        query.push_str(THREADS);
        let reply = graphql(here, &query, repo, &more).await?;
        let (mut seen, row) = parse(&reply, here, before.as_ref(), &mut Due::default())
            .ok_or_else(|| {
                let text = "gh answered without a repository";
                Failure::new(FailureKind::MalformedOutput, text)
            })?;
        if let Some(number) = here.issue {
            seen.issue = Some(issue::parse(&reply, number)?);
        }
        if let Some(row) = row {
            let pull = seen
                .pull
                .as_mut()
                .ok_or_else(|| incomplete("missing pull request fields"))?;
            // Bound the whole pagination pass as well as each gh process.
            tokio::time::timeout(Duration::from_secs(25), threads(here, pull, row))
                .await
                .map_err(|_| incomplete("timed out"))??;
        } else if here.number.is_some() {
            return Err(incomplete("pull request disappeared"));
        }
        said = Some(reply);
        Ok(seen)
    };
    let mut reading = cache::shared(store, &name, refresh, fresh, ask).await?;
    // The HUD can never take an old zero count for a current reading.
    if reading.error.is_some()
        && reading
            .value
            .as_ref()
            .is_some_and(|seen| seen.pull.is_some())
    {
        reading.value = None;
    }
    Ok((reading, said))
}

const THREADS: &str = "
fragment threads on PullRequest {
 reviewThreads(first:100,after:$cursor){totalCount pageInfo{hasNextPage endCursor} nodes{id isResolved comments(last:1){nodes{id updatedAt}}}}
}";
const PAGES: usize = 10;
const EXCERPTS: usize = 100;

fn incomplete(why: &str) -> Failure {
    Failure::new(
        FailureKind::MalformedOutput,
        format!("review threads incomplete: {why}"),
    )
}

/// The initial query can name several pull requests. Only read on for the one
/// selected, in its own repository even for a fork. Never count a prefix.
async fn threads(here: &Here, pull: &mut Pull, row: &Value) -> Result<()> {
    let (owner, name) = pull.repo.split_once('/').unwrap_or_default();
    let number = format!("pr={}", pull.number);
    let query = String::from(
        "query Threads($owner:String!,$name:String!,$pr:Int!,$cursor:String!){
        repository(owner:$owner,name:$name){pullRequest(number:$pr){headRefOid ...threads}}}",
    ) + THREADS;
    let mut ids = BTreeSet::new();
    let mut cursors = BTreeSet::new();
    let malformed = || incomplete("missing or invalid page data");
    let mut page = &row["reviewThreads"];
    let mut next;
    for n in 0..PAGES {
        let count = page["totalCount"].as_u64().ok_or_else(malformed)?;
        if count > (PAGES * 100) as u64 {
            return Err(incomplete("more than 1000 threads"));
        }
        if n > 0 && pull.threads as u64 != count {
            return Err(incomplete("thread count changed"));
        }
        pull.threads = count as usize;
        let nodes = page["nodes"]
            .as_array()
            .filter(|r| r.len() <= 100)
            .ok_or_else(malformed)?;
        for node in nodes {
            let id = words(node, "/id")
                .filter(|s| s.len() <= 256)
                .ok_or_else(malformed)?;
            if !ids.insert(id.to_owned()) {
                return Err(incomplete("duplicate thread"));
            }
            if !node["isResolved"].as_bool().ok_or_else(malformed)? {
                pull.unresolved += 1;
                if pull.open_threads.len() < EXCERPTS {
                    pull.open_threads.push(id.into());
                }
            }
        }
        if !pull.stamp.is_empty() {
            pull.stamp = cache::name("threads", &[&pull.stamp, &page.to_string()]);
        }
        let info = &page["pageInfo"];
        if !info["hasNextPage"].as_bool().ok_or_else(malformed)? {
            return if ids.len() == pull.threads {
                Ok(())
            } else {
                Err(incomplete("thread count mismatch"))
            };
        }
        let cursor = words(info, "/endCursor")
            .filter(|c| c.len() <= 1024)
            .ok_or_else(malformed)?;
        if !cursors.insert(cursor.to_owned()) || n + 1 == PAGES || nodes.is_empty() {
            return Err(incomplete("page limit or stalled cursor"));
        }
        let after = format!("cursor={cursor}");
        next = graphql(here, &query, [owner, name], &["-F", &number, "-f", &after])
            .await
            .map_err(|mut e| {
                e.message = format!("review threads incomplete: {}", e.message);
                e
            })?;
        let pr = &next["data"]["repository"]["pullRequest"];
        if words(pr, "/headRefOid") != Some(&pull.commit) {
            return Err(incomplete("pull request head changed"));
        }
        page = &pr["reviewThreads"];
    }
    unreachable!()
}

/// Fetch text only on demand, by IDs from the same count the HUD saw.
async fn remarks(here: &Here, pull: &Pull) -> Result<Value> {
    let number = format!("pr={}", pull.number);
    let (owner, name) = pull.repo.split_once('/').unwrap_or_default();
    let ids: Vec<_> = pull
        .open_threads
        .iter()
        .map(|id| format!("ids[]={id}"))
        .collect();
    let mut args: Vec<&str> = vec!["-F", &number];
    let (var, nodes) = if ids.is_empty() {
        ("", "")
    } else {
        args.extend(ids.iter().flat_map(|id| ["-f", id.as_str()]));
        (",$ids:[ID!]!", "nodes(ids:$ids){...on PullRequestReviewThread{
          id isResolved path line last:comments(last:5){pageInfo{hasPreviousPage startCursor} nodes{...said}}
        }}")
    };
    let query = [
        "query($owner:String!,$name:String!,$pr:Int!",
        var,
        "){
        viewer{login} repository(owner:$owner,name:$name){pullRequest(number:$pr){
        headRefOid reviews(first:25){pageInfo{hasNextPage endCursor} nodes{state submittedAt ...said}}
        comments(first:25){pageInfo{hasNextPage endCursor} nodes{createdAt ...said}}}}",
        nodes,
        "}",
        discussion::SAID,
    ]
    .concat();
    let reply = graphql(here, &query, [owner, name], &args).await?;
    if words(&reply, "/data/repository/pullRequest/headRefOid") != Some(&pull.commit) {
        return Err(incomplete("pull request head changed"));
    }
    let shown = rows(&reply, "/data/nodes")
        .map(|row| words(row, "/id").filter(|_| row["isResolved"] == false));
    if !shown.eq(pull.open_threads.iter().map(|id| Some(id.as_str()))) {
        return Err(incomplete("open threads changed"));
    }
    Ok(reply)
}

/// One question to the host of `here`. Values go as `-f`: `gh` would take some for
/// numbers, file names or placeholders otherwise.
async fn graphql(here: &Here, query: &str, repo: [&str; 2], more: &[&str]) -> Result<Value> {
    let [owner, name] = repo;
    let (owner, name) = (format!("owner={owner}"), format!("name={name}"));
    let query = format!("query={query}");
    let mut args = vec!["api", "graphql", "--hostname", &here.host];
    args.extend(["-f", &owner, "-f", &name, "-f", &query]);
    args.extend(more);
    let text = gh(&here.worktree, &args).await?;
    let reply: Value = serde_json::from_str(&text)
        .map_err(|e| Failure::new(FailureKind::MalformedOutput, format!("gh: {e}")))?;
    if let Some(error) = rows(&reply, "/errors").next() {
        let reason = words(error, "/message").unwrap_or("GraphQL error");
        return Err(Failure::new(
            FailureKind::CommandFailed,
            format!("gh: {}", scrub::head(&scrub::redact(reason), 200)),
        ));
    }
    Ok(reply)
}

/// Runs the user's own `gh`, which never asks anything here.
pub async fn gh(cwd: &Path, args: &[&str]) -> Result<String> {
    let env = process::helper_env(&[
        ("GH_PROMPT_DISABLED", "1"),
        ("GH_NO_UPDATE_NOTIFIER", "1"),
        ("NO_COLOR", "1"),
        ("GH_PAGER", "cat"),
    ]);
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

fn rows<'a>(row: &'a Value, path: &str) -> impl Iterator<Item = &'a Value> {
    let found = row.pointer(path).and_then(Value::as_array);
    found.into_iter().flatten()
}

/// `due` is what was known to be required before, and then what is required now.
fn parse<'a>(
    reply: &'a Value,
    here: &Here,
    before: Option<&Hosted>,
    due: &mut Due,
) -> Option<(Hosted, Option<&'a Value>)> {
    let repo = reply
        .pointer("/data/repository")
        .filter(|r| r.is_object())?;
    let object = repo.get("object").filter(|o| o.is_object());
    let me = words(reply, "/data/viewer/login");
    let linked = "associatedPullRequests/nodes";
    // Other pull requests may contain this commit as well.
    let this = |p: &&Value| words(p, "/headRefOid") == Some(&here.commit);
    // One asked for by number is that one, also when it has moved on or comes from a
    // fork, whose commits GitHub links to no pull request.
    let mut pulls: Vec<_> = match here.number {
        Some(_) => repo
            .get("pullRequest")
            .filter(|p| p.is_object())
            .into_iter()
            .collect(),
        None => rows(repo, &format!("/object/{linked}"))
            .filter(this)
            .chain(rows(repo, &format!("/ref/{linked}")))
            .collect(),
    };
    pulls.sort_by_key(|p| words(p, "/state") != Some("OPEN"));
    let name = words(repo, "/nameWithOwner")?;
    // A PR on this branch can have a different head. Never import its base
    // requirements into an unrelated local commit or a past merge.
    if let Some(p) = pulls
        .first()
        .filter(|p| this(p) && words(p, "/state") == Some("OPEN"))
    {
        let text = |path: &str| words(p, path).unwrap_or_default().to_string();
        let (of, base) = ((text("/url"), text("/baseRefName")), &p["baseRef"]);
        // Of the same base, once that is gone, the last known requirements count.
        if base.is_object() || due.of != of {
            let base = base.clone();
            *due = Due { of, base };
        }
    }
    let theirs = |p: &Value| {
        let due = if this(&p) { &due.base } else { &Value::Null };
        head(p)
            .map(|commit| checks(commit, &[&p["baseRef"], due]))
            .unwrap_or_default()
    };
    let pull = pulls
        .first()
        .and_then(|p| Some((pull(p, here, me)?, theirs(p))));
    let known = before.and_then(|b| b.pushed_at);
    let mut out = Hosted {
        repo: name.into(),
        commit: here.commit.clone(),
        pushed_at: object.map(|_| known.unwrap_or_else(crate::now)),
        checks: object
            .map(|commit| checks(commit, &[&repo["ref"], &due.base]))
            .unwrap_or_default(),
        pull: None,
        issue: None,
    };
    if let Some((mut pull, checks)) = pull {
        pull.checks = checks.state;
        // Work in a fork is checked where its pull request is.
        let none = matches!(checks.state, CheckState::NoChecks | CheckState::Unknown);
        if pull.here && pull.repo != name && !none {
            out.checks = checks;
        }
        out.pull = Some(pull);
    }
    Some((out, pulls.first().copied()))
}

/// The last commit of a pull request.
fn head(pull: &Value) -> Option<&Value> {
    let last = pull.pointer("/commits/nodes/0/commit")?;
    (words(last, "/oid") == words(pull, "/headRefOid")).then_some(last)
}

fn pull(row: &Value, here: &Here, me: Option<&str>) -> Option<Pull> {
    let lower = |path: &str| words(row, path).map(str::to_lowercase);
    let commit = words(row, "/headRefOid")?;
    let others = |r: &&Value| words(r, "/author/login") != me;
    let person = |r: &&Value| words(r, "/author/__typename") != Some("Bot");
    let comments = rows(row, "/comments/nodes").filter(person).filter(others);
    // An answer in a thread counts as a review, too.
    let reviews = rows(row, "/reviews/nodes").filter(others);
    let said = comments.filter_map(|c| words(c, "/createdAt"));
    let said = said.chain(reviews.filter_map(|r| words(r, "/submittedAt")));
    Some(Pull {
        repo: words(row, "/repository/nameWithOwner")?.into(),
        number: row.get("number")?.as_u64()?,
        title: words(row, "/title").unwrap_or_default().into(),
        url: words(row, "/url").unwrap_or_default().into(),
        state: match row.get("isDraft") {
            Some(Value::Bool(true)) if words(row, "/state") == Some("OPEN") => "draft".into(),
            _ => lower("/state")?,
        },
        base: words(row, "/baseRefName").unwrap_or_default().into(),
        base_commit: words(row, "/baseRefOid").unwrap_or_default().into(),
        commit: commit.into(),
        here: commit == here.commit,
        checks: CheckState::Unknown,
        review: lower("/reviewDecision"),
        // One format and one time zone, so the order of the letters is that of time.
        remarked_at: said.max().map(Into::into),
        threads: 0,
        unresolved: 0,
        open_threads: Vec::new(),
        stamp: if ["comments", "reviews"]
            .iter()
            .any(|k| row[*k]["totalCount"].as_u64().unwrap_or_default() > 100)
        {
            String::new()
        } else {
            cache::name(
                "review",
                &[
                    &row["comments"].to_string(),
                    &row["reviews"].to_string(),
                    &row["reviewDecision"].to_string(),
                    words(row, "/updatedAt").unwrap_or_default(),
                ],
            )
        },
        merge: lower("/mergeStateStatus").filter(|m| m != "unknown"),
        merged_as: words(row, "/mergeCommit/oid").map(Into::into),
    })
}

fn checks(commit: &Value, refs: &[&Value]) -> Checks {
    let none = Value::Null;
    let rollup = commit.get("statusCheckRollup").unwrap_or(&none);
    let all: Vec<_> = rows(rollup, "/contexts/nodes").collect();
    // Of a workflow that was started again for this commit only the last start
    // counts. Within one, two jobs may have the same name.
    let flow = |row: &&Value| {
        let part = |path: &str| words(row, &format!("/checkSuite{path}")).map(String::from);
        (
            part("/app/slug"),
            part("/workflowRun/workflow/name"),
            part("/workflowRun/event"),
        )
    };
    let start = |row: &&Value| words(row, "/checkSuite/createdAt").map(String::from);
    let mut last = BTreeMap::new();
    for row in &all {
        let seen = last.entry(flow(row)).or_insert(None);
        *seen = start(row).max(seen.take());
    }
    let counts = |row: &&Value| last.get(&flow(row)) == Some(&start(row));
    let mut out = tally(all.iter().copied().filter(counts));
    // GitHub itself still counts an earlier one.
    let state = words(rollup, "/state");
    let bad = matches!(state, Some("FAILURE" | "ERROR"));
    if bad && out.failed + out.cancelled == 0 {
        out = tally(all.iter().copied());
    }
    let total = rollup.pointer("/contexts/totalCount");
    let total = total.and_then(Value::as_u64).unwrap_or(0);
    out.unseen = total.saturating_sub(all.len() as u64);
    // A workflow that could not start has no check that would say so, and a job
    // that waits for another has none yet. Suites of other apps may stay queued
    // for ever and do not count.
    let mut flows = BTreeMap::new();
    let mut suites = 0;
    for suite in rows(commit, "/checkSuites/nodes") {
        suites += 1;
        let run = suite.get("workflowRun").filter(|r| r.is_object());
        let Some(run) = run else { continue };
        let key = (words(run, "/workflow/name"), words(run, "/event"));
        let began = words(suite, "/createdAt");
        let seen = flows.entry(key).or_insert((began, suite));
        if began > seen.0 {
            *seen = (began, suite);
        }
    }
    // A green subset proves nothing about a workflow beyond the page or
    // an expected check which the rollup already knows about but which has
    // not posted a context yet.
    if let Some(total) = commit
        .pointer("/checkSuites/totalCount")
        .and_then(Value::as_u64)
    {
        out.unseen = out.unseen.saturating_add(total.saturating_sub(suites));
    }
    // Rollup SUCCESS may precede a required workflow posting its first job.
    // Only the current attempt and (where specified) the right app count.
    let missing = refs.iter().any(|branch| {
        let rule = &branch["branchProtectionRule"];
        if rule["requiresStatusChecks"] != true {
            return false;
        }
        let Some(required) = rule["requiredStatusChecks"].as_array() else {
            return true;
        };
        required.iter().any(|need| {
            let Some(name) = words(need, "/context") else {
                return true;
            };
            !all.iter().copied().filter(counts).any(|row| {
                words(row, "/name").or_else(|| words(row, "/context")) == Some(name)
                    && words(need, "/app/slug")
                        .is_none_or(|app| words(row, "/checkSuite/app/slug") == Some(app))
                    && !matches!(words(row, "/conclusion"), Some("SKIPPED" | "NEUTRAL"))
            })
        })
    });
    let mut waits = missing || matches!(state, Some("PENDING" | "EXPECTED"));
    for ((name, _), (_, suite)) in flows {
        waits |= words(suite, "/status") != Some("COMPLETED");
        let what = match words(suite, "/conclusion") {
            Some("STARTUP_FAILURE") => "could not start",
            Some("ACTION_REQUIRED") => "waits for an approval",
            _ => continue,
        };
        out.failed += 1;
        out.bad.push(Check {
            name: what.into(),
            workflow: name.map(Into::into),
            state: CheckState::Failed,
            url: words(suite, "/workflowRun/url").map(Into::into),
        });
    }
    if waits && out.pending == 0 {
        out.pending = 1;
    }
    out.bad.sort_by_key(|c| c.state != CheckState::Failed);
    out.bad.truncate(MOST_NAMED);
    out.state = match &out {
        c if c.failed > 0 => CheckState::Failed,
        c if c.pending > 0 => CheckState::Pending,
        c if c.cancelled > 0 => CheckState::Cancelled,
        c if c.unseen > 0 || bad => CheckState::Unknown,
        c if c.passed > 0 => CheckState::Passed,
        c if c.skipped > 0 => CheckState::Skipped,
        _ => CheckState::NoChecks,
    };
    out
}

fn tally<'a>(rows: impl Iterator<Item = &'a Value>) -> Checks {
    let mut out = Checks::default();
    for row in rows {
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
            let name = words(row, "/name").or_else(|| words(row, "/context"));
            let url = words(row, "/detailsUrl").or_else(|| words(row, "/targetUrl"));
            out.bad.push(Check {
                name: name.unwrap_or("unnamed").into(),
                workflow: words(row, "/checkSuite/workflowRun/workflow/name").map(Into::into),
                state,
                url: url.map(Into::into),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_on_a_github_count_and_each_keeps_its_host() {
        let at = |url: &str| address(url, Some("code.example.invalid"));
        let is = |host: &str| Some((host.into(), "me".into(), "it".into()));
        for url in [
            "https://github.com/me/it.git",
            "https://someone@github.com/me/it/",
            "git@github.com:me/it.git",
            "ssh://git@ssh.github.com:443/me/it.git",
            "github-work:me/it",
            "git@github.com-work:me/it.git",
        ] {
            assert_eq!(at(url), is("github.com"), "{url}");
        }
        let own = "git@github.example.invalid:me/it.git";
        assert_eq!(at(own), is("github.example.invalid"));
        let named = "https://code.example.invalid/me/it";
        assert_eq!(at(named), is("code.example.invalid"));
        for url in [
            "/data/github/it.git",
            "file:///data/github/me/it.git",
            "https://gitlab.com/me/it.git",
            "https://github.com/me",
            "../github:me/it",
        ] {
            assert_eq!(at(url), None, "{url}");
        }
    }
}
