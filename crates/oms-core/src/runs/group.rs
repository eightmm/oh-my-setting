//! Groups of runs that one request starts. Independent answers: one question to
//! several accounts, each alone, with what sets their reports apart worked out
//! from their structure, never by counting votes. A batch: parts of one change
//! that write in parallel, each in its own copy, after the parts it needs, with
//! their patches put together only where they fit.
use super::{Manager, Member, Notice, admission::GOAL_FULL, lock};
use crate::{
    history::{self, Integration},
    patches::{listed, paths},
    provider::{self, Billing},
    routing::Choice,
    served,
    types::*,
    workspace::{self, Base},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{mpsc, watch};

/// Accounts asked at once; more is rarely worth the plans it uses.
const MAX_ANSWERS: usize = 5;
/// Parts of one batch.
const MAX_PARTS: usize = 12;
/// Lines of differences, so that a report stays readable.
const MAX_LINES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Independent,
    Batch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupStatus {
    Running,
    Done,
    Cancelled,
    /// The core that drove it ended first; its runs were settled on their own.
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartState {
    Waiting,
    Running,
    Succeeded,
    Failed,
    /// A part it needs did not succeed, or their changes do not fit together.
    Blocked,
    Cancelled,
    /// The core that drove it ended before it did.
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Part {
    /// The account asked, or the part's number from 1.
    pub label: String,
    /// A part's own task; empty for an answer, which has the group's.
    pub task: String,
    /// Paths a part may change, from the repository's root; empty for any.
    pub scope: Vec<String>,
    /// Numbers of the parts it needs.
    pub after: Vec<usize>,
    /// Its runs; a part tried again has two.
    pub runs: Vec<String>,
    /// Original owning batch of a retained run, even across several retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused_from: Option<String>,
    pub state: PartState,
    /// Why it did not run, or did not succeed.
    pub error: Option<Failure>,
    /// Files it changed outside its scope.
    pub outside: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Omitted {
    pub part: String,
    pub why: String,
}

/// The parts' patches put together, or why they cannot be.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Combined {
    /// The result on the stacked changes, distinct from each part's check.
    #[serde(default)]
    pub verified: Option<Verified>,
    /// The exact stack that passed, absent on older groups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_commit: Option<String>,
    /// The whole stack, even when no integration command was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_tree: Option<String>,
    /// The patches of the parts it holds as one, only if all of them fit.
    pub patch: Option<String>,
    /// The parts whose patches it holds.
    pub parts: Vec<String>,
    /// Parts it leaves out, each with why: never silently partial.
    pub omitted: Vec<Omitted>,
    /// Parts that succeeded without changing a file.
    pub unchanged: Vec<String>,
    /// What keeps them from being applied together.
    pub conflicts: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub kind: GroupKind,
    pub task: String,
    pub cwd: String,
    pub session: Option<String>,
    /// The request that launched this group, independent of any reused parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_root: Option<String>,
    pub status: GroupStatus,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    pub parts: Vec<Part>,
    /// The repository of a batch, and the files all its copies start from.
    pub root: Option<String>,
    pub base: Option<Base>,
    pub combined: Option<Combined>,
    /// Recovery may rebuild a patch, but must not repeat or bypass a check.
    #[serde(default)]
    pub check_required: bool,
    /// The immediately preceding batch. Its runs and checks are never overwritten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<String>,
    /// Match the original request, including verification and account selection,
    /// without retaining another copy of its text or replaying an old approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_key: Option<String>,
    pub notes: Vec<String>,
    /// The calling model, whose vendor an answer may share.
    pub main_provider: Option<String>,
    pub owner: Option<ProcessId>,
}

impl Part {
    fn owner<'a>(&'a self, group: &'a Group) -> &'a str {
        self.reused_from.as_deref().unwrap_or(&group.id)
    }
}

impl Group {
    /// Older groups have no driver lock. Match the owner by PID and start time.
    pub(crate) fn owner_live(&self) -> bool {
        self.status == GroupStatus::Running
            && self.owner.as_ref().is_some_and(crate::process::is_alive)
    }
}

/// One answer as the comparison sees it.
#[derive(Clone, Debug, Serialize)]
pub struct Answer {
    pub label: String,
    pub run: Option<String>,
    pub model: Option<String>,
    /// An earlier answer of the same model: the two are one model's view.
    pub same_model_as: Option<String>,
    pub same_vendor_as_caller: bool,
    /// Places it names that exist, and its tool calls.
    pub evidence: usize,
    pub tools: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Comparison {
    pub answers: Vec<Answer>,
    /// Where their findings differ, place by place.
    pub differences: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub group: Group,
    /// Each part's latest run, in the order of the parts.
    pub runs: Vec<RunRecord>,
    pub comparison: Option<Comparison>,
}

/// A part of a batch as the caller gives it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub task: String,
    #[serde(default)]
    pub scope: Vec<String>,
    /// Numbers, from 1, of the parts whose changes it builds on.
    #[serde(default)]
    pub after: Vec<usize>,
}

/// Failures that say nothing about a part's task, so it is tried once more at
/// once. A limit is not among them: routing already tried the other accounts, and
/// a second try right away would meet the same limit.
fn worth_retry(kind: FailureKind) -> bool {
    use FailureKind::*;
    matches!(
        kind,
        TransportError | ProviderCrashed | MalformedOutput | Interrupted
    )
}

/// The parts in an order where each comes after those it needs; why not, if
/// they need each other.
fn order(after: &[&[usize]]) -> Result<Vec<usize>> {
    let n = after.len();
    for (at, needed) in after.iter().enumerate() {
        if let Some(bad) = needed.iter().find(|a| **a == 0 || **a > n || **a == at + 1) {
            return Err(Failure::invalid(format!(
                "part {} cannot come after part {bad}: name other parts by their number, 1 to {n}",
                at + 1
            )));
        }
    }
    let mut done: Vec<usize> = Vec::new();
    while done.len() < n {
        let ready = (0..n)
            .find(|at| !done.contains(at) && after[*at].iter().all(|a| done.contains(&(a - 1))));
        match ready {
            Some(at) => done.push(at),
            None => {
                let stuck: Vec<_> = (0..n)
                    .filter(|a| !done.contains(a))
                    .map(|a| a + 1)
                    .collect();
                return Err(Failure::invalid(format!(
                    "parts {stuck:?} wait for each other; make the order of `after` one way"
                )));
            }
        }
    }
    Ok(done)
}

/// Whether part `a` builds on part `b`, directly or through others.
fn needs(parts: &[Part], a: usize, b: usize) -> bool {
    let mut todo = parts[a].after.clone();
    let mut seen = BTreeSet::new();
    while let Some(next) = todo.pop() {
        if next - 1 == b {
            return true;
        }
        if seen.insert(next) {
            todo.extend(parts[next - 1].after.iter().copied());
        }
    }
    false
}

/// A scope entry from where the caller is to the repository's root; None if it
/// leaves the repository.
fn scoped(entry: &str, inner: &Path) -> Option<String> {
    let entry = entry.trim();
    if entry.is_empty() {
        return None;
    }
    let out = history::lexical(&inner.join(entry)).filter(|p| p.is_relative())?;
    let text = out.to_string_lossy().into_owned();
    (!text.is_empty()).then_some(text)
}

fn within(path: &str, scope: &[String]) -> bool {
    scope.is_empty()
        || scope.iter().any(|s| {
            path == s
                || path
                    .strip_prefix(s.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
}

/// What a finding is about: a `path:line`, or a path, as its text begins.
fn place(text: &str) -> Option<String> {
    let mut lines = super::PLACE.find_iter(text);
    if let Some(first) = lines.next() {
        // Two separate code spans: keep the opening file as subject, not the
        // incidental reference. A line for that same file is more precise.
        let prefix = text[..first.start()].trim_start();
        if let Some((file, rest)) = prefix.strip_prefix('`').and_then(|s| s.split_once('`'))
            && rest.ends_with('`')
            && text[first.end()..].starts_with('`')
            && file.len() <= 120
            // A bare dotted name can also be code (e.g. `self.lock`).
            && let Some((reference, _)) = first.as_str().split_once(':')
            && (file.contains('/') || Path::new(file).extension() == Path::new(reference).extension())
            && file
                .chars()
                .all(|c| c.is_alphanumeric() || "_./+-".contains(c))
        {
            let at = std::iter::once(first)
                .chain(lines)
                .map(|m| m.as_str())
                .find(|at| {
                    at.split_once(':').is_some_and(|(path, _)| {
                        path.trim_start_matches("./") == file.trim_start_matches("./")
                    })
                });
            return Some(at.unwrap_or(file).to_string());
        }
        return Some(first.as_str().to_string());
    }
    let word = text
        .split_whitespace()
        .next()?
        .trim_matches(|c: char| "`*,:'\"()".contains(c));
    let file = word.split(':').next().unwrap_or(word);
    let extension = file.rsplit_once('.').is_some_and(|(name, ext)| {
        !name.is_empty()
            && (1..=6).contains(&ext.len())
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    let pathlike = file.contains('/') && file.len() > 1 || extension;
    (word.len() <= 120 && pathlike).then(|| word.to_string())
}

/// What sets the answers apart, from their structure: the findings each names
/// and how severe, whether two came from one model, what each rests on. It never
/// says which is right, and counts no votes.
pub fn compare(parts: &[Part], runs: &[Option<&RunRecord>], main: Option<&str>) -> Comparison {
    let mut out = Comparison::default();
    let caller = main.and_then(provider::vendor);
    let mut seen = Vec::<(String, &str)>::new();
    let mut answered = Vec::new();
    for (part, run) in parts.iter().zip(runs) {
        let success = run.filter(|r| r.status == RunStatus::Succeeded);
        if let Some(r) = success {
            answered.push((part.label.as_str(), r));
        }
        let model = run.and_then(|r| r.served_model.clone().or(r.model.clone()));
        let mut same_model_as = None;
        if let Some(key) = success.and_then(served::identity) {
            if let Some((_, first)) = seen.iter().find(|(k, _)| *k == key) {
                same_model_as = Some((*first).to_owned());
            } else {
                if let Some((_, first)) = seen.iter().find(|(k, _)| served::same_family(k, &key)) {
                    out.notes.push(format!(
                        "{} and {first} use the same model family, not independent vendors",
                        part.label
                    ));
                }
                seen.push((key, &part.label));
            }
        }
        out.answers.push(Answer {
            label: part.label.clone(),
            run: run.map(|r| r.id.clone()),
            same_model_as,
            same_vendor_as_caller: caller.is_some() && caller == run.and_then(provider::vendor_of),
            model,
            evidence: run.map_or(0, |r| r.evidence.len()),
            tools: run.map_or(0, |r| r.tools),
        });
    }
    for answer in &out.answers {
        if let Some(first) = &answer.same_model_as {
            out.notes.push(format!(
                "{} and {first} are the same model: where they agree, that is one model's view twice",
                answer.label
            ));
        }
    }
    for (label, run) in &answered {
        if run.tools == 0 {
            out.notes.push(format!(
                "{label} used no tool: its answer rests on the question alone"
            ));
        }
    }
    if answered.len() < 2 {
        out.notes
            .push("Fewer than two answers are available, so there is nothing to compare.".into());
        return out;
    }
    // Place, then who names it and how severe.
    let mut named: BTreeMap<String, Vec<(&str, &str)>> = BTreeMap::new();
    let mut loose = Vec::new();
    for (label, run) in &answered {
        let mut mine = BTreeSet::new();
        for finding in &run.findings {
            // Compare from the worker's directory. Never fold `link/..`: it may
            // be a symlink and the original checkout may no longer exist.
            let at = place(&finding.text).map(|at| {
                let path = Path::new(&at);
                let relative = path
                    .strip_prefix(&run.cwd)
                    .or_else(|_| path.strip_prefix("."));
                match relative {
                    Ok(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
                    _ => at,
                }
            });
            match at {
                Some(at) if mine.insert(at.clone()) => {
                    named
                        .entry(at)
                        .or_default()
                        .push((label, &finding.severity));
                }
                Some(_) => {}
                None => loose.push(*label),
            }
        }
    }
    if named.is_empty() {
        out.notes.push(
            "No answer listed findings at places in the code, so nothing structured can be compared: \
             read their conclusions side by side."
                .into(),
        );
        return out;
    }
    let all: Vec<&str> = answered.iter().map(|(label, _)| *label).collect();
    for (at, holders) in &named {
        let who = |l: &&str| holders.iter().any(|(h, _)| h == l);
        let missing: Vec<&str> = all.iter().filter(|l| !who(l)).copied().collect();
        let said: Vec<String> = holders.iter().map(|(l, s)| format!("{l} ({s})")).collect();
        let line = if !missing.is_empty() {
            format!(
                "{at}: named by {}; not by {}",
                said.join(", "),
                missing.join(", ")
            )
        } else if holders.iter().any(|(_, s)| *s != holders[0].1) {
            format!("{at}: severity differs, {}", said.join(", "))
        } else {
            continue;
        };
        out.differences.push(line);
    }
    if out.differences.is_empty() {
        out.notes.push("No differences in the locations and severities compared; the conclusions may still differ.".into());
    }
    let shown = out.differences.len().min(MAX_LINES);
    if out.differences.len() > shown {
        let more = out.differences.len() - shown;
        out.differences.truncate(shown);
        out.differences
            .push(format!("and {more} more places; read the reports"));
    }
    loose.dedup();
    for label in loose {
        out.notes.push(format!(
            "{label} has findings without a place, which are not compared"
        ));
    }
    out
}

impl Manager {
    fn save_group(&self, group: &Group) -> Result<()> {
        let text = serde_json::to_vec_pretty(group)
            .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?;
        let file = self.store.group_dir(&group.id).join("group.json");
        crate::store::write_atomic(&file, &text)
    }

    /// Publishes a group, with what stops it, before any of its runs starts. Its
    /// driver holds the lock until its last save attempt. The file persists so
    /// a reader can distinguish a departed driver from one in another live core.
    fn publish(
        &self,
        group: &Group,
        receipt: Option<crate::delivery::Receipt>,
    ) -> Result<(File, watch::Receiver<bool>)> {
        let id = &group.id;
        let driver = self
            .store
            .lock(&format!("groups/{id}/driver.lock"))?
            .ok_or_else(|| Failure::invalid(format!("group {id} already has a driver")))?;
        self.save_group(group)?;
        if let Some(receipt) = receipt
            && let Err(e) = receipt.bind(&self.store, id)
        {
            let mut refused = group.clone();
            refused.status = GroupStatus::Interrupted;
            refused.finished_at = Some(crate::now());
            refused.notes.push(e.to_string());
            self.save_group(&refused)?;
            return Err(e);
        }
        let (stop, stopped) = watch::channel(false);
        lock(&self.groups).insert(id.clone(), stop);
        Ok((driver, stopped))
    }

    /// Whether a group was told to stop, here or by the marker of another core.
    pub(super) fn told_to_stop(&self, id: &str) -> bool {
        let stopped = lock(&self.groups).get(id).is_some_and(|s| *s.borrow());
        stopped || self.store.group_dir(id).join("cancel").exists()
    }

    /// Returns once a group is told to stop.
    async fn until_stopped(&self, id: &str, stopped: &mut watch::Receiver<bool>) {
        while !self.told_to_stop(id) {
            tokio::select! {
                Ok(()) = stopped.changed() => {}
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    /// Starts the next run of a part and returns its id, or fails the part.
    async fn start_member(
        self: &Arc<Self>,
        group: &mut Group,
        at: usize,
        req: RunRequest,
        from: Option<Base>,
    ) -> Option<String> {
        let part = &mut group.parts[at];
        let member = Member {
            group: group.id.clone(),
            salt: format!("{at}.{}", part.runs.len()),
            from,
        };
        match self.launch(req, Some(member), None, None).await {
            Ok(started) => {
                part.runs.push(started.run.id.clone());
                part.state = PartState::Running;
                part.error = None;
                Some(started.run.id)
            }
            Err(e) => {
                part.state = if e.kind == FailureKind::Cancelled {
                    PartState::Cancelled
                } else {
                    PartState::Failed
                };
                part.error = Some(e);
                None
            }
        }
    }

    pub(super) fn load_group(&self, id: &str) -> Result<Group> {
        let text = std::fs::read(self.store.group_file(id)?)?;
        serde_json::from_slice(&text)
            .map_err(|e| Failure::new(FailureKind::Unknown, format!("group {id}: {e}")))
    }

    /// Record the next attempt before the provider can start. Only the part
    /// which owned the original request can take its replacement.
    pub(super) fn relink(&self, id: &str, old: &str, new: &str) -> Result<()> {
        let mut group = self.load_group(id)?;
        let part = group
            .parts
            .iter_mut()
            .find(|p| p.runs.last().is_some_and(|r| r == old))
            .ok_or_else(|| Failure::invalid("its group no longer holds this attempt"))?;
        if group.status != GroupStatus::Running || self.told_to_stop(id) || part.runs.len() >= 8 {
            return Err(Failure::invalid(
                "its group stopped or reached the attempt limit",
            ));
        }
        part.runs.push(new.into());
        self.save_group(&group)
    }

    fn new_group(&self, kind: GroupKind, req: &RunRequest, parts: Vec<Part>) -> Result<Group> {
        Ok(Group {
            id: self.store.new_group_id()?,
            kind,
            task: crate::scrub::redact(req.task.trim()).into_owned(),
            cwd: req.cwd.clone(),
            session: req.session.clone(),
            request_root: req.request_root.clone(),
            status: GroupStatus::Running,
            created_at: crate::now(),
            finished_at: None,
            parts,
            root: None,
            base: None,
            combined: None,
            check_required: req.verify.is_some(),
            retry_of: None,
            retry_key: None,
            notes: Vec::new(),
            main_provider: req.main_provider.clone(),
            owner: self.me.clone(),
        })
    }

    /// Checks what every run of a group needs before any starts.
    fn admit_group(&self, req: &mut RunRequest) -> Result<()> {
        if let Some(root) = &req.request_root {
            crate::usage::request::validate(root)?;
        }
        if req.continue_run.is_some() {
            return Err(Failure::invalid(
                "a group starts new runs; follow up on one of its runs instead",
            ));
        }
        // A yes to pay is given for one run of one account, never for a group.
        if req.paid.is_some() || req.standing.is_some() {
            return Err(Failure::new(
                FailureKind::BillingBlocked,
                "a group runs no paid account; ask it alone, where the user can agree to pay",
            ));
        }
        let cwd = crate::directory(&req.cwd)?;
        req.cwd = cwd.display().to_string();
        Ok(())
    }

    /// The first choice of the normal route and the next one of another CLI, only
    /// from plans and the user's own computers. Each keeps the model and effort
    /// the route chose, so a later reading cannot pick others.
    async fn two_routes(&self, req: &RunRequest) -> Result<[(Choice, String); 2]> {
        // Named accounts get individual launch errors. Without names,
        // reject before even probing logins to choose the two accounts.
        self.check_depth()?;
        let (req, size) = self.preview(req).await?;
        let (plan, statuses, _) = self.route_over(&req, size, false).await?;
        let mut picked = Vec::new();
        let mut kinds = Vec::new();
        let mut skipped = Vec::new();
        for choice in plan.choices {
            let kind = self.cfg.login(&choice.provider)?.kind;
            let status = statuses
                .iter()
                .find(|s| s.id == choice.provider)
                .ok_or_else(|| {
                    Failure::invalid("missing account reading for independent answer")
                })?;
            let billing = choice.model.billing.unwrap_or(status.billing);
            if !matches!(billing, Billing::Subscription | Billing::Local) {
                skipped.push(format!(
                    "{} (not a confirmed plan or local model)",
                    choice.provider
                ));
            } else if picked.len() < 2 && !kinds.contains(&kind) {
                kinds.push(kind);
                let identity = choice.identity(status);
                picked.push((choice, identity));
            }
        }
        <[_; 2]>::try_from(picked).map_err(|found| {
            let found: Vec<_> = found.into_iter().map(|(c, _)| c.provider).collect();
            let others = plan.excluded.iter().chain(&plan.others);
            skipped.extend(others.map(|e| format!("{} ({})", e.provider, e.reason.message)));
            let found = if found.is_empty() {
                "none".into()
            } else {
                listed(&found, 6)
            };
            Failure::invalid(format!(
                "two answers need eligible providers of two different CLIs, found {found}; \
                 nothing was started. {}",
                skipped.join("; ")
            ))
        })
    }

    /// Asks each of `accounts` the same question, each alone, and compares the
    /// answers once all have ended. An account that cannot run is reported and
    /// never replaced by another: that would be a call nobody asked for. With no
    /// accounts, the normal route picks two of different CLIs, or nothing starts.
    pub async fn independent(
        self: &Arc<Self>,
        mut req: RunRequest,
        accounts: Vec<String>,
    ) -> Result<Report> {
        if !matches!(req.action, Action::Ask | Action::Review) || req.mode() != Mode::ReadOnly {
            return Err(Failure::invalid(
                "independent answers are read-only asks or reviews",
            ));
        }
        if req.provider.is_some() {
            return Err(Failure::invalid(
                "leave `provider` out of independent requests; use `accounts` to name each login",
            ));
        }
        if accounts.len() == 1 || accounts.len() > MAX_ANSWERS {
            return Err(Failure::invalid(format!(
                "name 2 to {MAX_ANSWERS} accounts; one is a plain ask"
            )));
        }
        if req.model.is_some() {
            return Err(Failure::invalid(
                "a group names accounts only: each uses the model OMS picks for it",
            ));
        }
        self.admit_group(&mut req)?;
        let picked = match accounts.is_empty() {
            true => Some(self.two_routes(&req).await?),
            false => None,
        };
        let accounts = match &picked {
            Some(two) => two.iter().map(|(c, _)| c.provider.clone()).collect(),
            None => accounts,
        };
        for id in &accounts {
            self.cfg.login(id)?;
        }
        // The same account twice is told apart by its turn.
        let part = |(at, id): (usize, &String)| Part {
            label: match accounts[..at].iter().filter(|a| *a == id).count() {
                0 => id.clone(),
                n => format!("{id} #{}", n + 1),
            },
            task: String::new(),
            scope: Vec::new(),
            after: Vec::new(),
            runs: Vec::new(),
            reused_from: None,
            state: PartState::Waiting,
            error: None,
            outside: Vec::new(),
        };
        let mut group = self.new_group(
            GroupKind::Independent,
            &req,
            accounts.iter().enumerate().map(part).collect(),
        )?;
        for (c, _) in picked.iter().flatten() {
            group.notes.push(format!(
                "OMS picked {} with {} effort={}",
                c.provider,
                c.model.id,
                c.effort.as_deref().unwrap_or("default")
            ));
        }
        let receipt = req.receipt.take();
        let mut asks = vec![req.clone(); accounts.len()];
        for (at, one) in asks.iter_mut().enumerate() {
            one.provider = Some(accounts[at].clone());
            if let Some(two) = &picked {
                let (choice, identity) = &two[at];
                one.model = Some(choice.model.id.clone());
                one.effort = choice.effort.clone();
                one.requirements.route_id = Some(identity.clone());
                // The route already applied the session's account switch.
                one.accounts.clear();
            }
        }
        let (driver, mut stopped) = self.publish(&group, receipt)?;
        let id = group.id.clone();
        let starts = async {
            for (at, one) in asks.iter().enumerate() {
                // The start before this one may have waited long for its account's status.
                if self.told_to_stop(&id) {
                    break;
                }
                self.start_member(&mut group, at, one.clone(), None).await;
            }
        };
        // Automatic picks have already read their logins. Reviews with a base must
        // validate it before any probe; leave that to admission, without a second diff.
        let prefetch = picked.is_none() && req.base.is_none() && req.verify.is_none();
        let ahead = async {
            self.read_ahead(&asks).await;
            // Warming the cache must not end or restart admission.
            std::future::pending::<()>().await;
        };
        tokio::select! {
            // In this order: what a start refuses without waiting, it refuses before any
            // login is read.
            biased;
            () = starts => {}
            // Starts and readings end together, so that none of them asks a CLI again.
            () = self.until_stopped(&id, &mut stopped) => {}
            () = ahead, if prefetch => {}
        }
        for part in &mut group.parts {
            if part.state == PartState::Waiting {
                part.state = PartState::Cancelled;
            }
        }
        // Its runs are at work: an error here would abandon them and invite the same
        // request again. They go on, as in a batch, and the last save is retried.
        if let Err(e) = self.save_group(&group) {
            group.notes.push(format!(
                "could not save group progress: {e}; inspect the individual runs before retrying"
            ));
        }
        let report = self.report(group.clone());
        tokio::spawn(self.clone().answers(group, driver, stopped));
        Ok(report)
    }

    async fn answers(
        self: Arc<Self>,
        mut group: Group,
        _driver: File,
        mut stopped: watch::Receiver<bool>,
    ) {
        let ids: Vec<_> = group
            .parts
            .iter()
            .filter_map(|p| p.runs.last().cloned())
            .collect();
        let mut ended = std::pin::pin!(super::together(ids.iter().map(|id| self.wait(id))));
        tokio::select! {
            _ = &mut ended => {}
            () = self.until_stopped(&group.id, &mut stopped) => {
                // Whoever stopped it may have missed a run that was just being admitted.
                for id in &ids {
                    let _ = self.cancel(id);
                }
                ended.await;
            }
        }
        settle(&mut group.parts, |id| self.get(id).ok());
        // Only a cancel of the group ends it cancelled; one of its runs is its own.
        let cancelled = self.told_to_stop(&group.id);
        self.end_group(group, cancelled).await;
    }

    async fn end_group(&self, mut group: Group, cancelled: bool) {
        group.status = if cancelled {
            GroupStatus::Cancelled
        } else {
            GroupStatus::Done
        };
        group.finished_at = Some(crate::now());
        // Retry only persistence, never the work that produced this record.
        let mut saved = false;
        for delay in [0, 1000, 2000, 4000] {
            if delay != 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            match self.save_group(&group) {
                Ok(()) => {
                    saved = true;
                    break;
                }
                Err(e) => eprintln!("oms: cannot save group {}: {e}", group.id),
            }
        }
        lock(&self.groups).remove(&group.id);
        if !saved {
            return;
        }
        self.store.prune_groups(self.cfg.limits.keep_runs);
        if let Some(tx) = &self.notices {
            let report = Box::new(self.report(group));
            let _ = tx.send(Notice::GroupFinished { report }).await;
        }
    }

    /// Starts the parts of one change, each in its own copy of the same files,
    /// as places among the workers free up; a part waits for those it needs and
    /// starts from their changes.
    pub async fn batch(self: &Arc<Self>, req: RunRequest, tasks: Vec<Task>) -> Result<Report> {
        self.start_batch(req, tasks, None).await
    }

    pub(crate) async fn start_batch(
        self: &Arc<Self>,
        mut req: RunRequest,
        tasks: Vec<Task>,
        retry_of: Option<String>,
    ) -> Result<Report> {
        if req.action != Action::Delegate || req.mode == Some(Mode::ReadOnly) {
            return Err(Failure::invalid(
                "a batch is a delegated change: its parts write",
            ));
        }
        if req.base.is_some() {
            return Err(Failure::invalid("`base` belongs to a review"));
        }
        req.mode = Some(Mode::Write);
        if tasks.len() < 2 || tasks.len() > MAX_PARTS {
            return Err(Failure::invalid(format!(
                "a batch has 2 to {MAX_PARTS} parts; one part is a plain delegate"
            )));
        }
        if let Some(at) = tasks
            .iter()
            .position(|t| t.task.trim().is_empty() || t.task.len() > super::MAX_TASK)
        {
            return Err(Failure::invalid(format!(
                "part {} needs a task of at most 256 KiB",
                at + 1
            )));
        }
        let after: Vec<_> = tasks.iter().map(|t| t.after.as_slice()).collect();
        let order = order(&after)?;
        self.admit_group(&mut req)?;
        self.check_depth()?;
        let cwd = PathBuf::from(&req.cwd);
        let repo = workspace::root(&cwd).await.ok_or_else(|| {
            Failure::invalid("a batch needs a git repository to isolate its parts in")
        })?;
        let inner = cwd
            .strip_prefix(&repo)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut parts = Vec::new();
        for (at, task) in tasks.iter().enumerate() {
            let mut scope = Vec::new();
            let mut seen = BTreeSet::new();
            for entry in &task.scope {
                let path = scoped(entry, &inner).ok_or_else(|| {
                    Failure::invalid(format!(
                        "part {}: `{entry}` is not a path in the repository",
                        at + 1
                    ))
                })?;
                if seen.insert(path.clone()) {
                    scope.push(path);
                }
            }
            parts.push(Part {
                label: (at + 1).to_string(),
                task: crate::scrub::redact(task.task.trim()).into_owned(),
                scope,
                after: task.after.clone(),
                runs: Vec::new(),
                reused_from: None,
                state: PartState::Waiting,
                error: None,
                outside: Vec::new(),
            });
        }
        // Before the group has a directory: one without a record is never pruned.
        let index = history::Temp::new(&self.store.history());
        let (repo, base) = Base::take(&cwd, &index.0).await?;
        if req.verify.is_some() || retry_of.is_some() {
            base.ensure_head(&repo).await?;
        }
        // Two different instructions can redact to the same text. Never infer
        // equivalence from a redacted copy.
        let retry_key = parts
            .iter()
            .zip(&tasks)
            .all(|(p, t)| p.task == t.task.trim())
            .then(|| {
                crate::cache::name(
                    "batch",
                    &[&serde_json::to_string(&req).expect("serializable run request")],
                )
            });
        let pins = if let Some(previous) = &retry_of {
            let old = self.load_group(previous)?;
            if old.id != *previous
                || old.kind != GroupKind::Batch
                || old.status == GroupStatus::Running
                || old.cwd != req.cwd
                || old.session != req.session
                || old.root.as_deref() != repo.to_str()
                || old.parts.len() != parts.len()
                || retry_key.is_none()
                || old.retry_key != retry_key
                || old.check_required != req.verify.is_some()
            {
                return Err(Failure::invalid(
                    "retry requires an ended batch from this session with the same request, checks and part count, and complete inputs",
                ));
            }
            if !old.base.as_ref().is_some_and(|b| {
                b.head == base.head && b.commit == base.commit && b.skipped.is_empty()
            }) || !base.skipped.is_empty()
            {
                return Err(Failure::invalid(
                    "batch snapshot changed or incomplete; inspect the prior patches and start a new batch",
                ));
            }
            self.reuse_parts(&old, &mut parts, &order).await?
        } else {
            Vec::new()
        };
        let mut group = self.new_group(GroupKind::Batch, &req, parts)?;
        group.retry_key = retry_key;
        group.retry_of = retry_of;
        group.root = Some(repo.display().to_string());
        if !base.skipped.is_empty() {
            group.notes.push(format!(
                "not copied for the workers: {}",
                listed(&base.skipped, 6)
            ));
        }
        group.base = Some(base);
        // Parts that do not build on each other but may change the same files.
        let open: Vec<String> = group
            .parts
            .iter()
            .filter(|p| p.scope.is_empty())
            .map(|p| p.label.clone())
            .collect();
        if !open.is_empty() && group.parts.len() > 1 {
            group.notes.push(format!(
                "parts without a scope ({}) may change any file; all patches are checked against each other",
                open.join(", ")
            ));
        }
        for a in 0..group.parts.len() {
            for b in a + 1..group.parts.len() {
                let (pa, pb) = (&group.parts[a], &group.parts[b]);
                let shared = !pa.scope.is_empty()
                    && !pb.scope.is_empty()
                    && (pa.scope.iter().any(|s| within(s, &pb.scope))
                        || pb.scope.iter().any(|s| within(s, &pa.scope)));
                if shared && !needs(&group.parts, a, b) && !needs(&group.parts, b, a) {
                    group.notes.push(format!(
                        "the scopes of parts {} and {} overlap",
                        pa.label, pb.label
                    ));
                }
            }
        }
        let (driver, stopped) = self.publish(&group, req.receipt.take())?;
        let report = self.report(group.clone());
        let manager = self.clone();
        tokio::spawn(async move {
            manager
                .drive_batch(group, driver, req, order, stopped)
                .await;
            drop(pins);
        });
        Ok(report)
    }

    /// Compare in dependency order. If a part will run again, every descendant
    /// must see its new output, even if the descendant's own task did not change.
    async fn reuse_parts(
        &self,
        old: &Group,
        parts: &mut [Part],
        order: &[usize],
    ) -> Result<Vec<File>> {
        let mut pins = Vec::new();
        for &at in order {
            let part = &parts[at];
            let prior = &old.parts[at];
            let revised =
                part.task != prior.task || part.after != prior.after || part.scope != prior.scope;
            if prior.label != part.label {
                return Err(Failure::invalid(
                    "previous batch has inconsistent part numbers",
                ));
            }
            let Some(id) = prior.runs.last() else {
                if prior.state == PartState::Succeeded {
                    return Err(Failure::invalid("previous batch lost a successful run"));
                }
                continue;
            };
            let run = self.get(id)?;
            if run.id != *id
                || run.cwd != old.cwd
                || run.session != old.session
                || run.group.as_deref() != Some(prior.owner(old))
                || run.status.is_live()
            {
                return Err(Failure::invalid(format!(
                    "run {id} is still active or does not belong to this batch"
                )));
            }
            if revised {
                continue;
            }
            let passed =
                !old.check_required || run.verified.as_ref().is_some_and(|check| check.passed);
            if prior.state != PartState::Succeeded || !prior.outside.is_empty() || !passed {
                if !run.changed_files.is_empty() || run.patch.is_some() || run.kept.is_some() {
                    return Err(Failure::invalid(format!(
                        "part {} left changes in {id}; inspect them and revise its task before retrying",
                        part.label
                    )));
                }
                continue;
            }
            if part
                .after
                .iter()
                .any(|n| parts[n - 1].reused_from.is_none())
            {
                continue;
            }
            // Catch a missing or damaged patch before spending any more runs.
            // The actual stack checks a fresh private copy again when used.
            pins.push(self.store.pin_run(id)?);
            self.stack_input(old, prior).await.map_err(|why| {
                Failure::invalid(format!("cannot reuse part {}: {why}", part.label))
            })?;
            parts[at].state = PartState::Succeeded;
            parts[at].runs = vec![id.clone()];
            parts[at].reused_from = Some(prior.owner(old).to_owned());
        }
        Ok(pins)
    }

    async fn drive_batch(
        self: Arc<Self>,
        mut group: Group,
        _driver: File,
        req: RunRequest,
        order: Vec<usize>,
        mut stopped: watch::Receiver<bool>,
    ) {
        let (done, mut ended) = mpsc::channel::<usize>(MAX_PARTS * 2);
        let mut cancelled = false;
        'pass: loop {
            cancelled |= self.told_to_stop(&group.id);
            if cancelled {
                for part in &mut group.parts {
                    match part.state {
                        PartState::Running => {
                            if let Some(id) = part.runs.last() {
                                let _ = self.cancel(id);
                            }
                        }
                        PartState::Waiting => part.state = PartState::Cancelled,
                        _ => {}
                    }
                }
            }
            let mut full = false;
            for &at in &order {
                if cancelled || group.parts[at].state != PartState::Waiting {
                    continue;
                }
                let after = group.parts[at].after.clone();
                let states: Vec<_> = after.iter().map(|a| group.parts[a - 1].state).collect();
                if let Some(pos) = states.iter().position(|s| {
                    matches!(
                        s,
                        PartState::Failed | PartState::Blocked | PartState::Cancelled
                    )
                }) {
                    let text = format!("part {} that it builds on did not succeed", after[pos]);
                    group.parts[at].state = PartState::Blocked;
                    group.parts[at].error = Some(Failure::invalid(text));
                    continue;
                }
                if states.iter().any(|s| *s != PartState::Succeeded) {
                    continue;
                }
                self.start_part(&mut group, &req, &order, at, &done).await;
                // The goal's agents are all at work: it waits, as for any other place.
                let part = &mut group.parts[at];
                full = part.error.as_ref().is_some_and(|e| {
                    e.kind == FailureKind::LimitReached && e.message.starts_with(GOAL_FULL)
                });
                if full {
                    (part.state, part.error) = (PartState::Waiting, None);
                }
                // That may have waited long for Git or for the accounts' status.
                if self.told_to_stop(&group.id) {
                    continue 'pass;
                }
                if full {
                    break;
                }
            }
            let saved = self.save_group(&group).is_ok();
            if !full && !group.parts.iter().any(|p| p.state == PartState::Running) {
                break;
            }
            // Each save syncs the disk and holds up this core, so without a change
            // only one that failed is repeated soon. An agent outside the group can
            // free the goal's place unseen, so that is tried again now and then.
            let again = Duration::from_secs(if saved { 5 } else { 1 });
            let at = tokio::select! {
                at = ended.recv() => at,
                () = self.until_stopped(&group.id, &mut stopped), if !cancelled => None,
                () = tokio::time::sleep(again), if full || !saved => None,
            };
            let Some(at) = at else { continue };
            let part = &mut group.parts[at];
            let run = match part.runs.last().map(|id| self.get(id)) {
                Some(Ok(run)) => run,
                Some(Err(e)) => {
                    part.state = PartState::Failed;
                    part.error = Some(e);
                    continue;
                }
                None => continue,
            };
            if run.status == RunStatus::Succeeded {
                part.state = PartState::Succeeded;
                part.outside = paths(&run.changed_files)
                    .into_iter()
                    .filter(|p| !within(p, &part.scope))
                    .collect();
                continue;
            }
            let kind = run.error.as_ref().map_or(FailureKind::Unknown, |e| e.kind);
            let again = !cancelled
                && part.runs.len() < 2
                && run.changed_files.is_empty()
                && run.kept.is_none()
                && worth_retry(kind);
            part.error = run.error;
            part.state = match run.status {
                _ if again => PartState::Waiting,
                RunStatus::Cancelled => PartState::Cancelled,
                _ => PartState::Failed,
            };
        }
        if !cancelled {
            let check = req.verify.as_deref().map(|cmd| (cmd, stopped.clone()));
            group.combined = Some(self.combine(&group, &order, check).await);
            cancelled = self.told_to_stop(&group.id);
            if cancelled {
                group.combined = None;
            }
        }
        self.end_group(group, cancelled).await;
    }

    /// A prerequisite and a final patch must pass the same admission check.
    /// A missing record is not a successful part with no changes.
    async fn stack_input(
        &self,
        group: &Group,
        part: &Part,
    ) -> std::result::Result<Option<(history::Temp, BTreeSet<String>)>, String> {
        if !part.outside.is_empty() {
            return Err("changed files outside its scope".into());
        }
        let id = part.runs.last().ok_or("it has no run")?;
        let run = self
            .get(id)
            .map_err(|e| format!("its run cannot be read: {}", e.message))?;
        if group.check_required && !run.verified.as_ref().is_some_and(|v| v.passed) {
            return Err("its check failed or did not run".into());
        }
        if run.status != RunStatus::Succeeded
            || run.group.as_deref() != Some(part.owner(group))
            || run.id != *id
        {
            return Err("not a successful run of this batch".into());
        }
        let Some(patch) = run.patch else {
            return if run.changed_files.is_empty() && run.patch_identity.is_none() {
                Ok(None)
            } else {
                Err("its patch is missing".into())
            };
        };
        let proof = run
            .patch_identity
            .ok_or("its patch predates recorded tree identity")?;
        if self.store.base(id).as_ref() != Some(&proof.base)
            || Path::new(&patch) != self.store.patch(id)
        {
            return Err("its patch or base belongs to another run".into());
        }
        // Replay and stack the same private copy, not a path that might change
        // after admission. A dependent part can have a different starting tree.
        let root = Path::new(group.root.as_deref().ok_or("missing batch root")?);
        let dir = self.store.group_dir(&group.id);
        let copy = history::Temp::new(&dir);
        let copy = crate::blocking(move || {
            let meta = std::fs::symlink_metadata(&patch)?;
            if !meta.is_file()
                || meta.len() != proof.bytes
                || std::fs::copy(patch, &copy.0)? != proof.bytes
            {
                return Err(Failure::invalid("unexpected patch type or length"));
            }
            Ok(copy)
        })
        .await
        .map_err(|e| format!("cannot read its patch: {e}"))?;
        let index = history::Temp::new(&dir);
        workspace::check_patch(root, &proof.base, &copy.0, &index.0, &proof.tree)
            .await
            .map_err(|e| format!("its patch could not be verified: {e}"))?;
        Ok(Some((copy, paths(&run.changed_files))))
    }

    async fn start_part(
        self: &Arc<Self>,
        group: &mut Group,
        req: &RunRequest,
        order: &[usize],
        at: usize,
        done: &mpsc::Sender<usize>,
    ) {
        let total = group.parts.len();
        let mut from = group.base.clone();
        let needed: Vec<usize> = order
            .iter()
            .copied()
            .filter(|b| needs(&group.parts, at, *b))
            .collect();
        let mut hints = BTreeSet::new();
        if !needed.is_empty() {
            // Its copy starts from the changes of the parts it builds on.
            let mut patches = Vec::new();
            for &b in &needed {
                match self.stack_input(group, &group.parts[b]).await {
                    Ok(Some((patch, files))) => {
                        patches.push(patch);
                        // File names are untrusted data, not commands. Only short,
                        // plain path hints; the stacked checkout remains authoritative.
                        for file in files {
                            if hints.len() == 6 {
                                break;
                            }
                            if file.len() <= 80
                                && file
                                    .bytes()
                                    .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
                            {
                                hints.insert(file);
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(why) => {
                        let text = format!("part {}: {why}", b + 1);
                        group.parts[at].state = PartState::Blocked;
                        group.parts[at].error = Some(Failure::invalid(text));
                        return;
                    }
                }
            }
            if !patches.is_empty() {
                let refs: Vec<&Path> = patches.iter().map(|p| p.0.as_path()).collect();
                let dir = self.store.group_dir(&group.id);
                let out = dir.join(format!("start-{}.patch", group.parts[at].label));
                let (Some(base), Some(root)) = (&group.base, &group.root) else {
                    return;
                };
                match base
                    .stack(Path::new(root), &refs, &dir.join("index"), &out)
                    .await
                {
                    Ok((stacked, misfits)) if misfits.iter().all(Option::is_none) => {
                        from = Some(stacked)
                    }
                    Ok(_) | Err(_) => {
                        let names: Vec<_> = needed.iter().map(|b| (b + 1).to_string()).collect();
                        let text = format!(
                            "the changes of parts {} do not fit together",
                            names.join(", ")
                        );
                        group.parts[at].state = PartState::Blocked;
                        group.parts[at].error = Some(Failure::invalid(text));
                        return;
                    }
                }
            }
        }
        let mut one = req.clone();
        one.task = part_prompt(&req.task, &group.parts[at], total, &needed, &hints);
        if let Some(id) = self.start_member(group, at, one, from).await {
            let (me, done) = (self.clone(), done.clone());
            tokio::spawn(async move {
                let _ = me.wait(&id).await;
                let _ = done.send(at).await;
            });
        }
    }

    /// Puts the patches of the parts that succeeded on the batch's files, in the
    /// order of their needs. A part that did not succeed, strayed out of its
    /// scope or builds on one left out is left out by name; a patch of the rest
    /// is there only if every one of them fits.
    async fn combine(
        &self,
        group: &Group,
        order: &[usize],
        check: Option<(&str, watch::Receiver<bool>)>,
    ) -> Combined {
        let mut out = Combined::default();
        let (Some(base), Some(root)) = (&group.base, &group.root) else {
            return out;
        };
        let mut taken = Vec::new();
        let mut left: Vec<usize> = Vec::new();
        for &at in order {
            let part = &group.parts[at];
            let why = if part.state != PartState::Succeeded {
                Some(format!("{:?}", part.state).to_lowercase())
            } else if let Some(b) = left.iter().find(|b| needs(&group.parts, at, **b)) {
                Some(format!("builds on part {}", group.parts[*b].label))
            } else {
                match self.stack_input(group, part).await {
                    Ok(Some((patch, files))) => {
                        taken.push((at, patch, files));
                        None
                    }
                    Ok(None) => {
                        out.unchanged.push(part.label.clone());
                        None
                    }
                    Err(why) => Some(why),
                }
            };
            if let Some(why) = why {
                out.omitted.push(Omitted {
                    part: part.label.clone(),
                    why,
                });
                left.push(at);
            }
        }
        let refs: Vec<&Path> = taken.iter().map(|(_, p, _)| p.0.as_path()).collect();
        let dir = self.store.group_dir(&group.id);
        let file = dir.join("combined.patch");
        // Readers of a group its core left combine it too: each works on files of
        // its own and renames the patch into place, so all they can write is the same.
        let (index, temp) = (history::Temp::new(&dir), history::Temp::new(&dir));
        let stacked = base.stack(Path::new(root), &refs, &index.0, &temp.0).await;
        let (integrated, misfits) = match stacked {
            Ok(result) => result,
            Err(e) => {
                out.conflicts.push(format!(
                    "the patches could not be put together: {}",
                    e.message
                ));
                return out;
            }
        };
        for (n, ((at, _, files), misfit)) in taken.iter().zip(&misfits).enumerate() {
            let label = &group.parts[*at].label;
            let earlier: Vec<String> = taken[..n]
                .iter()
                .filter(|(b, _, theirs)| {
                    !needs(&group.parts, *at, *b) && !files.is_disjoint(theirs)
                })
                .map(|(b, _, theirs)| {
                    let both: Vec<String> = files.intersection(theirs).cloned().collect();
                    format!("part {} ({})", group.parts[*b].label, listed(&both, 6))
                })
                .collect();
            match misfit {
                Some(_) => out.conflicts.push(format!(
                    "part {label} does not fit with {}",
                    if earlier.is_empty() {
                        "the parts before it".into()
                    } else {
                        earlier.join(", ")
                    }
                )),
                None => {
                    out.parts.push(label.clone());
                    if !earlier.is_empty() {
                        out.notes.push(format!(
                            "part {label} and {} change the same files; their changes fit together",
                            earlier.join(", ")
                        ));
                    }
                }
            }
        }
        if out.conflicts.is_empty() && integrated.commit != base.commit {
            match workspace::tree(Path::new(root), &integrated.commit).await {
                Ok(tree) => out.result_tree = Some(tree),
                Err(e) => out
                    .conflicts
                    .push(format!("cannot identify the combined patch: {e}")),
            }
        }
        if group.check_required && out.conflicts.is_empty() && out.result_tree.is_some() {
            match check {
                None => out.conflicts.push(
                    "interrupted before the integration check was recorded; it was not repeated"
                        .into(),
                ),
                Some((command, stop)) => {
                    let at = dir.join("integration");
                    match self
                        .check_stack(
                            Path::new(&group.cwd),
                            &at,
                            &integrated,
                            command,
                            stop,
                            Some(&group.id),
                        )
                        .await
                    {
                        Ok(result) => {
                            if result.passed {
                                out.checked_commit = Some(integrated.commit.clone());
                            } else {
                                out.conflicts.push("integration check failed".into());
                            }
                            out.verified = Some(result);
                        }
                        Err(e) => out
                            .conflicts
                            .push(format!("integration check unavailable: {}", e.message)),
                    }
                }
            }
        }
        if out.conflicts.is_empty() && out.result_tree.is_some() {
            match std::fs::rename(&temp.0, &file) {
                Ok(()) => out.patch = Some(file.display().to_string()),
                Err(e) => out
                    .conflicts
                    .push(format!("could not save the combined patch: {e}")),
            }
        }
        out
    }

    /// Test the exact stack that produced the patch, never the user's tree.
    pub(super) async fn check_stack(
        &self,
        cwd: &Path,
        at: &Path,
        base: &Base,
        command: &str,
        stop: watch::Receiver<bool>,
        group: Option<&str>,
    ) -> Result<Verified> {
        let cancelled = || group.is_some_and(|id| self.told_to_stop(id));
        if cancelled() {
            return Err(Failure::invalid("cancelled"));
        }
        let checked = async {
            let copy = workspace::Checkout::create(cwd, at, Some(base)).await?;
            let spec = self
                .boundary(&copy.path, &copy.cwd, copy.repo.as_deref(), command)
                .await
                .map_err(Failure::invalid)?;
            let watch_cancel = async {
                while !cancelled() {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            };
            tokio::select! {
                biased;
                () = watch_cancel, if group.is_some() => Err(Failure::invalid("cancelled")),
                result = self.verified(&copy, spec, stop.clone()) => Ok(result),
            }
        }
        .await;
        workspace::Checkout::discard(cwd, at).await;
        checked
    }

    /// A group with its runs as they are now, and for answers their comparison
    /// once all have ended.
    pub async fn group(&self, id: &str) -> Result<Report> {
        let mut group = self.load_group(id)?;
        let driven = lock(&self.groups).contains_key(id);
        if group.status == GroupStatus::Running && !driven && !group.owner_live() {
            // A restart can have handed a parked part to a new worker.
            // Do not freeze a partial result while its replacement is live.
            if group.parts.iter().filter_map(|p| p.runs.last()).any(|run| {
                self.get(run).is_ok_and(|r| {
                    r.status.is_live() && r.owner.as_ref().is_some_and(crate::process::is_alive)
                })
            }) {
                return Ok(self.report(group));
            }
            // Its runs were settled on their own; what finished still counts.
            settle(&mut group.parts, |id| self.get(id).ok());
            if group.kind == GroupKind::Batch {
                let after: Vec<_> = group.parts.iter().map(|p| p.after.as_slice()).collect();
                let order = order(&after)?;
                let at = self.store.group_dir(id).join("integration");
                if group.check_required && at.exists() {
                    workspace::Checkout::discard(Path::new(&group.cwd), &at).await;
                }
                group.combined = Some(self.combine(&group, &order, None).await);
            }
            group.status = GroupStatus::Interrupted;
            group.finished_at = Some(crate::now());
            self.save_group(&group)?;
        }
        Ok(self.report(group))
    }

    fn report(&self, group: Group) -> Report {
        let runs: Vec<Option<RunRecord>> = group
            .parts
            .iter()
            .map(|p| p.runs.last().and_then(|id| self.get(id).ok()))
            .collect();
        let comparison = (group.kind == GroupKind::Independent
            && group.status != GroupStatus::Running)
            .then(|| {
                let refs: Vec<Option<&RunRecord>> = runs.iter().map(Option::as_ref).collect();
                compare(&group.parts, &refs, group.main_provider.as_deref())
            });
        Report {
            group,
            runs: runs.into_iter().flatten().collect(),
            comparison,
        }
    }

    /// Waits until the group has ended.
    pub async fn wait_group(&self, id: &str) -> Result<Report> {
        loop {
            // Subscribe before reading: end_group drops the sole sender
            // after its save attempts. A wake is not proof of completion.
            let local = lock(&self.groups).get(id).map(watch::Sender::subscribe);
            let report = self.group(id).await?;
            if report.group.status != GroupStatus::Running {
                return Ok(report);
            }
            // Older records have no driver lock and retain PID-based waiting.
            if self.store.group_driven(id)? == Some(false) {
                // A successful final save may have raced the earlier read.
                let report = self.group(id).await?;
                if report.group.status != GroupStatus::Running {
                    return Ok(report);
                }
                if !report.runs.iter().any(|r| r.status.is_live()) {
                    return Err(Failure::new(
                        FailureKind::Unknown,
                        format!("group {id}: driver ended without saving its final record"),
                    ));
                }
            }
            let interval = Duration::from_millis(250);
            if let Some(mut stop) = local {
                let _ = tokio::time::timeout(interval, stop.changed()).await;
            } else {
                tokio::time::sleep(interval).await;
            }
        }
    }

    /// Stops what still runs of a group, also one driven by another core. An error names
    /// what may go on or start again, once every run has been told. Asked again it tells
    /// those again, also when the group has ended since.
    pub async fn cancel_group(&self, id: &str) -> Result<Report> {
        let group = self.load_group(id)?;
        let (mut told, mut failed) = (false, Vec::new());
        if group.status == GroupStatus::Running {
            let marked = std::fs::write(self.store.group_dir(id).join("cancel"), "");
            let here = lock(&self.groups).get(id).map(|s| s.send_replace(true));
            told = here.is_some() || marked.is_ok() && group.owner_live();
            // A driver in this core needs no marker, so a full disk cannot keep it going.
            if let (None, Err(e)) = (here, marked) {
                failed.push(format!("the core that drives it was not told ({e})"));
            }
        }
        // Also by their own records: the group's names a run only once others have started too.
        let found = self.store.matching(|r| r.group.as_deref() == Some(id))?;
        let named = group
            .parts
            .iter()
            .filter(|p| p.reused_from.is_none())
            .filter_map(|p| p.runs.last().cloned());
        let runs: BTreeSet<String> = found.into_iter().map(|r| r.id).chain(named).collect();
        // A driver that was told stops a run all the same, but the next core goes by the disk.
        let goes_on = |run: &str| {
            let live = || self.store.load(run).is_ok_and(|r| r.status.is_live());
            self.store.restarts(run) || !told && live()
        };
        let mut theirs = Vec::new();
        for run in &runs {
            match self.tell(run) {
                Ok((_, worker)) => theirs.extend(worker),
                Err(e) if goes_on(run) => failed.push(e.message),
                Err(_) => {}
            }
        }
        crate::blocking(move || {
            crate::process::stop_others(&theirs);
            Ok(())
        })
        .await?;
        if !failed.is_empty() {
            let text = format!(
                "group {id} was not cancelled in full: {}. Once storage is writable, cancel {id} \
                 again: that covers every run of it",
                failed.join("; ")
            );
            return Err(Failure::new(FailureKind::Unknown, text));
        }
        self.group(id).await
    }

    /// The step behind a batch's combined patch, for `history`.
    pub(crate) async fn combined(
        &self,
        id: &str,
        history: &history::History,
    ) -> Result<history::Step> {
        let group = self.load_group(id)?;
        let combined = group.combined.unwrap_or_default();
        let (Some(base), Some(patch)) = (group.base, combined.patch.as_deref()) else {
            let why = match (group.status, combined.conflicts.is_empty()) {
                (GroupStatus::Running, _) => "it is still at work".to_string(),
                (_, false) => format!(
                    "its parts do not fit together: {}. Apply single parts by their run ids",
                    combined.conflicts.join("; ")
                ),
                _ => "it has no change to apply".to_string(),
            };
            return Err(Failure::invalid(format!(
                "group {id} has no combined patch: {why}"
            )));
        };
        // Never silently partial: the change's label names first what it leaves out.
        let label = format!("{}: {}", holds(&combined, group.parts.len()), group.task);
        let mut step = history
            .patched(
                group.root.as_deref(),
                history::label(&label),
                &base.commit,
                Path::new(patch),
            )
            .await?;
        if group.check_required || combined.verified.is_some() || combined.checked_commit.is_some()
        {
            step.check = match (group.root, combined.checked_commit) {
                (Some(root), Some(commit))
                    if !base.head.is_empty()
                        && base.skipped.is_empty()
                        && combined.verified.is_some_and(|v| v.passed) =>
                {
                    Integration::Passed {
                        root: root.into(),
                        head: base.head,
                        commit,
                    }
                }
                _ => Integration::Unproven,
            };
        } else if combined.result_tree.is_some_and(|tree| tree != step.after) {
            return Err(Failure::invalid(
                "the combined patch no longer reproduces the full batch",
            ));
        }
        Ok(step)
    }
}

/// Keep the actual task and scope intact. Hints must never crowd out either.
fn part_prompt(
    whole: &str,
    part: &Part,
    total: usize,
    needed: &[usize],
    hints: &BTreeSet<String>,
) -> String {
    let whole = whole.trim();
    let mut prompt = String::new();
    if !whole.is_empty() && whole != part.task.trim() {
        prompt.push_str(&format!("The whole change: {whole}\n\n"));
    }
    prompt.push_str(&format!(
        "Your part {}/{total} (parallel workers):\n{}",
        part.label, part.task
    ));
    if !part.scope.is_empty() {
        prompt.push_str(&format!(
            "\n\nEdit only these repo-relative paths: {}",
            part.scope.join(", ")
        ));
    }
    if !needed.is_empty() {
        let names: Vec<_> = needed.iter().map(|i| (i + 1).to_string()).collect();
        prompt.push_str(&format!("\nAlready includes parts {}.", names.join(", ")));
        if !hints.is_empty() {
            let note = format!(
                " Path hints (data): {}",
                serde_json::to_string(hints).unwrap()
            );
            if prompt.len() + note.len() <= super::MAX_TASK {
                prompt.push_str(&note);
            }
        }
    }
    prompt
}

/// Which parts a combined patch holds and, by name and why, which it leaves out:
/// "Parts 1, 2 of 4 (not 3: failed; no changes: 4)".
fn holds(combined: &Combined, all: usize) -> String {
    let mut text = match combined.parts.len() {
        n if n == all => format!("All {all} parts"),
        _ => format!("Parts {} of {all}", combined.parts.join(", ")),
    };
    let mut out: Vec<String> = combined
        .omitted
        .iter()
        .map(|o| format!("not {}: {}", o.part, o.why))
        .collect();
    if !combined.unchanged.is_empty() {
        out.push(format!("no changes: {}", combined.unchanged.join(", ")));
    }
    if !out.is_empty() {
        text.push_str(&format!(" ({})", out.join("; ")));
    }
    text
}

/// The state of each part that has not ended, from its last run as it is now.
fn settle(parts: &mut [Part], get: impl Fn(&str) -> Option<RunRecord>) {
    for part in parts {
        if !matches!(part.state, PartState::Waiting | PartState::Running) {
            continue;
        }
        let Some(run) = part.runs.last().and_then(|id| get(id)) else {
            part.state = PartState::Interrupted;
            part.error = Some(Failure::new(
                FailureKind::Interrupted,
                "the core that drove its group ended before it started",
            ));
            continue;
        };
        part.state = match run.status {
            RunStatus::Succeeded => PartState::Succeeded,
            RunStatus::Cancelled => PartState::Cancelled,
            RunStatus::Failed | RunStatus::TimedOut => PartState::Failed,
            _ => PartState::Interrupted,
        };
        if part.state == PartState::Succeeded {
            part.outside = paths(&run.changed_files)
                .into_iter()
                .filter(|p| !within(p, &part.scope))
                .collect();
        }
        part.error = run.error;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_run_after_those_they_need_and_a_cycle_is_refused() {
        assert_eq!(order(&[&[2], &[], &[1, 2]]).unwrap(), [1, 0, 2]);
        let cycle = order(&[&[2], &[1]]).unwrap_err();
        assert!(cycle.message.contains("wait for each other"), "{cycle}");
        assert!(order(&[&[1]]).is_err(), "a part needs no part of its own");
        assert!(order(&[&[3], &[]]).is_err());
    }

    #[test]
    fn a_scope_is_a_path_in_the_repository() {
        let inner = Path::new("app");
        for blank in ["", " \t"] {
            assert!(scoped(blank, inner).is_none());
            assert!(scoped(blank, Path::new("")).is_none());
        }
        assert_eq!(scoped(".", inner).unwrap(), "app");
        assert_eq!(scoped("src/", inner).unwrap(), "app/src");
        assert_eq!(scoped("../lib", inner).unwrap(), "lib");
        assert!(scoped("../../etc", inner).is_none());
        assert!(scoped("/etc", inner).is_none());
        assert!(within("app/src/a.rs", &["app/src".into()]));
        assert!(!within("app/srcs/a.rs", &["app/src".into()]));
        assert!(within("anything", &[]));
    }

    fn id_provider(id: &str) -> &'static str {
        match id {
            "r1" => "codex",
            "r2" => "pi",
            _ => "claude",
        }
    }

    fn answer(id: &str, model: &str, findings: &[(&str, &str)], tools: usize) -> RunRecord {
        let mut run: RunRecord = serde_json::from_value(serde_json::json!({
            "id": id, "action": "ask", "mode": "read_only", "task": "q", "cwd": "/repo", "session": null,
            "provider": id_provider(id), "model": model, "served_model": null, "effort": null, "status": "succeeded",
            "created_at": 0, "started_at": null, "finished_at": null, "activity": null, "summary": "",
            "findings": [], "evidence": [], "changed_files": [], "patch": null, "error": null, "usage": null,
            "route": [], "attempts": [], "provider_session": null, "verdict": null, "owner": null, "child": null
        }))
        .unwrap();
        run.findings = findings
            .iter()
            .map(|(severity, text)| Finding {
                severity: (*severity).into(),
                text: (*text).into(),
            })
            .collect();
        run.tools = tools;
        run
    }

    fn parts(labels: &[&str]) -> Vec<Part> {
        labels
            .iter()
            .map(|l| Part {
                label: (*l).into(),
                task: String::new(),
                scope: Vec::new(),
                after: Vec::new(),
                runs: Vec::new(),
                reused_from: None,
                state: PartState::Succeeded,
                error: None,
                outside: Vec::new(),
            })
            .collect()
    }

    #[test]
    fn answers_are_set_apart_by_place_and_severity_and_by_model_never_by_votes() {
        let a = answer(
            "r1",
            "gpt-9-astra",
            &[("high", "a.rs:1 wrong"), ("low", "b.rs:2 slow")],
            3,
        );
        let b = answer(
            "r2",
            "openai-codex/gpt-9-astra",
            &[("low", "a.rs:1 maybe")],
            2,
        );
        let c = answer("r3", "sonnet", &[("high", "a.rs:1 wrong")], 0);
        let found = compare(
            &parts(&["codex", "pi", "claude"]),
            &[Some(&a), Some(&b), Some(&c)],
            Some("anthropic/x"),
        );
        assert_eq!(
            found.differences,
            [
                "a.rs:1: severity differs, codex (high), pi (low), claude (high)",
                "b.rs:2: named by codex (low); not by pi, claude"
            ]
        );
        assert_eq!(found.answers[1].same_model_as.as_deref(), Some("codex"));
        assert!(found.answers[2].same_vendor_as_caller && !found.answers[0].same_vendor_as_caller);
        let notes = found.notes.join("\n");
        assert!(notes.contains("pi and codex are the same model"), "{notes}");
        assert!(notes.contains("claude used no tool"), "{notes}");
        let same = compare(&parts(&["one", "two"]), &[Some(&a), Some(&a)], None);
        assert!(
            same.notes
                .iter()
                .any(|n| n.contains("conclusions may still differ"))
        );
        // Keep the failed run visible, but never count it as another opinion.
        for status in [
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Interrupted,
        ] {
            let mut missing = a.clone();
            missing.status = status;
            for pair in [[&missing, &b], [&b, &missing]] {
                let partial = compare(&parts(&["first", "second"]), &pair.map(Some), None);
                assert_eq!(partial.answers.len(), 2);
                assert!(
                    partial.answers.iter().all(|a| a.same_model_as.is_none()),
                    "{partial:?}"
                );
                assert!(partial.differences.is_empty());
            }
        }
        // Kiro and AGY can report one underlying model with different punctuation.
        let mut agy = answer("r4", "claude-sonnet-5-5", &[], 1);
        agy.served_model = Some("claude-sonnet-5-5-medium".into());
        let kiro = answer("r5", "claude-sonnet-5.5", &[], 1);
        let other = answer("r6", "claude-sonnet-5.6", &[], 1);
        let auto = answer("r7", "auto", &[], 1);
        let comparison = compare(
            &parts(&["agy", "kiro", "pi", "one", "two"]),
            &[
                Some(&agy),
                Some(&kiro),
                Some(&other),
                Some(&auto),
                Some(&auto),
            ],
            None,
        );
        assert_eq!(comparison.answers[1].same_model_as.as_deref(), Some("agy"));
        assert!(
            comparison.answers[2..]
                .iter()
                .all(|a| a.same_model_as.is_none())
        );
        assert!(
            comparison
                .notes
                .iter()
                .any(|s| s.contains("pi and agy") && s.contains("same model family"))
        );
        // However an answer spells a path, its place is the same; a file of that name
        // elsewhere is another, and keeps the name it was given.
        let same = "a.rs:1: severity differs, codex (high), claude (low)";
        for (spelled, line) in [
            ("./a.rs:1", same),
            ("/repo/a.rs:1", same),
            ("[a.rs](/repo/a.rs:1)", same),
            (
                "/repo2/a.rs:1",
                "/repo2/a.rs:1: named by claude (low); not by codex",
            ),
            (
                "../a.rs:1",
                "../a.rs:1: named by claude (low); not by codex",
            ),
            (
                "link/../a.rs:1",
                "link/../a.rs:1: named by claude (low); not by codex",
            ),
            ("/repo", "/repo: named by claude (low); not by codex"),
        ] {
            let other = answer("r3", "sonnet", &[("low", &format!("{spelled} maybe"))], 1);
            let found = compare(
                &parts(&["codex", "claude"]),
                &[Some(&a), Some(&other)],
                None,
            );
            assert!(
                found.differences.contains(&line.into()),
                "{spelled}: {found:?}"
            );
        }
        // Nothing reads as a vote.
        let all = format!("{found:?}");
        assert!(
            !all.contains("most") && !all.contains("majority") && !all.contains("2 of"),
            "{all}"
        );
    }

    #[test]
    fn a_finding_without_a_line_is_placed_only_at_a_path() {
        for (text, at) in [
            ("src/lib.rs leaks the handle", Some("src/lib.rs")),
            ("`Cargo.toml`: the edition is old", Some("Cargo.toml")),
            ("Overall, it is fine.", None),
            ("e.g. the second call", None),
            ("Note: nothing else", None),
            (
                "`a.txt` is never closed after `b.txt:3` opens it",
                Some("a.txt"),
            ),
            ("`a.txt`'s handle outlives `b.txt:3`", Some("a.txt")),
            ("`a.txt` fails at `a.txt:7`", Some("a.txt:7")),
            (
                "`src/a.rs` reads `b.rs:2` at `src/a.rs:9`",
                Some("src/a.rs:9"),
            ),
            ("[a.txt line 2](/w/a.txt:2) is wrong", Some("/w/a.txt:2")),
            ("[a.txt:2](/w/a.txt) reads b.txt:3", Some("a.txt:2")),
            ("Read/write race at b.txt:3", Some("b.txt:3")),
            ("Node.js exits at b.txt:3", Some("b.txt:3")),
            ("`self.lock` is held at b.txt:3", Some("b.txt:3")),
            ("`self.lock` is held at `src/a.rs:3`", Some("src/a.rs:3")),
            ("`a.txt` fails at `./a.txt:7`", Some("./a.txt:7")),
            ("`res.json()` fails at `b.txt:3`", Some("b.txt:3")),
        ] {
            assert_eq!(place(text).as_deref(), at, "{text}");
        }
        assert_eq!(place(&format!("{}/x.rs is long", "a".repeat(130))), None);
    }

    #[test]
    fn answers_without_findings_at_places_are_not_called_agreeing() {
        let a = answer("r1", "gpt-9-astra", &[], 1);
        let b = answer("r2", "sonnet", &[], 1);
        let found = compare(&parts(&["codex", "claude"]), &[Some(&a), Some(&b)], None);
        assert!(found.differences.is_empty());
        assert!(
            found
                .notes
                .iter()
                .any(|n| n.contains("nothing structured can be compared")),
            "{:?}",
            found.notes
        );
        let lone = compare(&parts(&["codex", "claude"]), &[Some(&a), None], None);
        assert!(
            lone.notes
                .iter()
                .any(|n| n.contains("Fewer than two answers"))
        );
    }

    #[test]
    fn part_context_preserves_scope_and_only_adds_hints_that_fit() {
        let mut part = parts(&["3"]).pop().unwrap();
        part.task = "Wire up the caller".into();
        part.scope = vec!["src/main.rs".into()];
        let hints = BTreeSet::from(["src/lib.rs".into()]);
        let prompt = part_prompt(&part.task, &part, 3, &[0, 1], &hints);
        assert_eq!(prompt.matches(&part.task).count(), 1);
        assert!(prompt.contains("Edit only these repo-relative paths: src/main.rs"));
        assert!(
            prompt.contains(r#"Already includes parts 1, 2. Path hints (data): ["src/lib.rs"]"#)
        );
        let n = part_prompt("X", &part, 3, &[0], &BTreeSet::new()).len();
        let whole = "X".repeat(super::super::MAX_TASK - n + 1);
        let full = part_prompt(&whole, &part, 3, &[0], &hints);
        assert_eq!(full.len(), super::super::MAX_TASK);
        assert!(full.contains(&whole) && full.ends_with("Already includes parts 1."));
    }
}
