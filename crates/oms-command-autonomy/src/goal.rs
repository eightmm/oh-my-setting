//! Bounded goal driving and restartable exact-tree commit publication.
use crate::cli::Args;
use crate::planning::{ProviderWall, invoke};
use crate::storage::{Context, MAX_FILE, PROGRESS};
use crate::{Error, Output, Result, adaptive, checkpoint, require, value, verify};
use oms_command_plan::{Action, Request};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct Progress {
    pub head: String,
    pub tree: String,
    pub accept: String,
    pub closed: u64,
    pub receipts: u64,
    pub stalled: u64,
}
pub fn progress(current: &Progress, previous: Option<&Progress>) -> Value {
    let Some(before) = previous else {
        return json!({"head_changed": false, "tree_changed": false, "accept_changed": false, "tasks_closed": 0, "receipts_new": 0, "stalled_cycles": 0});
    };
    let closed = current.closed.saturating_sub(before.closed);
    json!({"head_changed": current.head != before.head, "tree_changed": current.tree != before.tree, "accept_changed": current.accept != before.accept, "tasks_closed": closed, "receipts_new": current.receipts.saturating_sub(before.receipts), "stalled_cycles": if current.tree != before.tree || closed > 0 { 0 } else { before.stalled.saturating_add(1) }})
}
pub fn lifecycle(packet: &[u8], verification: &str, overlay: Option<&Value>) -> Value {
    let status = oms_command_task::packet::metadata(packet, "status")
        .and_then(|s| std::str::from_utf8(s).ok())
        .unwrap_or("active");
    let mut evidence = json!({"record": "task-packet", "task_status": status, "verification": verification, "rule": "not-verified-fresh"});
    let state = if status == "verified" && verification == "fresh" {
        evidence["rule"] = "verified-fresh".into();
        "achieved"
    } else if !["active", "verified"].contains(&status) {
        evidence["rule"] = "unmapped-status".into();
        "unknown"
    } else if let Some(park) = overlay {
        evidence["record"] = "goal-drive".into();
        evidence["park"] = park.clone();
        match value::text(park, "reason") {
            "cycles-exhausted" | "tasks-exhausted" | "replan-budget-used" => "budget-limited",
            "stuck"
            | "acceptance-vacuous"
            | "acceptance-command-error"
            | "acceptance-command-changed" => "unmet",
            _ => "paused",
        }
    } else {
        "pursuing"
    };
    json!({"state": state, "evidence": evidence})
}
fn task(ctx: &Context<'_>, id: &str) -> Result<Value> {
    value::parse(
        &ctx.action(&Request::new(Action::Show).with("id", id))?
            .stdout,
    )
}
fn guard(ctx: &Context<'_>, expected_ref: &str) -> Result<()> {
    ctx.plan()?.git().guard()?;
    if !expected_ref.is_empty() {
        require(
            ctx.git(&["symbolic-ref", "--quiet", "HEAD"])? == expected_ref,
            "expected work ref changed",
        )?;
    }
    Ok(())
}

pub(crate) fn candidate_cancelled(plan: &Value, contract: Option<&str>) -> bool {
    contract.is_some_and(|digest| {
        plan["tasks"].as_object().is_some_and(|tasks| {
            tasks.values().any(|task| {
                task["state"] == "cancelled"
                    && task["candidate_review_requirement"]["admission_contract_sha256"] == digest
            })
        })
    })
}
fn terminal(
    ctx: &Context<'_>,
    run: &str,
    cycle: u64,
    status: &str,
    reason: &str,
    mut out: Output,
) -> Result<Output> {
    let receipt = value::random("")?;
    let receipt = value::hash(receipt);
    let mut row = json!({"schema": 1, "kind": "terminal", "ts": value::now(), "run_id": run, "cycle": cycle, "status": status, "reason": reason, "base_sha": ctx.git(&["rev-parse", "HEAD"])?, "receipt": receipt});
    row["tree"] = ctx.git(&["rev-parse", "HEAD^{tree}"])?.into();
    row["worktree_clean"] = ctx.clean().is_ok().into();
    row["owner_id"] = ctx.owner_id.clone().into();
    if let Some(raw) = ctx.store.optional(crate::storage::RECEIPT, 64 * 1024)? {
        let contract = value::parse(&raw)?;
        if contract["owner_id"] == ctx.owner_id {
            row["spec_sha256"] = contract["spec_sha256"].clone();
        }
    }
    if let Some(cause) = ctx
        .rows(PROGRESS)?
        .iter()
        .rev()
        .find(|r| r["kind"] == "autopilot-failure" && r["run_id"] == run)
    {
        row["cause"] = cause["failure"].clone();
    }
    {
        let _lock = ctx.lock(PROGRESS)?;
        ctx.append(PROGRESS, &row)?;
    }
    let _ = ctx.services.observe_journal(
        crate::services::JournalEvent {
            repo: &ctx.repo,
            source_kind: "goal-drive",
            source_path: &ctx.state.join(PROGRESS),
            source_id: run,
            outcome: if status == "done" { "done" } else { "parked" },
            verification: if status == "done" {
                "passed"
            } else {
                "not_verified"
            },
        },
        ctx.interrupted,
    );
    if status == "park" {
        let _ = invoke(
            ctx,
            "fail-ledger",
            vec![
                "record".into(),
                "--kind".into(),
                "plan-run".into(),
                "--cmd".into(),
                format!("goal-drive run={run}").into(),
                "--exit".into(),
                "3".into(),
                "--summary".into(),
                format!("goal-drive parked: {reason}").into(),
            ],
            Duration::from_secs(30),
        );
        out.code = 3;
    }
    out.stdout.extend_from_slice(format!("goal-drive: {status} run={run} cycles={cycle} reason={reason}\ngoal-drive: terminal-v1 run={run} receipt={receipt} status={status} reason={reason}\n").as_bytes());
    Ok(out)
}
struct Temporary(PathBuf);
impl Temporary {
    fn new() -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join(value::random("oms-autonomy-")?);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| Error::new(2, "cannot create private commit scratch"))?;
        Ok(Self(path))
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn indexed(
    ctx: &Context<'_>,
    index: &Path,
    args: &[&OsStr],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let result = ctx.plan()?.git().output(
        args,
        input,
        &[("GIT_INDEX_FILE".into(), index.as_os_str().to_owned())],
        16 * MAX_FILE,
    )?;
    require(result.code == 0, "exact commit index operation failed")?;
    Ok(result.stdout)
}
fn index_text(
    ctx: &Context<'_>,
    index: &Path,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<String> {
    String::from_utf8(indexed(
        ctx,
        index,
        &args.iter().map(OsStr::new).collect::<Vec<_>>(),
        input,
    )?)
    .map(|s| s.trim().into())
    .map_err(|_| Error::new(2, "non-text Git object id"))
}
fn expected_index(ctx: &Context<'_>, base: &str, patch: &[u8], path: &Path) -> Result<String> {
    index_text(ctx, path, &["read-tree", base], None)?;
    index_text(
        ctx,
        path,
        &["apply", "--cached", "--binary", "-"],
        Some(patch),
    )?;
    let tree = index_text(ctx, path, &["write-tree"], None)?;
    require(value::commit(&tree), "invalid expected tree")?;
    Ok(tree)
}
fn actual_tree(ctx: &Context<'_>, base: &str, path: &Path) -> Result<String> {
    index_text(ctx, path, &["read-tree", base], None)?;
    index_text(ctx, path, &["add", "-A", "--", "."], None)?;
    index_text(ctx, path, &["write-tree"], None)
}
struct IndexLock {
    directory: std::fs::File,
    file: std::fs::File,
    leaf: OsString,
    identity: (u64, u64),
    renamed: bool,
    parent: PathBuf,
}
impl IndexLock {
    fn open(ctx: &Context<'_>) -> Result<(Self, PathBuf)> {
        let raw = ctx.git(&["rev-parse", "--git-path", "index"])?;
        let path = if Path::new(&raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            ctx.repo.join(raw)
        };
        let parent = std::fs::canonicalize(
            path.parent()
                .ok_or_else(|| Error::new(2, "index parent missing"))?,
        )
        .map_err(|_| Error::new(2, "index parent unavailable"))?;
        let directory =
            std::fs::File::open(&parent).map_err(|_| Error::new(2, "cannot open Git directory"))?;
        let leaf = path
            .file_name()
            .ok_or_else(|| Error::new(2, "index name missing"))?
            .to_owned();
        let lock_leaf = OsString::from(format!("{}.lock", leaf.to_string_lossy()));
        let fd = rustix::fs::openat(
            &directory,
            &lock_leaf,
            rustix::fs::OFlags::WRONLY
                | rustix::fs::OFlags::CREATE
                | rustix::fs::OFlags::EXCL
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .map_err(|_| {
            Error::new(
                3,
                "intent-index-locked: preserve existing Git index transaction",
            )
        })?;
        let file: std::fs::File = fd.into();
        let info = file
            .metadata()
            .map_err(|_| Error::new(2, "cannot stat index lock"))?;
        let lock = Self {
            directory,
            file,
            leaf,
            identity: (info.dev(), info.ino()),
            renamed: false,
            parent: parent.clone(),
        };
        Ok((lock, parent.join(path.file_name().unwrap())))
    }
    #[allow(clippy::unnecessary_cast)]
    fn check(&self) -> Result<()> {
        let held = self
            .directory
            .metadata()
            .map_err(|_| Error::new(3, "Git index directory unavailable"))?;
        let named = std::fs::symlink_metadata(&self.parent)
            .map_err(|_| Error::new(3, "Git index directory changed"))?;
        require(
            named.is_dir()
                && !named.file_type().is_symlink()
                && (held.dev(), held.ino()) == (named.dev(), named.ino()),
            "Git index directory replaced during transaction",
        )?;
        let name = OsString::from(format!("{}.lock", self.leaf.to_string_lossy()));
        let info = rustix::fs::statat(&self.directory, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| Error::new(3, "index lock changed"))?;
        require(
            (info.st_dev as u64, info.st_ino as u64) == self.identity && info.st_nlink == 1,
            "index lock replaced during transaction",
        )
    }
    fn publish(mut self, bytes: &[u8]) -> Result<()> {
        self.check()?;
        self.file
            .set_len(0)
            .and_then(|_| self.file.rewind())
            .and_then(|_| self.file.write_all(bytes))
            .and_then(|_| self.file.sync_all())
            .map_err(|_| {
                Error::new(3, "exact commit published; index synchronization uncertain")
            })?;
        self.check()?;
        let name = OsString::from(format!("{}.lock", self.leaf.to_string_lossy()));
        rustix::fs::renameat(&self.directory, name, &self.directory, &self.leaf)
            .map_err(|_| Error::new(3, "exact commit published; index rename failed"))?;
        self.renamed = true;
        self.directory
            .sync_all()
            .map_err(|_| Error::new(3, "index visible; durability uncertain"))
    }
}
impl Drop for IndexLock {
    fn drop(&mut self) {
        if !self.renamed && self.check().is_ok() {
            let name = OsString::from(format!("{}.lock", self.leaf.to_string_lossy()));
            let _ = rustix::fs::unlinkat(&self.directory, name, rustix::fs::AtFlags::empty());
        }
    }
}
fn read_index(path: &Path) -> Result<Option<Vec<u8>>> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::new(2, "invalid index parent"))?;
    let root = oms_safe_fs::Root::open(parent).map_err(|_| Error::new(2, "unsafe index parent"))?;
    match root.read_path(
        Path::new(path.file_name().unwrap()),
        16 * MAX_FILE,
        oms_safe_fs::Policy::manifest(),
    ) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(oms_safe_fs::Error::Missing) => Ok(None),
        Err(_) => Err(Error::new(3, "unsafe Git index")),
    }
}
fn append_intent(ctx: &Context<'_>, row: &Value, phase: &str) -> Result<()> {
    let mut row = row.clone();
    row["phase"] = phase.into();
    row["ts"] = value::now().into();
    row["reason"] = phase.into();
    let _lock = ctx.lock(PROGRESS)?;
    ctx.append(PROGRESS, &row)
}
pub(crate) fn mark_repair(ctx: &Context<'_>, intent: &Value) -> Result<()> {
    append_intent(ctx, intent, "repairing")
}
fn evidence(ctx: &Context<'_>, path: &str) -> Result<Vec<u8>> {
    let path = Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        ctx.state.join(path)
    };
    require(
        path.starts_with(&ctx.state),
        "task evidence escaped canonical state repository",
    )?;
    // Native landing publications retain a second link to their certified
    // anchor. Only the existing capture owner may validate those bytes;
    // ordinary evidence still requires the Store's single-link invariant.
    if path.parent() == Some(ctx.state.join(".oms/landing-patches").as_path())
        && let Some(bytes) = ctx
            .services
            .read_managed_patch(&ctx.state, &path, 16 * MAX_FILE)?
    {
        return Ok(bytes);
    }
    Ok(ctx.store.read(path, 16 * MAX_FILE)?)
}
/// Candidate terminals are indexed separately from all authoritative records
/// for the landing id so a contradictory row cannot hide under another task.
#[derive(Default)]
pub(crate) struct LandingLedger<'a> {
    by_task: BTreeMap<&'a str, Vec<&'a oms_command_plan::json::Value>>,
    by_id: BTreeMap<&'a str, Vec<&'a oms_command_plan::json::Value>>,
}
impl<'a> LandingLedger<'a> {
    pub(crate) fn new(rows: &'a [oms_command_plan::json::Value]) -> Self {
        let mut ledger = Self::default();
        for row in rows {
            let event = row.text("event");
            if matches!(event, "intent" | "complete" | "abandoned") {
                ledger
                    .by_id
                    .entry(row.text("landing_id"))
                    .or_default()
                    .push(row);
            }
            if event == "complete" {
                ledger
                    .by_task
                    .entry(row.text("task"))
                    .or_default()
                    .push(row);
            }
        }
        ledger
    }
}

pub(crate) fn completed_landing(
    ctx: &Context<'_>,
    id: &str,
    expected: Option<&oms_command_plan::ReviewFence>,
) -> Result<Value> {
    let plan = ctx.plan()?;
    let snapshot = if ctx.gates.is_some() {
        plan.load_with_locked_snapshot()?
    } else {
        plan.load()?
    };
    let rows = plan.patch_landing_rows()?;
    let ledger = LandingLedger::new(&rows);
    let row = completed_landing_from_snapshot(ctx, &plan, &snapshot, &ledger, id, expected)?;
    value::from_plan(row)
}

/// Commit publication and milestone progress consume the same canonical
/// result proof. Batch readers reuse the Plan snapshot and ledger indexes.
pub(crate) fn completed_landing_from_snapshot<'a>(
    ctx: &Context<'_>,
    plan: &oms_command_plan::Plan<'_>,
    snapshot: &oms_command_plan::Snapshot,
    ledger: &LandingLedger<'a>,
    id: &str,
    expected: Option<&oms_command_plan::ReviewFence>,
) -> Result<&'a oms_command_plan::json::Value> {
    let task = snapshot.task(id)?;
    require(
        snapshot.verified_done(task),
        "completed landing requires done task",
    )?;
    let receipt = oms_command_plan::json::receipt_digest(task)?;
    let patch_hash = value::hash(evidence(ctx, task.text("patch"))?);
    let worktree = ctx.repo.to_string_lossy();
    let candidate = ledger
        .by_task
        .get(id)
        .into_iter()
        .flatten()
        .rev()
        .find(|row| {
            (row.text("worktree") == worktree.as_ref()
                || row.opt("worktree").is_none() && ctx.repo == ctx.state)
                && row.get("plan_id") == snapshot.plan.get("plan_id")
                && row.text("lease") == task.text("review_lease_id")
                && row.text("plan_done_receipt_sha") == receipt
                && row.text("patch") == task.text("patch")
                && row.text("patch_sha") == patch_hash
                && expected.is_none_or(|proof| row.text("base_sha") == proof.base_sha())
        })
        .ok_or_else(|| Error::new(3, "no exact completed landing receipt"))?;
    let landing_id = candidate.text("landing_id");
    let records = ledger.by_id.get(landing_id).into_iter().flatten().copied();
    let (intent, terminal) = oms_command_plan::completed_patch_landing(records, landing_id)?;
    require(
        value::commit(intent.text("base_sha")),
        "landing receipt has invalid base",
    )?;
    let recorded = intent.opt("plan_review_binding");
    if let Some(expected) = expected {
        let recorded = recorded
            .ok_or_else(|| Error::new(2, "landing receipt is missing the selected Plan review"))?;
        require(
            oms_command_plan::json::canonical(recorded)? == expected.encode()?,
            "landing receipt belongs to another selected Plan review",
        )?;
    }
    let proof = recorded
        .map(|value| {
            oms_command_plan::ReviewFence::parse(&oms_command_plan::json::canonical(value)?)
        })
        .transpose()?;
    plan.check_landing_done(
        snapshot,
        id,
        proof.as_ref(),
        &patch_hash,
        intent.text("base_sha"),
    )?;
    Ok(terminal)
}
fn changed_paths(ctx: &Context<'_>, base: &str, tree: &str) -> Result<Vec<String>> {
    let raw = ctx.plan()?.git().run(&[
        "diff-tree",
        "--no-commit-id",
        "--no-renames",
        "--name-only",
        "-r",
        "-z",
        base,
        tree,
    ])?;
    let paths = raw
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| {
            std::str::from_utf8(s)
                .map(str::to_owned)
                .map_err(|_| Error::new(3, "frozen patch path is not UTF-8"))
        })
        .collect::<Result<std::collections::BTreeSet<_>>>()?
        .into_iter()
        .collect::<Vec<_>>();
    require(!paths.is_empty(), "frozen patch has no changed paths")?;
    Ok(paths)
}
fn review_receipt(ctx: &Context<'_>, row: &Value, intent: &Value) -> Result<()> {
    require(
        value::text(row, "state") == "done"
            && value::text(row, "id") == value::text(intent, "task_id")
            && value::text(row, "lease_id") == value::text(intent, "lease_id")
            && value::text(row, "review_lease_id") == value::text(intent, "lease_id")
            && value::text(row, "provider") == value::text(intent, "provider")
            && value::hash(value::text(row, "verify")) == value::text(intent, "verify_sha256")
            && value::text(row, "executor_id").is_empty()
            && value::text(row, "executor_soul_sha256").is_empty(),
        "landed task no longer matches exact commit intent",
    )?;
    require(
        value::hash(evidence(ctx, value::text(row, "patch"))?)
            == value::text(intent, "patch_sha256"),
        "landed patch differs from frozen intent",
    )?;
    evidence(ctx, value::text(row, "artifact"))?;
    let landed = completed_landing(ctx, value::text(row, "id"), None)?;
    require(
        value::text(&landed, "base_sha") == value::text(intent, "base_sha"),
        "completed landing differs from frozen commit base",
    )?;
    Ok(())
}
fn commit_intent(ctx: &Context<'_>, intent: &Value) -> Result<String> {
    let reference = value::text(intent, "head_ref");
    guard(ctx, reference)?;
    let base = value::text(intent, "base_sha");
    require(value::commit(base), "invalid frozen commit base")?;
    let patch = ctx
        .store
        .read(value::text(intent, "patch"), 16 * MAX_FILE)?;
    let frozen_path = Path::new(value::text(intent, "patch"));
    require(
        frozen_path.parent() == Some(Path::new(".oms/plan/commit-patches"))
            && frozen_path.components().count() == 4,
        "frozen patch escaped commit-patches namespace",
    )?;
    require(
        !patch.is_empty() && value::hash(&patch) == value::text(intent, "patch_sha256"),
        "frozen intent patch changed",
    )?;
    let row = task(ctx, value::text(intent, "task_id"))?;
    review_receipt(ctx, &row, intent)?;
    let scratch = Temporary::new()?;
    let expected_path = scratch.0.join("expected.index");
    let actual_path = scratch.0.join("actual.index");
    let tree = expected_index(ctx, base, &patch, &expected_path)?;
    require(
        intent["paths"] == json!(changed_paths(ctx, base, &tree)?),
        "frozen patch changed its recorded paths",
    )?;
    require(
        actual_tree(ctx, base, &actual_path)? == tree,
        "commit-mismatch: working tree differs from exact frozen patch",
    )?;
    let head = ctx.git(&["rev-parse", "HEAD"])?;
    let already = head != base
        && ctx.git(&["rev-parse", &format!("{head}^")])? == base
        && ctx.git(&["rev-parse", &format!("{head}^{{tree}}")])? == tree;
    require(
        head == base || already,
        "intent-head-moved: current lineage differs from frozen parent/tree",
    )?;
    let (lock, index_path) = IndexLock::open(ctx)?;
    let original = read_index(&index_path)?;
    let current_index_path = scratch.0.join("current.index");
    if let Some(bytes) = &original {
        std::fs::write(&current_index_path, bytes)
            .map_err(|_| Error::new(2, "cannot snapshot Git index"))?;
    } else {
        index_text(ctx, &current_index_path, &["read-tree", "--empty"], None)?;
    }
    let current_index_tree = index_text(ctx, &current_index_path, &["write-tree"], None)?;
    let base_tree = ctx.git(&["rev-parse", &format!("{base}^{{tree}}")])?;
    require(
        current_index_tree == base_tree || already && current_index_tree == tree,
        "intent-index-moved: staged bytes preserved",
    )?;
    guard(ctx, reference)?;
    require(
        ctx.git(&["rev-parse", "HEAD"])? == head && read_index(&index_path)? == original,
        "index or HEAD changed before publication",
    )?;
    let current_actual = scratch.0.join("final.index");
    require(
        actual_tree(ctx, base, &current_actual)? == tree,
        "worktree changed before publication",
    )?;
    let commit = if already {
        ctx.plan()?
            .check_candidate_landing_commit(value::text(intent, "task_id"), &head)?;
        head.clone()
    } else {
        let title = value::text(intent, "title");
        let title = title.trim_start_matches(['-', ' ']);
        require(
            !title.is_empty() && value::clean_text(title),
            "commit title must be nonempty text",
        )?;
        let commit = ctx.git(&["commit-tree", &tree, "-p", base, "-m", title])?;
        require(value::commit(&commit), "commit object could not be created")?;
        let mut prepared = intent.clone();
        prepared["commit"] = commit.clone().into();
        prepared["expected_tree"] = tree.clone().into();
        append_intent(ctx, &prepared, "landed")?;
        lock.check()?;
        require(
            read_index(&index_path)? == original,
            "index changed before ref CAS",
        )?;
        ctx.git(&[
            "update-ref",
            "-m",
            "goal-drive: exact task",
            reference,
            &commit,
            base,
        ])?;
        commit
    };
    require(
        ctx.git(&["symbolic-ref", "--quiet", "HEAD"])? == reference
            && ctx.git(&["rev-parse", reference])? == commit
            && ctx.git(&["rev-parse", &format!("{commit}^")])? == base
            && ctx.git(&["rev-parse", &format!("{commit}^{{tree}}")])? == tree
            && read_index(&index_path)? == original,
        "published commit/index mismatch; preserve frozen intent",
    )?;
    let index_bytes =
        std::fs::read(&expected_path).map_err(|_| Error::new(3, "cannot read expected index"))?;
    lock.publish(&index_bytes)?;
    ctx.clean()?;
    append_intent(ctx, intent, "committed")?;
    Ok(commit)
}
#[allow(clippy::too_many_arguments)]
fn prepare_intent(
    ctx: &Context<'_>,
    id: &str,
    base: &str,
    reference: &str,
    run: &str,
    cycle: u64,
    title: Option<&str>,
    candidate: Option<&Value>,
) -> Result<Value> {
    let task = task(ctx, id)?;
    require(
        ["review", "done"].contains(&value::text(&task, "state"))
            && !value::text(&task, "lease_id").is_empty()
            && value::text(&task, "lease_id") == value::text(&task, "review_lease_id"),
        "review lacks exact lease authority",
    )?;
    let patch = evidence(ctx, value::text(&task, "patch"))?;
    require(!patch.is_empty(), "reviewed patch is empty")?;
    if let Some(candidate) = candidate {
        require(
            task["task_sha256"] == candidate["task_sha256"]
                && candidate["base_sha"] == base
                && ctx.git(&["rev-parse", "HEAD"])? == base
                && ctx.git(&["symbolic-ref", "--quiet", "HEAD"])? == reference
                && value::hash(&patch) == candidate["patch"]["sha256"],
            "passing candidate changed before preparing the landing intent",
        )?;
    }
    let frozen = format!(".oms/plan/commit-patches/{}.patch", value::random("")?);
    ctx.store.publish_once(&frozen, &patch, 16 * MAX_FILE)?;
    let scratch = Temporary::new()?;
    let tree = expected_index(ctx, base, &patch, &scratch.0.join("paths.index"))?;
    let paths = changed_paths(ctx, base, &tree)?;
    let mut intent = json!({"schema": 1, "kind": "commit-intent", "worktree": ctx.repo, "run_id": run, "cycle": cycle, "intent_id": value::random("intent-")?, "task_id": id, "base_sha": base, "head_ref": reference, "patch": frozen, "patch_sha256": value::hash(&patch), "paths": paths, "title": title.unwrap_or_else(|| value::text(&task, "title")), "provider": task["provider"], "lease_id": task["lease_id"], "verify_sha256": value::hash(value::text(&task, "verify"))});
    if let Some(candidate) = candidate {
        require(
            candidate["result_tree"] == tree,
            "passing candidate tree changed",
        )?;
        intent["candidate_task_sha256"] = candidate["task_sha256"].clone();
    }
    append_intent(ctx, &intent, "prepared")?;
    Ok(intent)
}
fn refreshed_intent(ctx: &Context<'_>, intent: &Value) -> Result<Value> {
    let current = task(ctx, value::text(intent, "task_id"))?;
    let patch = evidence(ctx, value::text(&current, "patch"))?;
    if value::hash(&patch) == value::text(intent, "patch_sha256") {
        return Ok(intent.clone());
    }
    require(
        intent.get("candidate_task_sha256").is_none()
            && current["repair_count"].as_u64() == Some(1)
            && value::text(&current, "lease_id") == value::text(intent, "lease_id")
            && value::text(&current, "review_lease_id") == value::text(intent, "lease_id")
            && value::text(&current, "provider") == value::text(intent, "provider")
            && value::hash(value::text(&current, "verify")) == value::text(intent, "verify_sha256"),
        "repair changed the frozen task, lease, provider or verifier",
    )?;
    let scratch = Temporary::new()?;
    let tree = expected_index(
        ctx,
        value::text(intent, "base_sha"),
        &patch,
        &scratch.0.join("repair.index"),
    )?;
    let frozen = format!(".oms/plan/commit-patches/{}.patch", value::random("")?);
    ctx.store.publish_once(&frozen, &patch, 16 * MAX_FILE)?;
    let mut updated = intent.clone();
    updated["patch"] = frozen.into();
    updated["patch_sha256"] = value::hash(&patch).into();
    updated["paths"] = json!(changed_paths(ctx, value::text(intent, "base_sha"), &tree)?);
    append_intent(ctx, &updated, "prepared")?;
    Ok(updated)
}
fn reconcile(ctx: &Context<'_>, args: &Args, wall: ProviderWall) -> Result<()> {
    let mut latest = BTreeMap::new();
    for row in ctx.rows(PROGRESS)? {
        if value::text(&row, "kind") == "commit-intent"
            && row["worktree"] == ctx.repo.to_string_lossy().as_ref()
        {
            latest.insert(value::text(&row, "intent_id").to_owned(), row);
        }
    }
    let open = latest
        .values()
        .filter(|r| !["committed", "abandoned"].contains(&value::text(r, "phase")))
        .collect::<Vec<_>>();
    require(
        open.len() <= 1,
        "multiple open commit intents; reconcile without widening authority",
    )?;
    if let Some(intent) = open.first() {
        require(
            !args.has("commit-task") || args.text("commit-task")? == value::text(intent, "task_id"),
            "another task has an open commit intent; requested task cannot advance it",
        )?;
        let current = task(ctx, value::text(intent, "task_id"))?;
        let state = value::text(&current, "state");
        if state == "review"
            && intent["phase"] == "prepared"
            && intent.get("candidate_task_sha256").is_some()
            && ctx.git(&["rev-parse", "HEAD"])? != intent["base_sha"]
        {
            // A prepared commit intent precedes patch-land. Only an exact
            // unchanged Review with no landing intent can be re-fixed here.
            let _landing = ctx.lock(".oms/patch-land-execution")?;
            let id = value::text(intent, "task_id");
            let current = task(ctx, id)?;
            let plan = ctx.plan()?;
            plan.git()
                .ancestor(value::text(intent, "base_sha"), "HEAD")?;
            require(
                current["state"] == "review"
                    && current["task_sha256"] == intent["candidate_task_sha256"]
                    && current["lease_id"] == intent["lease_id"]
                    && current["autopilot_owner_id"] == ctx.owner_id
                    && ctx.git(&["symbolic-ref", "--quiet", "HEAD"])? == intent["head_ref"]
                    && !plan.patch_landing_rows()?.iter().any(|row| {
                        row.text("event") == "intent"
                            && row.text("task") == id
                            && row.text("lease") == value::text(intent, "lease_id")
                    }),
                "stale candidate commit intent has possible landing custody",
            )?;
            ctx.clean()?;
            append_intent(ctx, intent, "abandoned")?;
            return Ok(());
        }
        let expired_claim = state == "stale"
            && current["claim_expired"] == true
            && current["stored_state"] == "claimed";
        if ["review", "claimed"].contains(&state) || expired_claim {
            let run_args = land_args(
                args,
                value::text(intent, "task_id"),
                &current,
                value::text(intent, "provider"),
            )?;
            let mut reconcile_ctx = Context::new(
                ctx.repo.clone(),
                ctx.state.clone(),
                ctx.services,
                ctx.interrupted,
            )?;
            reconcile_ctx.owner_id = ctx.owner_id.clone();
            reconcile_ctx.run_id = ctx.run_id.clone();
            reconcile_ctx.cycle = ctx.cycle;
            reconcile_ctx.gates = ctx.gates;
            reconcile_ctx.peer_wall = Some(wall);
            let result = crate::runner::execute_bound(&reconcile_ctx, &run_args, Some(intent))?;
            require(
                result.code == 0,
                "open commit intent could not complete its exact reviewed landing",
            )?;
        } else if state != "done" {
            let out = invoke(
                ctx,
                "patch-land",
                vec![
                    "--repo".into(),
                    ctx.repo.as_os_str().to_owned(),
                    "--recover".into(),
                    "--plan-task".into(),
                    value::text(intent, "task_id").into(),
                ],
                wall.land(Duration::from_secs(1800)),
            )?;
            require(
                out.code == 0,
                "landing-recovery-failed; preserve open commit intent",
            )?;
        }
        commit_intent(ctx, &refreshed_intent(ctx, intent)?)?;
    }
    Ok(())
}
pub(crate) fn spent_attempts(ctx: &Context<'_>) -> Result<u64> {
    let rows = ctx.rows(PROGRESS)?;
    let tasks = rows
        .iter()
        .filter(|row| {
            if ctx.owner_id.is_empty() {
                row["kind"] == "goal-cycle" && row["run_id"] == ctx.run_id
            } else {
                row["kind"] == "autopilot-cycle" && row["contract_id"] == ctx.owner_id
            }
        })
        .count() as u64;
    Ok(tasks
        + if ctx.owner_id.is_empty() {
            0
        } else {
            crate::candidate::spent(&rows, &json!(ctx.owner_id))
        })
}

/// Landing arguments for one task. A mixed task lands under the provider
/// that wrote it and its reserved route only: no `--to`, route override,
/// repair or retry reaches its custody; the verifier and floor consents,
/// which widen no route, still pass.
fn land_args(args: &Args, id: &str, task: &Value, default_to: &str) -> Result<Args> {
    let routed = task.get("mixed_admission").is_none();
    let mut out = Args::default();
    out.set("id", id);
    out.set(
        "to",
        if routed {
            args.get("to", default_to)?
        } else {
            value::text(task, "provider")
        },
    );
    out.flags.insert("land".into());
    for key in [
        "model",
        "fallback-model",
        "reasoning-effort",
        "allow-floor-change",
    ] {
        if args.has(key) && (routed || key == "allow-floor-change") {
            out.set(key, args.values[key].clone());
        }
    }
    for key in ["allow-verifier-change", "auto-repair", "retry-known"] {
        if args.flag(key) && (routed || key == "allow-verifier-change") {
            out.flags.insert(key.into());
        }
    }
    Ok(out)
}

fn reserved_cycle(ctx: &Context<'_>, task: &Value) -> Result<Option<u64>> {
    let rows = ctx.rows(PROGRESS)?;
    if task.get("mixed_admission").is_some() {
        // A mixed attempt joins only by its exact operation and issued lease.
        return Ok(crate::mixed::bound_cycle(&rows, &ctx.owner_id, task));
    }
    Ok(rows
        .iter()
        .rev()
        .find(|row| {
            let owner = if ctx.owner_id.is_empty() {
                row["kind"] == "goal-cycle" && row["run_id"] == ctx.run_id
            } else {
                row["kind"] == "autopilot-cycle" && row["contract_id"] == ctx.owner_id
            };
            owner
                && row.get("mixed").is_none()
                && row["task_id"] == task["id"]
                && (value::text(row, "lease_id").is_empty() || row["lease_id"] == task["lease_id"])
        })
        .and_then(|row| row["cycle"].as_u64()))
}

fn task_context<'a>(ctx: &Context<'a>, cycle: u64) -> Result<Context<'a>> {
    let mut task = Context::new(
        ctx.repo.clone(),
        ctx.state.clone(),
        ctx.services,
        ctx.interrupted,
    )?;
    task.owner_id = ctx.owner_id.clone();
    task.run_id = ctx.run_id.clone();
    task.cycle = Some(cycle);
    task.gates = ctx.gates;
    task.peer_wall = ctx.peer_wall;
    Ok(task)
}

fn check_frozen_task(ctx: &Context<'_>, task: &Value) -> Result<()> {
    if !ctx.owner_id.is_empty() {
        return Ok(());
    }
    // Read the Plan before the progress ledger; no Plan lock is nested under
    // the reservation lock. Dispatch/landing still fence the exact task SHA.
    let plan = ctx.plan_value()?;
    let rows = ctx.rows(PROGRESS)?;
    let bound = rows
        .iter()
        .find(|row| row["kind"] == "goal-contract" && row["run_id"] == ctx.run_id)
        .ok_or_else(|| {
            Error::new(
                2,
                "standalone goal reservation requires its frozen run contract",
            )
        })?;
    let contract = &bound["contract"];
    require(
        contract["plan_id"] == plan["plan_id"]
            && contract["work_ref"] == ctx.git(&["symbolic-ref", "--quiet", "HEAD"])?
            && contract["accept_sha256"] == value::hash(value::text(&plan, "accept"))
            && contract["tasks"][value::text(task, "id")]
                == json!({"contract":adaptive::worker_contract(task)?,"resources":task["resources"]}),
        "frozen goal run task or Plan changed before admission",
    )
}

/// A reservation survives interruption, including a claim that never reached
/// the provider. Serial and parallel dispatch share the original lifetime cap.
pub(crate) fn reserve_attempt(
    ctx: &Context<'_>,
    task: &Value,
    max: u64,
    facts: &Value,
    tranche: &Value,
) -> Result<Option<u64>> {
    check_frozen_task(ctx, task)?;
    let _lock = ctx.lock(PROGRESS)?;
    let spent = spent_attempts(ctx)?;
    if spent >= max {
        return Ok(None);
    }
    let cycle = spent + 1;
    let mut row = json!({"schema":1,"kind":if ctx.owner_id.is_empty() {"goal-cycle"} else {"autopilot-cycle"},
        "ts":value::now(),"contract_id":ctx.owner_id,"run_id":ctx.run_id,"cycle":cycle,
        "task_id":task["id"],"lease_id":value::text(task,"lease_id")});
    if !tranche.is_null() {
        row["proposal_sha256"] = tranche["proposal_sha256"].clone();
        row["retry_sha256"] = tranche["retry_sha256"].clone();
    }
    row.as_object_mut().unwrap().extend(
        facts
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    ctx.append(PROGRESS, &row)?;
    Ok(Some(cycle))
}

fn bind_run(
    ctx: &Context<'_>,
    args: &Args,
    run: &str,
    max: u64,
    writers: u64,
    wall: ProviderWall,
) -> Result<()> {
    let plan = ctx.plan_value()?;
    let tasks = plan["tasks"]
        .as_object()
        .ok_or_else(|| Error::new(2, "plan tasks missing"))?;
    let contracts = tasks
        .iter()
        .map(|(id, task)| {
            Ok((
                id.clone(),
                json!({"contract":adaptive::worker_contract(task)?,"resources":task["resources"]}),
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let wall = match wall {
        ProviderWall::Unpinned => json!({"mode":"unpinned"}),
        ProviderWall::Deadline(duration) => json!({"mode":"deadline","seconds":duration.as_secs()}),
        ProviderWall::Pinned(duration) => json!({"mode":"pinned","seconds":duration.as_secs()}),
    };
    let contract = json!({"plan_id":plan["plan_id"],"tasks":contracts,"accept_sha256":value::hash(value::text(&plan,"accept")),
        "work_ref":ctx.git(&["symbolic-ref","--quiet","HEAD"])?,"max_cycles":max,"max_writers":writers,
        "provider":ctx.services.normalize_provider(args.get("to","codex")?)?,
        "model":args.text("model")?,"fallback_model":args.text("fallback-model")?,
        "reasoning_effort":args.get("reasoning-effort","auto")?,"provider_wall":wall,
        "auto_repair":args.flag("auto-repair"),"retry_known":args.flag("retry-known"),
        "allow_verifier_change":args.flag("allow-verifier-change"),"allow_floor_change":args.text("allow-floor-change")?});
    let _lock = ctx.lock(PROGRESS)?;
    let rows = ctx.rows(PROGRESS)?;
    if let Some(bound) = rows
        .iter()
        .find(|r| r["kind"] == "goal-contract" && r["run_id"] == run)
    {
        return require(
            bound["contract"] == contract,
            "frozen goal run differs; reconcile its work before starting another run",
        );
    }
    require(
        !rows
            .iter()
            .any(|r| r["kind"] == "goal-cycle" && r["run_id"] == run),
        "legacy goal run has no frozen budget contract; reconcile it before selecting a new run id",
    )?;
    ctx.append(PROGRESS, &json!({"schema":1,"kind":"goal-contract","run_id":run,"contract":contract,"ts":value::now()}))
}

pub(crate) fn execute(ctx: &Context<'_>, args: &Args) -> Result<Output> {
    if args.has("campaign") {
        require(
            !args.has("max-writers"),
            "campaign concurrency is frozen in its manifest, not --max-writers",
        )?;
        return crate::campaign::execute(ctx, args);
    }
    require(
        !args.flag("dry-run") && !args.flag("status"),
        "--dry-run and --status require --campaign",
    )?;
    ctx.parent()?;
    let max = args.number("max-cycles", 3, 1, 10)?;
    let writers = args.number("max-writers", 1, 1, 16)?;
    let run = if args.has("run-id") {
        args.required("run-id")?.to_owned()
    } else {
        value::random("goal-")?
    };
    require(value::id(&run, 64), "run id must be 1..64 safe characters")?;
    let owner = args.text("contract-id")?;
    let mut strict_contract = None;
    let mut mixed = None;
    if !owner.is_empty() {
        let row = value::parse(&ctx.store.read(crate::storage::RECEIPT, 64 * 1024)?)?;
        crate::receipt::live(ctx, &row)?;
        if crate::mixed::frozen(&row)?.is_some() {
            mixed = Some(row.clone());
        }
        if row["contract"]["candidate_review_version"]
            == oms_command_plan::candidate_review::VERSION
            && row["contract"]["review_mode"] == "gate"
        {
            strict_contract = Some(crate::receipt::contract_digest(&row));
        }
        require(
            value::text(&row, "owner_id") == owner
                && !["parked", "done", "proposal-review", "proposing"]
                    .contains(&value::text(&row, "stage"))
                && row["contract"]["max_cycles"].as_u64() == Some(max),
            "contract id, stage or lifetime cycle cap differs from live receipt",
        )?;
        require(
            row["contract"]["max_writers"].as_u64().unwrap_or(1) == writers,
            "concurrency differs from the live frozen receipt",
        )?;
        require(
            args.text("expected-ref")? == format!("refs/heads/{}", value::text(&row, "branch")),
            "autopilot goal-drive requires the frozen full work ref",
        )?;
    }
    let expected_ref = args.text("expected-ref")?;
    require(
        expected_ref.is_empty()
            || expected_ref.starts_with("refs/heads/") && !expected_ref.contains(".."),
        "expected ref must be a full work branch ref",
    )?;
    let expected_ref = if expected_ref.is_empty() {
        ctx.git(&["symbolic-ref", "--quiet", "HEAD"])?
    } else {
        expected_ref.to_owned()
    };
    verify::model(args.text("model")?)?;
    verify::model(args.text("fallback-model")?)?;
    verify::effort(args.get("reasoning-effort", "auto")?)?;
    let wall = ProviderWall::resolve(ctx, args)?;
    if args.has("allow-floor-change") {
        verify::reason(args.required("allow-floor-change")?)?;
    }
    let _drive_lock = ctx.lock(".oms/plan/goal-drive")?;
    guard(ctx, &expected_ref)?;
    let strict = strict_contract.is_some();
    if strict && candidate_cancelled(&ctx.plan_value()?, strict_contract.as_deref()) {
        return terminal(ctx, &run, 0, "park", "parent-stopped", Output::default());
    }
    if owner.is_empty() && !args.has("commit-task") {
        bind_run(ctx, args, &run, max, writers, wall)?;
    }
    if let Err(error) = reconcile(ctx, args, wall) {
        return terminal(
            ctx,
            &run,
            0,
            "park",
            "commit-recovery-failed",
            Output {
                stderr: format!("{}\n", error.message).into_bytes(),
                ..Output::default()
            },
        );
    }
    if args.has("commit-task") {
        let id = args.required("commit-task")?;
        require(value::id(id, 160), "invalid commit task id")?;
        let current = task(ctx, id)?;
        require(
            value::text(&current, "state") == "done",
            "--commit-task requires an already-landed task",
        )?;
        let receipt = completed_landing(ctx, id, None)?;
        let base = value::text(&receipt, "base_sha").to_owned();
        if ctx.clean().is_ok() {
            if current.get("candidate_review_requirement").is_some() {
                let history = ctx.git(&[
                    "rev-list",
                    "--first-parent",
                    "--reverse",
                    "--ancestry-path",
                    &format!("{base}..HEAD"),
                ])?;
                let commit = history.lines().next().ok_or_else(|| {
                    Error::new(3, "exact candidate landing commit is unavailable")
                })?;
                ctx.plan()?.check_candidate_landing_commit(id, commit)?;
            }
            return Ok(Output::text(format!(
                "goal-drive: landed task={id} already committed"
            )));
        }
        let reference = ctx.git(&["symbolic-ref", "--quiet", "HEAD"])?;
        let intent = prepare_intent(
            ctx,
            id,
            &base,
            &reference,
            &run,
            0,
            if args.has("commit-message") {
                Some(args.required("commit-message")?)
            } else {
                None
            },
            None,
        )?;
        return match commit_intent(ctx, &intent) {
            Ok(commit) => Ok(Output::text(format!(
                "goal-drive: committed task={id} commit={commit}"
            ))),
            Err(e) => terminal(
                ctx,
                &run,
                0,
                "park",
                "intent-commit-failed",
                Output {
                    stderr: format!("{}\n", e.message).into_bytes(),
                    ..Output::default()
                },
            ),
        };
    }
    ctx.clean()?;
    let plan = ctx.plan_value()?;
    let accept = value::text(&plan, "accept").to_owned();
    require(
        !accept.trim().is_empty(),
        "plan requires an acceptance command",
    )?;
    require(
        plan["tasks"].as_object().is_some_and(|t| !t.is_empty()),
        "goal-drive requires an existing approved plan with tasks",
    )?;
    let mut previous: Option<Progress> = None;
    let mut output = Output::default();
    let mut dispatch_failed = false;
    for cycle in 1u64.. {
        let mut cycle_context = Context::new(
            ctx.repo.clone(),
            ctx.state.clone(),
            ctx.services,
            ctx.interrupted,
        )?;
        cycle_context.owner_id = owner.to_owned();
        cycle_context.run_id = run.clone();
        cycle_context.cycle = Some(cycle);
        cycle_context.peer_wall = Some(wall);
        let ctx = &cycle_context;
        checkpoint(ctx.interrupted)?;
        guard(ctx, &expected_ref)?;
        if strict && candidate_cancelled(&ctx.plan_value()?, strict_contract.as_deref()) {
            return terminal(ctx, &run, cycle, "park", "parent-stopped", output);
        }
        if let Err(error) = crate::candidate::reconcile(ctx, &expected_ref, &mut output) {
            output
                .stderr
                .extend_from_slice(format!("{}\n", error.message).as_bytes());
            let reason = if error.code == 130 {
                "parent-stopped"
            } else {
                "candidate-repair-held"
            };
            return terminal(ctx, &run, cycle, "park", reason, output);
        }
        let plan = ctx.plan_value()?;
        if value::text(&plan, "accept") != accept {
            return terminal(
                ctx,
                &run,
                cycle,
                "park",
                "acceptance-command-changed",
                output,
            );
        }
        let mut acceptance_plan = ctx.plan()?;
        acceptance_plan.context.run_id = run.clone();
        acceptance_plan.context.cycle = Some(cycle);
        let acceptance = acceptance_plan.execute(&Request::new(Action::Accept))?;
        let accept_code = acceptance.code;
        if accept_code != 0 {
            adaptive::record_failure(
                ctx,
                "acceptance",
                &String::from_utf8_lossy(&acceptance.stderr),
                accept_code,
            )?;
        }
        let adaptive_progress = if ctx.owner_id.is_empty() {
            None
        } else {
            Some(adaptive::cycle(ctx, &plan)?)
        };
        output.append(Output {
            code: accept_code,
            stdout: acceptance.stdout,
            stderr: acceptance.stderr,
        });
        guard(ctx, &expected_ref)?;
        let tranche = adaptive::tranche(ctx)?;
        let pending = plan["tasks"]
            .as_object()
            .unwrap()
            .values()
            .any(|task| !["done", "cancelled"].contains(&value::text(task, "state")));
        let has_review = plan["tasks"]
            .as_object()
            .unwrap()
            .values()
            .any(|task| task["state"] == "review");
        if dispatch_failed && !has_review {
            return terminal(ctx, &run, cycle, "park", "task-failed", output);
        }
        if accept_code == 0 && tranche["pending"] != true {
            let failed_before = ctx.rows(PROGRESS)?.iter().any(|r| {
                value::text(r, "kind") == "acceptance"
                    && value::text(r, "status") == "fail"
                    && value::text(r, "accept_sha256_full") == value::hash(&accept)
                    && r.get("base_sha")
                        .and_then(Value::as_str)
                        .is_some_and(|base| {
                            ctx.plan()
                                .is_ok_and(|p| p.git().ancestor(base, "HEAD").is_ok())
                        })
            });
            if cycle == 1 && pending && !failed_before {
                return terminal(ctx, &run, cycle, "park", "acceptance-vacuous", output);
            }
            if !pending {
                output.code = 0;
                return terminal(ctx, &run, cycle, "done", "acceptance-pass", output);
            }
        }
        if accept_code != 3 && accept_code != 0 {
            return terminal(ctx, &run, cycle, "park", "acceptance-command-error", output);
        }
        if tranche["next_milestone"] == true && tranche["pending"] == false {
            return terminal(ctx, &run, cycle, "park", "milestone-verification", output);
        }
        let progress_rows = ctx.rows(PROGRESS)?;
        let current = Progress {
            head: ctx.git(&["rev-parse", "HEAD"])?,
            tree: ctx.git(&["rev-parse", "HEAD^{tree}"])?,
            accept: progress_rows
                .iter()
                .rev()
                .find(|r| value::text(r, "kind") == "acceptance")
                .map(|r| value::text(r, "output_sha256").to_owned())
                .unwrap_or_default(),
            closed: plan["tasks"]
                .as_object()
                .unwrap()
                .values()
                .filter(|t| ["done", "cancelled"].contains(&value::text(t, "state")))
                .count() as u64,
            receipts: 0,
            stalled: 0,
        };
        let unattempted = strict
            && plan["tasks"].as_object().is_some_and(|tasks| {
                tasks.iter().any(|(id, task)| {
                    task["state"] == "ready"
                        && !progress_rows.iter().any(|row| {
                            row["kind"] == "autopilot-cycle"
                                && row["contract_id"] == ctx.owner_id
                                && row["task_id"] == id.as_str()
                        })
                })
            });
        if tranche["first_attempt"] != true
            && !unattempted
            && (!strict
                || accept_code != 0 && previous.as_ref().is_none_or(|p| p.closed >= current.closed))
            && !plan["tasks"]
                .as_object()
                .is_some_and(|tasks| tasks.values().any(|t| t["state"] == "review"))
            && (adaptive_progress
                .as_ref()
                .is_some_and(|p| p["stalled_cycles"].as_u64().unwrap_or(0) > 0)
                || adaptive_progress.is_none()
                    && previous.as_ref().is_some_and(|before| {
                        before.tree == current.tree
                            && !current.accept.is_empty()
                            && before.accept == current.accept
                    }))
        {
            return terminal(ctx, &run, cycle, "park", "stuck", output);
        }
        let facts = progress(&current, previous.as_ref());
        let mut current = current;
        current.stalled = facts["stalled_cycles"].as_u64().unwrap_or(0);
        previous = Some(current.clone());
        let mut pending = plan["tasks"]
            .as_object()
            .unwrap()
            .values()
            .filter(|t| value::text(t, "state") == "review")
            .collect::<Vec<_>>();
        pending.sort_by_key(|task| value::text(task, "id"));
        let reference = ctx.git(&["symbolic-ref", "--quiet", "HEAD"])?;
        let refreshed = if let Some(task) = pending.first().filter(|_| strict) {
            match crate::candidate::refresh_base(
                ctx,
                value::text(task, "id"),
                &current.head,
                &reference,
            ) {
                Ok(refreshed) => refreshed,
                Err(held) => {
                    checkpoint(ctx.interrupted)?;
                    output
                        .stderr
                        .extend_from_slice(format!("{}\n", held.error.message).as_bytes());
                    return terminal(ctx, &run, cycle, "park", held.reason, output);
                }
            }
        } else {
            None
        };
        let id = if let Some(task) = pending.first().filter(|_| refreshed.is_none()) {
            value::text(task, "id").to_owned()
        } else {
            let spent = spent_attempts(ctx)?;
            if spent >= max {
                return terminal(ctx, &run, cycle, "park", "cycles-exhausted", output);
            }
            crate::runner::recover_orphaned_running_leases(ctx, true);
            if refreshed.is_none() && writers > 1 && tranche["retry_task_id"].is_null() {
                let mut batch = Args::default();
                batch.set("to", args.get("to", "codex")?);
                batch.set("max-writers", writers.to_string());
                for key in ["model", "fallback-model", "reasoning-effort"] {
                    if args.has(key) {
                        batch.set(key, args.values[key].clone());
                    }
                }
                if args.flag("retry-known") {
                    batch.flags.insert("retry-known".into());
                }
                match crate::parallel::execute_goal(
                    ctx,
                    &batch,
                    max,
                    &facts,
                    &tranche,
                    strict_contract.as_deref(),
                ) {
                    Ok(out) => {
                        dispatch_failed = out.code != 0;
                        if dispatch_failed {
                            adaptive::record_failure(
                                ctx,
                                "worker",
                                &format!(
                                    "{}{}",
                                    String::from_utf8_lossy(&out.stdout),
                                    String::from_utf8_lossy(&out.stderr)
                                ),
                                out.code,
                            )?;
                        }
                        output.append(out);
                        continue;
                    }
                    Err(error) => {
                        output
                            .stderr
                            .extend_from_slice(format!("{}\n", error.message).as_bytes());
                        let reason = if error.message.contains("no actionable task") {
                            adaptive::selection_reason(ctx)?
                        } else {
                            "task-failed"
                        };
                        return terminal(ctx, &run, cycle, "park", reason, output);
                    }
                }
            }
            // An open mixed operation is resumed only while provably claimed
            // and unstarted; any other open state keeps custody and budget.
            let resumed = match mixed.as_ref() {
                Some(receipt) => crate::mixed::open_attempt(ctx, receipt)?,
                None => None,
            };
            if let Some((id, false)) = &resumed {
                let detail = match mixed.as_ref().map(|r| crate::mixed::blocking(ctx, r)) {
                    Some(Ok(Some(hold))) => value::text(&hold, "detail").to_owned(),
                    _ => format!(
                        "mixed task={id} has an open operation whose outcome is unknown; custody retained"
                    ),
                };
                output
                    .stderr
                    .extend_from_slice(format!("goal-drive: {detail}\n").as_bytes());
                return terminal(
                    ctx,
                    &run,
                    cycle,
                    "park",
                    crate::mixed::ATTEMPT_UNKNOWN,
                    output,
                );
            }
            let selected = if let Some((id, _)) = &resumed {
                task(ctx, id)?
            } else if let Some(task) = refreshed {
                task
            } else if let Some(id) = tranche["retry_task_id"].as_str() {
                let task = task(ctx, id)?;
                require(task["state"] == "ready", "retry task is no longer ready")?;
                task
            } else {
                match ctx.action(&Request::new(Action::Next).flag("json")) {
                    Ok(out) if out.code == 0 => value::parse(&out.stdout)?,
                    Ok(out) => {
                        let reason = adaptive::selection_reason(ctx)?;
                        output.append(out);
                        return terminal(ctx, &run, cycle, "park", reason, output);
                    }
                    Err(e) => {
                        adaptive::record_failure(ctx, "selection", &e.message, e.code)?;
                        output
                            .stderr
                            .extend_from_slice(format!("{}\n", e.message).as_bytes());
                        return terminal(
                            ctx,
                            &run,
                            cycle,
                            "park",
                            "plan-observation-error",
                            output,
                        );
                    }
                }
            };
            let selected_id = value::text(&selected, "id");
            require(value::id(selected_id, 160), "next task has invalid id")?;
            let result = if let Some(receipt) = mixed.as_ref() {
                // Reserve, claim and bind; then launch only the same operation.
                if resumed.is_none() {
                    match crate::mixed::reserve_writer(ctx, receipt, selected_id, max)? {
                        crate::mixed::Admission::Declined { code, detail } => {
                            output
                                .stderr
                                .extend_from_slice(format!("goal-drive: {detail}\n").as_bytes());
                            return terminal(ctx, &run, cycle, "park", &code, output);
                        }
                        crate::mixed::Admission::Claimed { operation_id, .. } => {
                            output.stderr.extend_from_slice(
                                format!("goal-drive: mixed task={selected_id} operation={operation_id} claimed\n").as_bytes(),
                            );
                        }
                    }
                }
                let attempt = match crate::mixed::prepare_launch(ctx, receipt, selected_id)? {
                    crate::mixed::Launch::Held { code, detail } => {
                        output.stderr.extend_from_slice(
                            format!("goal-drive: {code}: {detail}; launch held\n").as_bytes(),
                        );
                        return terminal(ctx, &run, cycle, "park", &code, output);
                    }
                    crate::mixed::Launch::Ready(attempt) => attempt,
                };
                let mut run_args = Args::default();
                run_args.set("id", &attempt.task_id);
                run_args.set("to", &attempt.tuple.provider);
                let dispatch = task_context(ctx, attempt.cycle)?;
                crate::runner::execute_mixed(&dispatch, &run_args, &attempt.route)
            } else {
                let reserved =
                    reserve_attempt(ctx, &selected, max, &facts, &tranche)?.ok_or_else(|| {
                        Error::new(3, "goal lifetime cycle budget exhausted before dispatch")
                    })?;
                let mut run_args = Args::default();
                run_args.set("id", selected_id);
                run_args.set(
                    "expected-task-sha256",
                    value::text(&selected, "task_sha256"),
                );
                run_args.set("to", args.get("to", "codex")?);
                for key in ["model", "fallback-model", "reasoning-effort"] {
                    if args.has(key) {
                        run_args.set(key, args.values[key].clone());
                    }
                }
                if !tranche["retry_route"].is_null() {
                    for (flag, field) in [
                        ("model", "model"),
                        ("fallback-model", "fallback_model"),
                        ("reasoning-effort", "reasoning_effort"),
                    ] {
                        let text = value::text(&tranche["retry_route"], field);
                        if !text.is_empty() {
                            run_args.set(flag, text);
                        }
                    }
                }
                if args.flag("retry-known") {
                    run_args.flags.insert("retry-known".into());
                }
                let dispatch = task_context(ctx, reserved)?;
                crate::runner::execute(&dispatch, &run_args)
            };
            match result {
                Ok(out) if out.code == 0 => {
                    output.append(out);
                }
                Ok(out) => {
                    adaptive::record_failure(
                        ctx,
                        "worker",
                        &format!(
                            "{}{}",
                            String::from_utf8_lossy(&out.stdout),
                            String::from_utf8_lossy(&out.stderr)
                        ),
                        out.code,
                    )?;
                    output.append(out);
                    return terminal(ctx, &run, cycle, "park", "task-failed", output);
                }
                Err(e) => {
                    adaptive::record_failure(ctx, "worker", &e.message, e.code)?;
                    output
                        .stderr
                        .extend_from_slice(format!("{}\n", e.message).as_bytes());
                    return terminal(
                        ctx,
                        &run,
                        cycle,
                        "park",
                        if e.message.contains("no actionable task") {
                            "tasks-exhausted"
                        } else {
                            "task-failed"
                        },
                        output,
                    );
                }
            }
            let after = ctx.plan_value()?;
            let reviews = after["tasks"]
                .as_object()
                .unwrap()
                .values()
                .filter(|t| value::text(t, "state") == "review")
                .collect::<Vec<_>>();
            let review = reviews
                .iter()
                .find(|task| value::text(task, "id") == selected_id);
            if review.is_none() {
                return terminal(ctx, &run, cycle, "park", "invalid-review-receipt", output);
            }
            selected_id.to_owned()
        };
        let selected = task(ctx, &id)?;
        if let Err(error) = check_frozen_task(ctx, &selected) {
            output
                .stderr
                .extend_from_slice(format!("{}\n", error.message).as_bytes());
            return terminal(ctx, &run, cycle, "park", "task-contract-changed", output);
        }
        let cycle = reserved_cycle(ctx, &selected)?.unwrap_or(cycle);
        let landing = task_context(ctx, cycle)?;
        let ctx = &landing;
        if ctx.git(&["rev-parse", "HEAD"])? != current.head
            || ctx.git(&["symbolic-ref", "--quiet", "HEAD"])? != reference
        {
            return terminal(ctx, &run, cycle, "park", "head-moved", output);
        }
        if selected.get("mixed_admission").is_some()
            && let Err(error) = crate::mixed::check_authorship(ctx, &selected)
        {
            output
                .stderr
                .extend_from_slice(format!("{}\n", error.message).as_bytes());
            return terminal(
                ctx,
                &run,
                cycle,
                "park",
                crate::mixed::SERVED_UNPROVEN,
                output,
            );
        }
        let candidate = if selected.get("candidate_review_requirement").is_some() {
            match crate::candidate::gate(ctx, &id, &current.head, &reference, &mut output) {
                Ok(binding) => Some(binding),
                Err(held) => {
                    checkpoint(ctx.interrupted)?;
                    output
                        .stderr
                        .extend_from_slice(format!("{}\n", held.error.message).as_bytes());
                    return terminal(ctx, &run, cycle, "park", held.reason, output);
                }
            }
        } else {
            None
        };
        if strict && candidate_cancelled(&ctx.plan_value()?, strict_contract.as_deref()) {
            return terminal(ctx, &run, cycle, "park", "parent-stopped", output);
        }
        let intent = prepare_intent(
            ctx,
            &id,
            &current.head,
            &reference,
            &run,
            cycle,
            None,
            candidate.as_ref(),
        )?;
        let land_args = land_args(args, &id, &selected, "codex")?;
        match crate::runner::execute_bound(ctx, &land_args, Some(&intent)) {
            Ok(out) if out.code == 0 => output.append(out),
            Ok(out) => {
                adaptive::record_failure(
                    ctx,
                    "landing",
                    &format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    ),
                    out.code,
                )?;
                output.append(out);
                return terminal(ctx, &run, cycle, "park", "task-failed", output);
            }
            Err(e) => {
                adaptive::record_failure(ctx, "landing", &e.message, e.code)?;
                output
                    .stderr
                    .extend_from_slice(format!("{}\n", e.message).as_bytes());
                return terminal(ctx, &run, cycle, "park", "task-failed", output);
            }
        }
        let intent = refreshed_intent(ctx, &intent)?;
        append_intent(ctx, &intent, "landed")?;
        match commit_intent(ctx, &intent) {
            Ok(commit) => output.stdout.extend_from_slice(
                format!("goal-drive: committed task={id} commit={commit}\n").as_bytes(),
            ),
            Err(e) => {
                adaptive::record_failure(ctx, "commit", &e.message, e.code)?;
                output
                    .stderr
                    .extend_from_slice(format!("{}\n", e.message).as_bytes());
                return terminal(ctx, &run, cycle, "park", "intent-commit-failed", output);
            }
        }
        // Retain a typed task-cycle association for lifecycle and retro readers;
        // it is not another attempt reservation.
        let _lock = ctx.lock(PROGRESS)?;
        ctx.append(PROGRESS, &json!({"schema": 1, "kind": "goal-task", "run_id": run, "cycle": cycle, "task_id": id, "ts": value::now()}))?;
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reconcile and landing share one argument path: a mixed task drops
    /// every route override, `--to`, repair and retry, keeping only consents.
    #[test]
    fn mixed_land_args_keep_the_reserved_route_only() {
        let mut args = Args::default();
        for (key, text) in [
            ("to", "codex"),
            ("model", "gpt-6-sol"),
            ("fallback-model", "gpt-6-mini"),
            ("reasoning-effort", "low"),
            ("allow-floor-change", "1"),
        ] {
            args.set(key, text);
        }
        for flag in ["allow-verifier-change", "auto-repair", "retry-known"] {
            args.flags.insert(flag.into());
        }
        let mixed = json!({"provider":"claude","mixed_admission":{"tuple_id":"w-claude"}});
        let out = land_args(&args, "t1", &mixed, "codex").unwrap();
        assert_eq!(out.text("id").unwrap(), "t1");
        assert_eq!(out.text("to").unwrap(), "claude");
        assert!(out.flag("land"));
        for key in ["model", "fallback-model", "reasoning-effort"] {
            assert!(!out.has(key), "{key}");
        }
        assert_eq!(out.text("allow-floor-change").unwrap(), "1");
        assert!(out.flag("allow-verifier-change"));
        assert!(!out.flag("auto-repair") && !out.flag("retry-known"));

        // An ordinary task keeps every operator override.
        let plain = land_args(&args, "t1", &json!({"provider":"claude"}), "codex").unwrap();
        assert_eq!(plain.text("to").unwrap(), "codex");
        assert_eq!(plain.text("model").unwrap(), "gpt-6-sol");
        assert!(plain.flag("auto-repair") && plain.flag("retry-known"));
        let unset = land_args(&Args::default(), "t1", &json!({}), "antigravity").unwrap();
        assert_eq!(unset.text("to").unwrap(), "antigravity");
    }
}
