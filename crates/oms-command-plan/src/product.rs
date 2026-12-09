use crate::completion::{CommitLanding, reference, relative};
use crate::json::{self, Value, number, object, string};
use crate::storage::{MAX_JSON, MAX_PATCH, Store};
use crate::{Plan, Result, error, require};
use std::collections::BTreeSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

fn checksum(raw: &[u8]) -> String {
    let step = |mut crc: u32, b: u8| {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x80000000 != 0 {
                (crc << 1) ^ 0x04c11db7
            } else {
                crc << 1
            };
        }
        crc
    };
    let mut crc = 0;
    for byte in raw {
        crc = step(crc, *byte);
    }
    let mut len = raw.len();
    while len > 0 {
        crc = step(crc, (len & 255) as u8);
        len >>= 8;
    }
    format!("{}-{}", !crc, raw.len())
}
pub(crate) fn canonical_land_directory(plan: &Plan<'_>) -> Result<PathBuf> {
    let common = plan.git().namespace_path()?;
    let root = common
        .parent()
        .ok_or_else(|| error("Git common parent unavailable"))?;
    let raw = root
        .file_name()
        .ok_or_else(|| error("Git common parent name unavailable"))?
        .as_bytes();
    let mut name = raw
        .iter()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"._-".contains(b) {
                char::from(*b)
            } else {
                '_'
            }
        })
        .collect::<String>();
    name = name.replace("..", "_");
    if matches!(name.as_str(), "" | "." | "..") {
        name = "repo".into();
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| plan.context.lock_settings.home.join(".local/state"));
    Ok(base
        .join("oh-my-setting/land")
        .join(format!("{name}-{}", checksum(root.as_os_str().as_bytes()))))
}
fn directories(primary: &Path) -> Result<Vec<(PathBuf, bool)>> {
    let mut found = vec![(primary.to_path_buf(), false)];
    let parent = primary
        .parent()
        .ok_or_else(|| error("land receipt namespace unavailable"))?;
    let entries = match std::fs::read_dir(parent) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(_) => return Err(error("cannot inspect land receipt parent")),
    };
    let mut names = Vec::new();
    for entry in entries {
        names.push(
            entry
                .map_err(|_| error("land receipt directory unavailable"))?
                .file_name(),
        );
    }
    names.sort();
    for name in names.into_iter().take(512) {
        let p = parent.join(name);
        let meta =
            std::fs::symlink_metadata(&p).map_err(|_| error("land receipt sibling unavailable"))?;
        if p != primary && meta.is_dir() && !meta.file_type().is_symlink() {
            found.push((p, true));
        }
    }
    Ok(found)
}
fn entries(
    directory: &Path,
    sibling: bool,
    wanted: Option<&str>,
    groups: Option<crate::services::GroupResolver>,
    snapshot: Option<std::sync::Arc<crate::storage::GroupProofSnapshot>>,
) -> Result<Vec<(String, Vec<u8>, Value)>> {
    let metadata = match std::fs::symlink_metadata(directory) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(error("cannot read oms land receipts")),
    };
    require(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "land receipts require a real directory",
    )?;
    let store = Store::open(directory)?
        .with_group_resolver(groups)
        .with_group_snapshot(snapshot);
    let mut out = Vec::new();
    for name in store.names(".", 65536, false)? {
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.ends_with(".json") {
            continue;
        }
        let stem = name.split('-').next().unwrap_or("");
        if !crate::repository::commit(stem) || wanted.is_some_and(|sha| stem != sha) {
            continue;
        }
        let raw = match store.read(name, 1024 * 1024) {
            Ok(r) => r,
            Err(_) if sibling => continue,
            Err(e) => return Err(e),
        };
        let value = match json::parse_legacy(&raw, 1024 * 1024) {
            Ok(v) => v,
            Err(_) => continue,
        };
        out.push((name.into(), raw, value));
    }
    Ok(out)
}
fn sibling_binds(plan: &Plan<'_>, receipt: &Value, name: &str) -> Result<bool> {
    let remote = receipt.text("remote");
    let target = receipt.text("target");
    let command = receipt.get("gate").get("command");
    if remote.is_empty() || remote.starts_with('-') || target.is_empty() || command.str().is_err() {
        return Ok(false);
    }
    let url = plan.git().text(&["remote", "get-url", "--push", remote])?;
    let urls = plan
        .git()
        .text(&["remote", "get-url", "--push", "--all", remote])?;
    let lines = urls.lines().collect::<Vec<_>>();
    if lines.len() != 1 || lines[0].is_empty() {
        return Ok(false);
    }
    let destination = if !lines[0].contains(':') {
        std::fs::canonicalize(plan.context.execution_repo.join(lines[0]))
            .ok()
            .map(|p| p.as_os_str().as_bytes().to_vec())
    } else {
        Some(lines[0].as_bytes().to_vec())
    };
    if destination.as_deref() != Some(url.as_bytes()) {
        return Ok(false);
    }
    let payload = Value::Array(vec![
        string(&url),
        string(remote),
        string(target),
        command.clone(),
    ]);
    let digest = json::sha(json::default_bytes(&payload, true)?);
    let request = name.strip_suffix(".json").unwrap_or("");
    Ok(receipt.text("request") == request
        && request.ends_with(&format!("-{}", &digest[..24]))
        && name.starts_with(&format!("{}-", receipt.text("sha"))))
}
fn base(receipt: &Value) -> Result<Option<&str>> {
    let Some(base) = receipt.get("push").opt("base") else {
        return Ok(None);
    };
    require(
        crate::repository::commit(base.str()?),
        "invalid receipt push.base",
    )?;
    Ok(Some(base.str()?))
}
pub(crate) fn commit_landing(
    plan: &Plan<'_>,
    commit: &str,
    expected: Option<&str>,
) -> Result<CommitLanding> {
    require(
        crate::repository::commit(commit),
        "--landed-commit must be a full lowercase commit SHA",
    )?;
    plan.git().guard()?;
    let primary = canonical_land_directory(plan)?;
    let mut legacy = None;
    let mut passed = false;
    let mut unfinished = None;
    for (directory, sibling) in directories(&primary)? {
        for (name, raw, receipt) in entries(
            &directory,
            sibling,
            Some(commit),
            plan.services.group_membership_resolver(),
            plan.group_snapshot.clone(),
        )? {
            if !name.starts_with(&format!("{commit}-"))
                || expected.is_some_and(|d| d != json::sha(&raw))
            {
                continue;
            }
            if !receipt.get("schema").is_int(1)
                || receipt.text("sha") != commit
                || sibling && !sibling_binds(plan, &receipt, &name).unwrap_or(false)
            {
                continue;
            }
            if !receipt.get("gate").get("rc").is_int(0)
                || !receipt.get("push").get("rc").is_int(0)
                || receipt.get("ci").text("conclusion") != "success"
            {
                continue;
            }
            let update = receipt.get("update");
            let deferred =
                update.get("rc").is_int(76) && update.text("reason") == "deferred-live-workers";
            if receipt.text("state") != "passed" && !deferred {
                unfinished = Some(receipt.text("state").to_owned());
                continue;
            }
            passed = true;
            let remote = receipt.text("remote");
            let target = receipt.text("target");
            if remote.is_empty() || target.is_empty() {
                continue;
            }
            let Ok(base) = base(&receipt) else {
                continue;
            };
            if base == Some(commit) || receipt.get("push").get("moved").is_int(0) {
                continue;
            }
            let reference = format!("refs/remotes/{remote}/{target}");
            // A squash or merge commit GitHub built lands the exact head's
            // reviewed content; the head itself never reaches the target.
            let merge = receipt.get("merge");
            let reached = match merge.text("commit") {
                merged if merge.text("state") == "MERGED" && crate::repository::commit(merged) => {
                    merged
                }
                _ => commit,
            };
            let tree = |c: &str| {
                plan.git()
                    .text(&["rev-parse", "--verify", &format!("{c}^{{tree}}")])
            };
            if plan.git().run(&["check-ref-format", &reference]).is_err()
                || reached != commit
                    && (tree(reached).ok().is_none() || tree(reached).ok() != tree(commit).ok())
                || plan.git().ancestor(reached, &reference).is_err()
                || base.is_some_and(|b| plan.git().ancestor(b, commit).is_err())
            {
                continue;
            }
            let landing = object([
                ("kind", string("commit")),
                ("sha", string(commit)),
                ("receipt_sha256", string(json::sha(&raw))),
            ]);
            let actual = CommitLanding {
                landing,
                receipt: receipt.clone(),
                raw,
                name,
                directory: directory.clone(),
            };
            if base.is_some() {
                return Ok(actual);
            }
            if legacy.is_none() {
                legacy = Some(actual);
            }
        }
    }
    if let Some(proof) = legacy {
        return Ok(proof);
    }
    if passed {
        return Err(error(format!(
            "landed commit {commit} is not reachable from a passed receipt's local pushed target ref; fetch its remote first"
        )));
    }
    if unfinished.as_deref() == Some("awaiting-merge") {
        return Err(error(format!(
            "no passed oms land receipt for {commit}: its pull request is open and unmerged; it is not landed until a merge the user asked for"
        )));
    }
    if let Some(state) = unfinished {
        return Err(error(format!(
            "no passed oms land receipt for {commit}: gate, push and CI succeeded but receipt state is {state:?}; re-run oms land to finish installation"
        )));
    }
    Err(error(format!(
        "no passed oms land receipt for {commit} with gate/push ok and CI success; pass full head SHA that oms land pushed"
    )))
}
pub(crate) fn landed_paths(plan: &Plan<'_>, proof: &CommitLanding) -> Result<Vec<String>> {
    let commit = proof.landing.text("sha");
    let primary = canonical_land_directory(plan)?;
    let dirs = directories(&primary)?;
    let mut all = Vec::new();
    for (dir, sibling) in &dirs {
        for entry in entries(
            dir,
            *sibling,
            None,
            plan.services.group_membership_resolver(),
            plan.group_snapshot.clone(),
        )? {
            all.push((dir.clone(), *sibling, entry));
        }
    }
    require(
        all.iter()
            .any(|(_, _, (_, raw, _))| json::sha(raw) == proof.landing.text("receipt_sha256")),
        "landed commit receipt changed before range selection",
    )?;
    let mut base = base(&proof.receipt)?.map(str::to_owned);
    if let Some(mut current) = base.clone() {
        require(
            current != commit,
            "receipt push.base does not describe nonempty landed range",
        )?;
        plan.git().ancestor(&current, commit)?;
        let mut seen = BTreeSet::from([commit.to_owned()]);
        for _ in 0..32 {
            seen.insert(current.clone());
            let mut earlier = None;
            let mut prior_passed = false;
            for (_, sibling, (name, _, r)) in &all {
                if r.text("sha") != current
                    || !r.get("schema").is_int(1)
                    || *sibling && !sibling_binds(plan, r, name).unwrap_or(false)
                {
                    continue;
                }
                if r.text("state") == "passed" {
                    prior_passed = true;
                    break;
                }
                if earlier.is_none()
                    && r.get("push").get("rc").is_int(0)
                    && !r.get("push").get("moved").is_int(0)
                    && let Ok(Some(b)) = crate::product::base(r)
                    && b != current
                {
                    earlier = Some(b.to_owned());
                }
            }
            if prior_passed {
                break;
            }
            let Some(next) = earlier else {
                break;
            };
            if seen.contains(&next) || plan.git().ancestor(&next, &current).is_err() {
                break;
            }
            current = next;
        }
        base = Some(current);
    } else {
        let pushed = all
            .iter()
            .filter(|(directory, _, (_, _, r))| {
                directory == &proof.directory
                    && r.text("sha") != commit
                    && r.get("push").get("rc").is_int(0)
                    && !r.get("push").get("moved").is_int(0)
            })
            .map(|(_, _, (_, _, r))| r.text("sha"))
            .collect::<BTreeSet<_>>();
        let chain = plan
            .git()
            .text(&["rev-list", "--first-parent", "--max-count=1000", commit])?;
        let chain = chain.split_whitespace().collect::<Vec<_>>();
        base = chain
            .iter()
            .skip(1)
            .find(|s| pushed.contains(**s))
            .copied()
            .or_else(|| chain.get(1).copied())
            .map(str::to_owned);
    }
    let mut args = vec!["diff-tree", "-r", "-z", "--name-only", "--no-commit-id"];
    if let Some(ref b) = base {
        args.extend([b, commit]);
    } else {
        args.extend(["--root", commit]);
    }
    paths(&plan.git().run(&args)?)
}
fn paths(raw: &[u8]) -> Result<Vec<String>> {
    raw.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8(s.to_vec()).map_err(|_| error("product path is not UTF-8")))
        .collect()
}
pub(crate) fn legacy_relative(plan: &Plan<'_>, value: &str) -> Result<String> {
    let path = Path::new(value);
    let rel = if path.is_absolute() {
        path.strip_prefix(&plan.context.state_repo)
            .map_err(|_| error("historical evidence path is outside repository"))?
            .to_str()
            .ok_or_else(|| error("historical evidence path is not UTF-8"))?
    } else {
        value
    };
    relative(rel)?;
    Ok(rel.into())
}
pub fn patch_landing_receipt_digest(row: &Value) -> Result<String> {
    require(
        row.get("schema").is_int(1),
        "invalid patch landing receipt schema",
    )?;
    let mut canonical = object([("schema", number(1))]);
    for field in [
        "landing_id",
        "patch",
        "patch_sha",
        "base_sha",
        "task",
        "lease",
        "plan_receipt_sha",
        "plan_done_receipt_sha",
        "approval",
        "approval_version",
    ] {
        canonical.set(field, string(row.get(field).str()?))?;
    }
    if let Some(binding) = row.opt("plan_review_binding") {
        let fence = crate::ReviewFence::parse(&json::canonical(binding)?)?;
        require(
            fence.task_id() == row.text("task")
                && fence.base_sha() == row.text("base_sha")
                && fence.patch_sha256() == row.text("patch_sha")
                && fence.lease_id() == row.text("lease")
                && fence.plan_id() == row.text("plan_id"),
            "landing receipt differs from its exact Plan review binding",
        )?;
    }
    json::hash(&canonical)
}

/// Recover the immutable intent and its successful terminal counterpart from
/// one bounded landing ledger snapshot.
pub fn completed_patch_landing<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    landing_id: &str,
) -> Result<(&'a Value, &'a Value)> {
    require(!landing_id.is_empty(), "missing landing identity")?;
    // Managed capture has its own lifecycle in this ledger under the same id.
    let mut rows = rows.into_iter().filter(|r| {
        r.text("landing_id") == landing_id
            && matches!(r.text("event"), "intent" | "complete" | "abandoned")
    });
    let intent = rows
        .next()
        .ok_or_else(|| error("landing intent unavailable"))?;
    require(
        intent.text("event") == "intent",
        "landing terminal precedes intent",
    )?;
    let hash = patch_landing_receipt_digest(intent)?;
    require(
        intent.text("receipt_sha") == hash,
        "landing intent digest mismatch",
    )?;
    let mut completed = None;
    for row in rows {
        require(
            completed.is_none()
                && row.text("event") == "complete"
                && row.get("plan_id") == intent.get("plan_id")
                && row.get("worktree") == intent.get("worktree")
                && row.get("plan_review_binding") == intent.get("plan_review_binding")
                && row.text("receipt_sha") == hash
                && patch_landing_receipt_digest(row)? == hash,
            "landing ledger lacks an unambiguous successful terminal receipt",
        )?;
        completed = Some(row);
    }
    Ok((
        intent,
        completed.ok_or_else(|| error("landing completion unavailable"))?,
    ))
}

impl Plan<'_> {
    /// Read-only local landing proof for ordinary done tasks. `expected` pins each
    /// task to the generation the caller displayed; `rows` is one ledger snapshot
    /// and `frozen` the canonical managed-capture reader. A task that cannot prove
    /// every binding is omitted (unknown), never reported as failed.
    pub fn local_patch_landings(
        &self,
        plan_id: &str,
        expected: &[(String, String)],
        rows: &[Value],
        frozen: &dyn Fn(&Path, usize) -> Result<Vec<u8>>,
    ) -> Result<Vec<(String, String)>> {
        let snapshot = self.load()?;
        let raw = json::parse_legacy(
            snapshot
                .raw
                .as_deref()
                .ok_or_else(|| error("plan missing"))?,
            MAX_JSON,
        )?;
        require(
            snapshot.plan.text("plan_id") == plan_id && raw.text("plan_id") == plan_id,
            "Plan lineage changed",
        )?;
        // Index every landing event once; a retry has its own landing id.
        let mut attempts = std::collections::BTreeMap::<&str, Vec<&Value>>::new();
        for row in rows
            .iter()
            .filter(|r| matches!(r.text("event"), "intent" | "complete" | "abandoned"))
        {
            attempts
                .entry(row.text("landing_id"))
                .or_default()
                .push(row);
        }
        // Cheap exact-identity index over intents, built once. Only groups under
        // a task's exact (plan, task, lease, done digest) key are ever validated,
        // so unrelated history costs no hashing per displayed task.
        let mut by_key = std::collections::BTreeMap::<[&str; 4], Vec<&str>>::new();
        for (landing, group) in &attempts {
            for intent in group.iter().filter(|r| r.text("event") == "intent") {
                let ids = by_key
                    .entry([
                        intent.text("plan_id"),
                        intent.text("task"),
                        intent.text("lease"),
                        intent.text("plan_done_receipt_sha"),
                    ])
                    .or_default();
                if !ids.contains(landing) {
                    ids.push(landing);
                }
            }
        }
        let mut proven = Vec::new();
        for (id, task_sha256) in expected {
            self.checkpoint()?;
            let found = (|| {
                let stored = raw.get("tasks").opt(id).ok_or_else(|| error("task"))?;
                require(
                    crate::stored_task_revision(&json::canonical(stored)?)? == *task_sha256,
                    "task generation changed",
                )?;
                let task = snapshot.task(id)?;
                let done = json::receipt_digest(task)?;
                // Count every structurally valid exact-key success before looking at
                // any capture path; abandoned or malformed attempts are skipped.
                let key = [plan_id, task.text("id"), task.text("lease_id"), &*done];
                let mut pairs = by_key
                    .get(&key)
                    .into_iter()
                    .flatten()
                    .filter_map(|landing| {
                        let group = attempts.get(landing)?;
                        let (intent, complete) =
                            completed_patch_landing(group.iter().copied(), landing).ok()?;
                        (intent.text("plan_id") == plan_id
                            && intent.get("task") == task.get("id")
                            && intent.text("lease") == task.text("lease_id")
                            && intent.text("plan_done_receipt_sha") == done)
                            .then_some((*landing, intent, complete))
                    });
                match (pairs.next(), pairs.next()) {
                    (Some((landing, intent, complete)), None) => {
                        self.local_landing(plan_id, task, landing, (intent, complete), frozen)
                    }
                    _ => Err(error("unique successful landing unavailable")),
                }
            })();
            if let Ok(receipt) = found {
                proven.push((id.clone(), receipt));
            }
        }
        Ok(proven)
    }
    fn local_landing(
        &self,
        plan_id: &str,
        task: &Value,
        landing_id: &str,
        (intent, complete): (&Value, &Value),
        frozen: &dyn Fn(&Path, usize) -> Result<Vec<u8>>,
    ) -> Result<String> {
        let lease = task.text("lease_id");
        require(
            task.text("state") == "done"
                && !lease.is_empty()
                && task.get("review_lease_id") == task.get("lease_id")
                && !task.get("landing").truth()
                && !task.get("landed_commit").truth(),
            "task is not a done patch landing",
        )?;
        let digest = json::digest(intent.get("patch_sha"))?;
        // Both original refs are compared and read through Store before any
        // verifier that can open a path outside the selected repository.
        let review = task.get("review_evidence");
        let delegate = task.get("delegate_result");
        require(
            review.get("schema").is_int(1)
                && review.get("task_id") == task.get("id")
                && review.text("lease_id") == lease,
            "original review evidence belongs to another task or lease",
        )?;
        for (field, limit) in [("artifact", MAX_JSON), ("patch", MAX_PATCH)] {
            let original = |value: &Value| -> Result<(String, String)> {
                Ok((
                    legacy_relative(self, value.get("path").str()?)?,
                    json::digest(value.get("sha256"))?.to_owned(),
                ))
            };
            let (path, sha) = original(review.get(field))?;
            require(
                original(delegate.get(field))? == (path.clone(), sha.clone())
                    && json::sha(self.store.read(&path, limit)?) == sha
                    && (field == "patch" && sha == digest
                        || field == "artifact"
                            && legacy_relative(self, task.get("artifact").str()?)? == path),
                "original review refs disagree or changed",
            )?;
        }
        self.require_delegate_provenance(task, plan_id, intent.text("base_sha"))?;
        let capture = legacy_relative(self, intent.text("patch"))?;
        require(
            legacy_relative(self, task.get("patch").str()?)? == capture
                && capture == format!(".oms/landing-patches/{landing_id}.patch"),
            "done task is not bound to the frozen landing capture",
        )?;
        let bytes = frozen(&self.context.state_repo.join(&capture), MAX_PATCH)?;
        require(
            json::sha(&bytes) == digest && !bytes.iter().all(u8::is_ascii_whitespace),
            "frozen landing capture differs from the landed digest",
        )?;
        // Either ReviewFence marker demands the strict, fully paired proof.
        let binding = intent
            .opt("plan_review_binding")
            .map(|value| crate::ReviewFence::parse(&json::canonical(value)?))
            .transpose()?;
        let plan_identity = object([("plan_id", string(plan_id))]);
        self.check_landing_result(
            &plan_identity,
            task,
            binding.as_ref(),
            digest,
            intent.text("base_sha"),
        )?;
        crate::approval::landing_authority(self, intent, complete)?;
        Ok(intent.text("receipt_sha").to_owned())
    }
    /// The retained native delegate provenance must still match the review it
    /// produced: schema, sealed successful index, identity, base, and both
    /// reference digests.
    fn require_delegate_provenance(
        &self,
        task: &Value,
        plan_id: &str,
        land_base: &str,
    ) -> Result<()> {
        let result = task.get("delegate_result");
        json::keys(
            result,
            &[
                "schema", "kind", "plan_id", "lease_id", "index", "artifact", "patch",
            ],
            &[],
        )?;
        require(
            result.get("schema").is_int(1)
                && result.text("kind") == "native-delegate-review"
                && result.text("plan_id") == plan_id
                && result.text("lease_id") == task.text("review_lease_id"),
            "invalid native delegate review provenance",
        )?;
        let index_ref = result.get("index");
        let index_path = legacy_relative(self, index_ref.get("path").str()?)?;
        let index_raw = self.store.read(&index_path, 64 * 1024)?;
        require(
            json::sha(&index_raw) == json::digest(index_ref.get("sha256"))?,
            "retained native delegate index changed",
        )?;
        let index = json::parse(&index_raw)?;
        let base = index.text("base_sha");
        let binding = index.get("plan_binding");
        // Same acceptance as the producer: a successful, review-bound, changed run.
        crate::DelegateBinding::parse(&json::canonical(binding)?)?;
        require(
            index.get("schema").is_int(1)
                && index.text("kind") == "delegate"
                && index.get("exit").is_int(0)
                && index.get("verify_exit").is_int(0)
                && index.text("verification") == "passed"
                && index.text("state") == "review"
                && index.get("no_change") == &Value::Bool(false)
                && index.text("task_id") == task.text("id")
                && !index.text("operation_id").is_empty()
                && !task.text("provider").is_empty()
                && index.text("provider") == task.text("provider")
                && !base.is_empty()
                && binding.text("base_sha") == base
                && binding.text("task_id") == task.text("id")
                && binding.get("lease_epoch") == task.get("lease_epoch")
                && binding.get("plan_id") == result.get("plan_id")
                && binding.get("lease_id") == result.get("lease_id")
                && (base == land_base || self.git().ancestor(base, land_base).is_ok()),
            "retained native delegate index changed identity",
        )?;
        for (field, digest) in [("artifact", "artifact_sha256"), ("patch", "patch_sha256")] {
            require(
                result.get(field).get("sha256") == index.get(digest),
                "retained native delegate review bytes or paths changed",
            )?;
        }
        Ok(())
    }
    pub fn patch_landing_rows(&self) -> Result<Vec<Value>> {
        self.store.rows(".oms/landings.jsonl", true)
    }
}

pub(crate) fn satisfaction(
    plan: &Plan<'_>,
    bundle: &Value,
    tasks: &Value,
    plan_id: &str,
) -> Result<Value> {
    let successor = bundle.get("successor");
    let kind = successor.text("product_kind");
    let mut fields = vec![
        "plan_id",
        "task_id",
        "task_sha256",
        "original_contract",
        "product_kind",
    ];
    match kind {
        "patch-land" => fields.extend(["landing_id", "admission_event_id", "land_event_id"]),
        "commit" => fields.extend(["commit_sha", "land_receipt_sha256"]),
        _ => return Err(error("unsupported successor product kind")),
    };
    json::keys(successor, &fields, &[])?;
    require(
        successor.text("plan_id") == plan_id && successor.get("task_id") != bundle.get("task_id"),
        "archived/cross-plan successors and cycles are unsupported",
    )?;
    let task = tasks
        .opt(successor.get("task_id").str()?)
        .ok_or_else(|| error("unknown successor identity"))?;
    require(
        task.text("state") == "done"
            && !task.get("completion_kind").truth()
            && json::receipt_digest(task)? == successor.text("task_sha256")
            && json::projection(task)? == *successor.get("original_contract"),
        "successor must independently complete exact actual landing contract",
    )?;
    let mut pending = vec![successor.text("task_id").to_owned()];
    let mut visited = BTreeSet::new();
    while let Some(current) = pending.pop() {
        require(
            current != bundle.text("task_id"),
            "successor depends on original task",
        )?;
        if visited.insert(current.clone())
            && let Some(t) = tasks.opt(&current)
            && let Some(deps) = t.opt("depends")
        {
            pending.extend(deps.strings()?.iter().map(|s| s.to_string()));
        }
    }
    if kind == "commit" {
        return commit_product(plan, bundle, task);
    }
    require(
        !task.get("landing").truth() && !task.get("landed_commit").truth(),
        "patch successor has contradictory commit landing fields",
    )?;
    let rows = plan.patch_landing_rows()?;
    let (intent, completed) = completed_patch_landing(&rows, successor.text("landing_id"))?;
    require(
        intent.text("plan_id") == plan_id
            && intent.get("task") == successor.get("task_id")
            && intent.get("lease") == task.get("lease_id")
            && intent.text("plan_done_receipt_sha") == json::receipt_digest(task)?
            && intent.get("patch") == task.get("patch")
            && intent.get("base_sha") == bundle.get("base_commit"),
        "successor lacks exact terminal successful patch-land receipt",
    )?;
    let patch_ref = object([
        ("path", string(legacy_relative(plan, intent.text("patch"))?)),
        ("sha256", string(json::digest(intent.get("patch_sha"))?)),
    ]);
    let binding = intent
        .opt("plan_review_binding")
        .map(|value| crate::ReviewFence::parse(&json::canonical(value)?))
        .transpose()?;
    let plan_identity = object([("plan_id", string(plan_id))]);
    plan.check_landing_result(
        &plan_identity,
        task,
        binding.as_ref(),
        patch_ref.text("sha256"),
        intent.text("base_sha"),
    )?;
    let patch = reference(plan, &patch_ref)?;
    require(
        !patch.iter().all(u8::is_ascii_whitespace),
        "no-op patch cannot satisfy obligations",
    )?;
    let index = plan.store.rows(".oms/artifacts/index.jsonl", false)?;
    let indexed = |event: &str, kind: &str| -> Result<Value> {
        let rows = index
            .iter()
            .filter(|r| r.text("event_id") == event)
            .collect::<Vec<_>>();
        require(rows.len() == 1, "successor indexed receipt missing")?;
        let row = rows[0];
        require(
            row.text("kind") == kind
                && row.get("exit").is_int(0)
                && row.text("plan_id") == plan_id
                && row.get("task_id") == successor.get("task_id")
                && row.get("patch_sha256") == patch_ref.get("sha256"),
            "successor admission/land index mismatch",
        )?;
        if kind == "patch-admit" && row.opt("patch_external").is_some() {
            let ext = row.get("patch_external");
            json::keys(ext, &["name", "owned", "sha256"], &[])?;
            crate::completion::text(ext.get("name").str()?, "external patch name", 1000)?;
            require(
                row.opt("patch").is_none()
                    && ext.get("owned") == &Value::Bool(false)
                    && ext.get("sha256") == patch_ref.get("sha256"),
                "successor admission external patch mismatch",
            )?;
        } else {
            require(
                row.opt("patch_external").is_none()
                    && legacy_relative(plan, row.get("patch").str()?)? == patch_ref.text("path"),
                "successor admission/land index mismatch",
            )?;
        }
        Ok(row.clone())
    };
    let admission = indexed(successor.get("admission_event_id").str()?, "patch-admit")?;
    let landed = indexed(successor.get("land_event_id").str()?, "patch-land")?;
    let report = object([
        ("path", admission.get("artifact").clone()),
        ("sha256", admission.get("artifact_sha256").clone()),
    ]);
    require(
        reference(plan, &report)?.starts_with(b"# Patch admission: ADMIT\n"),
        "successor admission verdict is not successful",
    )?;
    crate::approval::landing_authority(plan, intent, completed)?;
    let product = crate::repository::ProductIndex::new(&plan.git())?;
    product.run(&plan.git(), &["read-tree", intent.text("base_sha")], None)?;
    product.run(
        &plan.git(),
        &["apply", "--cached", "--binary", "-"],
        Some(&patch),
    )?;
    let changed = paths(&product.run(
        &plan.git(),
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            intent.text("base_sha"),
        ],
        None,
    )?)?;
    let envelope = bundle.get("source_envelope").strings()?;
    require(
        !changed.is_empty() && changed.iter().all(|p| envelope.contains(&p.as_str())),
        "successor patch empty or product manifest omits changed paths",
    )?;
    for item in bundle.get("source_manifest").array()? {
        let listing = product.run(
            &plan.git(),
            &["ls-files", "--stage", "-z", "--", item.text("path")],
            None,
        )?;
        validate_product_entry(
            &listing,
            item,
            |oid| product.run(&plan.git(), &["cat-file", "blob", oid], None),
            false,
        )?;
    }
    require(
        bundle.get("requirements").array()?.iter().any(|r| {
            r.get("evidence")
                .array()
                .is_ok_and(|e| e.contains(&report) || e.contains(&patch_ref))
        }),
        "actual successor evidence missing from obligation map",
    )?;
    Ok(object([
        ("intent", intent.clone()),
        ("complete", completed.clone()),
        ("admission", admission),
        ("land", landed),
    ]))
}
fn validate_product_entry(
    raw: &[u8],
    item: &Value,
    read: impl FnOnce(&str) -> Result<Vec<u8>>,
    tree: bool,
) -> Result<()> {
    if item.text("state") == "absent" {
        return require(
            raw.is_empty(),
            "source deletion differs from successor product",
        );
    }
    let entries = raw.split(|b| *b == 0).collect::<Vec<_>>();
    require(
        entries.len() == 2 && !entries[0].is_empty(),
        "product source absent or ambiguous",
    )?;
    let at = entries[0]
        .iter()
        .position(|b| *b == b'\t')
        .ok_or_else(|| error("product source metadata missing"))?;
    require(
        &entries[0][at + 1..] == item.text("path").as_bytes(),
        "product source path differs",
    )?;
    let fields = std::str::from_utf8(&entries[0][..at])
        .map_err(|_| error("product metadata not ASCII"))?
        .split_whitespace()
        .collect::<Vec<_>>();
    require(
        fields.len() == 3
            && fields[0] == item.text("mode")
            && fields[if tree { 1 } else { 2 }] == if tree { "blob" } else { "0" },
        "source mode/type differs from successor product",
    )?;
    let oid = fields[if tree { 2 } else { 1 }];
    require(
        json::sha(read(oid)?) == item.text("sha256"),
        "source content differs from successor product",
    )
}
fn commit_product(plan: &Plan<'_>, bundle: &Value, task: &Value) -> Result<Value> {
    let successor = bundle.get("successor");
    let commit = successor.get("commit_sha").str()?;
    if crate::candidate_review::required(task)? {
        let candidate =
            crate::candidate_review::replay_acceptance(plan, successor.text("plan_id"), task)?;
        crate::candidate_review::check_commit(plan, &candidate, commit)?;
    }
    let wanted = object([
        ("kind", string("commit")),
        ("sha", string(commit)),
        (
            "receipt_sha256",
            string(json::digest(successor.get("land_receipt_sha256"))?),
        ),
    ]);
    require(
        task.get("landing") == &wanted
            && (!task.get("landed_commit").truth() || task.text("landed_commit") == commit),
        "successor exact terminal commit landing mismatch",
    )?;
    let proof = commit_landing(plan, commit, Some(wanted.text("receipt_sha256")))?;
    require(
        proof.landing == wanted,
        "successor commit receipt differs from existing landing proof",
    )?;
    plan.git().ancestor(bundle.text("base_commit"), commit)?;
    let changed = paths(&plan.git().run(&[
        "diff",
        "--name-only",
        "-z",
        bundle.text("base_commit"),
        commit,
    ])?)?;
    let envelope = bundle.get("source_envelope").strings()?;
    require(
        !changed.is_empty() && changed.iter().all(|p| envelope.contains(&p.as_str())),
        "commit product empty, unrelated or incompletely covered",
    )?;
    for item in bundle.get("source_manifest").array()? {
        let raw = plan
            .git()
            .run(&["ls-tree", "-z", commit, "--", item.text("path")])?;
        validate_product_entry(
            &raw,
            item,
            |oid| plan.git().run(&["cat-file", "blob", oid]),
            true,
        )?;
    }
    let mut product = object([
        ("product_kind", string("commit")),
        ("landing", wanted),
        ("receipt_name", string(proof.name)),
        ("receipt", proof.receipt),
        ("receipt_raw_sha256", string(json::sha(proof.raw))),
    ]);
    if !task.text("artifact").is_empty() {
        let path = legacy_relative(plan, task.text("artifact"))?;
        let artifact = object([
            ("path", string(&path)),
            (
                "sha256",
                string(json::sha(plan.store.read(path, MAX_JSON)?)),
            ),
        ]);
        require(
            bundle.get("requirements").array()?.iter().any(|r| {
                r.get("evidence")
                    .array()
                    .is_ok_and(|e| e.contains(&artifact))
            }),
            "actual committed successor evidence missing from obligation map",
        )?;
        product.set("artifact", artifact)?;
    }
    Ok(product)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::GroupMembership;
    use crate::storage::GroupProofSnapshot;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn completed_patch_receipt_requires_the_exact_prior_intent() {
        let mut intent = object([
            ("schema", number(1)),
            ("event", string("intent")),
            ("landing_id", string("land-fixture")),
            ("patch", string("exact.patch")),
            ("patch_sha", string("a".repeat(64))),
            ("base_sha", string("b".repeat(40))),
            ("task", string("task")),
            ("lease", string("lease")),
            ("plan_receipt_sha", string("c".repeat(64))),
            ("plan_done_receipt_sha", string("d".repeat(64))),
            ("approval", string("")),
            ("approval_version", string("")),
            ("worktree", string("workspace")),
            ("plan_id", string("plan")),
        ]);
        let hash = patch_landing_receipt_digest(&intent).unwrap();
        intent.set("receipt_sha", string(&hash)).unwrap();
        let mut completed = intent.clone();
        completed.set("event", string("complete")).unwrap();
        let finish = |rows: &[Value]| completed_patch_landing(rows, "land-fixture").is_ok();
        assert!(finish(&[intent.clone(), completed.clone()]));
        let capture = object([
            ("event", string("capture-reserved")),
            ("landing_id", string("land-fixture")),
        ]);
        assert!(finish(&[capture, intent.clone(), completed.clone()]));
        assert!(!finish(std::slice::from_ref(&completed)));
        assert!(!finish(&[
            intent.clone(),
            completed.clone(),
            completed.clone()
        ]));
        assert!(!finish(&[completed.clone(), intent.clone()]));
        assert!(!finish(&[
            intent.clone(),
            intent.clone(),
            completed.clone()
        ]));
        let mut forged = completed.clone();
        forged
            .set("plan_done_receipt_sha", string("e".repeat(64)))
            .unwrap();
        assert!(!finish(&[intent.clone(), forged]));
        let mut abandoned = intent.clone();
        abandoned.set("event", string("abandoned")).unwrap();
        assert!(!finish(&[intent, completed, abandoned]));
    }

    #[test]
    fn receipt_entries_keep_the_bounded_group_readset() {
        static ORDINARY_QUERIES: AtomicUsize = AtomicUsize::new(0);
        fn ordinary(_: u32) -> Result<GroupMembership> {
            ORDINARY_QUERIES.fetch_add(1, Ordering::Relaxed);
            Err(error(
                "ordinary group query must not run in bounded admission",
            ))
        }
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let directory = Directory(std::env::temp_dir().join(format!(
            "oms-plan-group-receipts-{}",
            crate::storage::random_hex(16).unwrap()
        )));
        std::fs::create_dir(&directory.0).unwrap();
        std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o770)).unwrap();
        let name = format!("{}-fixture.json", "a".repeat(40));
        std::fs::write(directory.0.join(&name), b"{}").unwrap();
        std::fs::set_permissions(
            directory.0.join(&name),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let gid = std::fs::metadata(&directory.0).unwrap().gid();
        let snapshot = Arc::new(GroupProofSnapshot::new());
        assert!(
            entries(
                &directory.0,
                false,
                None,
                Some(ordinary),
                Some(snapshot.clone())
            )
            .is_err()
        );
        assert_eq!(snapshot.missing().unwrap(), Some(gid));
        assert_eq!(ORDINARY_QUERIES.load(Ordering::Relaxed), 0);
        snapshot
            .insert(
                gid,
                GroupMembership {
                    gid,
                    explicit_member_uids: vec![],
                    primary_member_uids: vec![rustix::process::getuid().as_raw()],
                },
            )
            .unwrap();
        let rows = entries(
            &directory.0,
            false,
            None,
            Some(ordinary),
            Some(snapshot.clone()),
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, name);
        assert_eq!(snapshot.proofs().unwrap().len(), 1);
        assert_eq!(ORDINARY_QUERIES.load(Ordering::Relaxed), 0);
        assert!(entries(&directory.0, false, None, Some(ordinary), None).is_err());
        assert_eq!(ORDINARY_QUERIES.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn local_landing_proof_binds_distinct_original_and_frozen_patches() {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let root = std::env::temp_dir().join(format!(
            "oms-local-landing-{}-{}",
            std::process::id(),
            crate::storage::random_hex(8).unwrap()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Temp(std::fs::canonicalize(root).unwrap());
        let stop = std::sync::atomic::AtomicBool::new(false);
        let context = crate::Context::from_selected_state_before(
            &crate::Request::new(crate::Action::Status),
            &root.0,
            &root.0,
            &root.0,
            &stop,
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .unwrap();
        let plan = Plan::open(context, &crate::UnavailableServices, &stop).unwrap();
        let body = b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-a\n+b\n";
        let seal = |bytes: &[u8], suffix: &str| {
            plan.store
                .immutable(".oms/plan/delegate-results", bytes, suffix, MAX_PATCH)
                .unwrap()
                .0
        };
        let (original, report) = (seal(body, ".patch"), seal(b"reviewed\n", ".md"));
        let (digest, plan_id) = (json::sha(body), format!("plan_{}", "a".repeat(32)));
        let lease = format!("lease_{}", "c".repeat(32));
        let (base, landing) = ("b".repeat(40), "land-20261202T000000Z-abcdef12");
        let frozen_path = format!(".oms/landing-patches/{landing}.patch");
        // The real producer's successful, review-bound index, with one field varied.
        let index_value = |operation: &str, tweak: Option<(&str, Value)>| {
            let mut index = object([
                ("schema", number(1)),
                ("kind", string("delegate")),
                ("task_id", string("task")),
                ("provider", string("codex")),
                ("operation_id", string(operation)),
                ("base_sha", string(&base)),
                ("exit", number(0)),
                ("verify_exit", number(0)),
                ("verification", string("passed")),
                ("state", string("review")),
                ("no_change", Value::Bool(false)),
                (
                    "plan_binding",
                    object([
                        ("schema", number(1)),
                        ("plan_id", string(&plan_id)),
                        ("task_id", string("task")),
                        ("task_sha256", string("d".repeat(64))),
                        ("lease_id", string(&lease)),
                        ("lease_epoch", number(1)),
                        ("base_sha", string(&base)),
                    ]),
                ),
                ("artifact_sha256", report.get("sha256").clone()),
                ("patch_sha256", original.get("sha256").clone()),
            ]);
            if let Some((key, value)) = tweak {
                index.set(key, value).unwrap();
            }
            seal(&json::pretty(&index).unwrap(), ".json")
        };
        let index = index_value("op", None);
        let other_index = index_value("", None);
        let mut missing_index = index.clone();
        missing_index
            .set("path", string(".oms/plan/delegate-results/missing.json"))
            .unwrap();
        let mut changed_index = index.clone();
        changed_index.set("sha256", string("0".repeat(64))).unwrap();
        let original_path = original.text("path").to_owned();
        let build = |delegate_lease: &str, original_path: &str, index: &Value| {
            let mut review_patch = original.clone();
            review_patch.set("path", string(original_path)).unwrap();
            object([
                ("id", string("task")),
                ("title", string("fixture")),
                ("state", string("done")),
                ("provider", string("codex")),
                ("lease_id", string(&lease)),
                ("lease_epoch", number(1)),
                ("review_lease_id", string(&lease)),
                ("artifact", report.get("path").clone()),
                ("patch", string(&frozen_path)),
                (
                    "review_evidence",
                    object([
                        ("schema", number(1)),
                        ("task_id", string("task")),
                        ("lease_id", string(&lease)),
                        ("artifact", report.clone()),
                        ("patch", review_patch),
                    ]),
                ),
                (
                    "delegate_result",
                    object([
                        ("schema", number(1)),
                        ("kind", string("native-delegate-review")),
                        ("lease_id", string(delegate_lease)),
                        ("plan_id", string(&plan_id)),
                        ("index", index.clone()),
                        ("artifact", report.clone()),
                        ("patch", original.clone()),
                    ]),
                ),
            ])
        };
        let write_plan = |task: &Value| {
            let plan = object([
                ("schema", number(3)),
                ("goal", string("")),
                ("accept", string("")),
                ("plan_id", string(&plan_id)),
                ("tasks", object([("task", task.clone())])),
            ]);
            let file = root.0.join(".oms/plan/tasks.json");
            let _ = std::fs::remove_file(&file);
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(file)
                .unwrap();
            std::io::Write::write_all(&mut out, &json::pretty(&plan).unwrap()).unwrap();
        };
        // Writes the Plan and returns its exact pair of landing rows plus the
        // generation a caller would have displayed.
        let landed = |task: &Value, id: &str, fence: Option<&Value>| {
            write_plan(task);
            let done = plan.load().unwrap().task("task").unwrap().clone();
            let mut intent = object([
                ("schema", number(1)),
                ("event", string("intent")),
                ("landing_id", string(id)),
                ("patch", string(format!(".oms/landing-patches/{id}.patch"))),
                ("patch_sha", string(&digest)),
                ("base_sha", string(&base)),
                ("task", string("task")),
                ("lease", string(&lease)),
                ("plan_receipt_sha", string("c".repeat(64))),
                (
                    "plan_done_receipt_sha",
                    string(json::receipt_digest(&done).unwrap()),
                ),
                ("approval", string("")),
                ("approval_version", string("")),
                ("worktree", string("workspace")),
                ("plan_id", string(&plan_id)),
            ]);
            if let Some(fence) = fence {
                intent.set("plan_review_binding", fence.clone()).unwrap();
            }
            let hash = patch_landing_receipt_digest(&intent).unwrap();
            intent.set("receipt_sha", string(&hash)).unwrap();
            let mut complete = intent.clone();
            complete.set("event", string("complete")).unwrap();
            let expected = vec![(
                "task".to_owned(),
                crate::stored_task_revision(&json::canonical(&done).unwrap()).unwrap(),
            )];
            (vec![intent, complete], expected, hash)
        };
        let capture = root.0.join(&frozen_path);
        let frozen: &dyn Fn(&Path, usize) -> Result<Vec<u8>> = &|path, _| {
            require(path == capture, "unexpected frozen path")?;
            Ok(body.to_vec())
        };
        let run = |rows: &[Value], expected: &[(String, String)], frozen| {
            plan.local_patch_landings(&plan_id, expected, rows, frozen)
                .unwrap()
        };
        let task = build(&lease, &original_path, &index);
        let (rows, expected, hash) = landed(&task, landing, None);
        assert_ne!(original.text("path"), frozen_path);
        assert_eq!(
            run(&rows, &expected, frozen),
            [("task".into(), hash.clone())]
        );
        // Stale generation, unpaired/duplicate/contradictory rows and a divergent capture are unknown.
        assert!(run(&rows, &[("task".into(), "f".repeat(64))], frozen).is_empty());
        assert!(run(&rows[..1], &expected, frozen).is_empty());
        let mut abandoned = rows[1].clone();
        abandoned.set("event", string("abandoned")).unwrap();
        for bad in [
            vec![rows[0].clone(), rows[0].clone(), rows[1].clone()],
            vec![rows[0].clone(), rows[1].clone(), rows[1].clone()],
            vec![rows[0].clone(), rows[1].clone(), abandoned.clone()],
        ] {
            assert!(run(&bad, &expected, frozen).is_empty());
        }
        let other: &dyn Fn(&Path, usize) -> Result<Vec<u8>> = &|_, _| Ok(b"other\n".to_vec());
        assert!(run(&rows, &expected, other).is_empty());
        let refused: &dyn Fn(&Path, usize) -> Result<Vec<u8>> =
            &|_, _| Err(error("two-link shape"));
        assert!(run(&rows, &expected, refused).is_empty());
        // An older abandoned attempt neither masks nor competes with the completed retry.
        let retried = |id: &str, event: &str| {
            let mut row = rows[0].clone();
            row.set("landing_id", string(id)).unwrap();
            row.set("event", string(event)).unwrap();
            row
        };
        let old = "land-20261201T000000Z-abcdef12";
        let retry = [
            retried(old, "intent"),
            retried(old, "abandoned"),
            rows[0].clone(),
            rows[1].clone(),
        ];
        assert_eq!(
            run(&retry, &expected, frozen),
            [("task".into(), hash.clone())]
        );
        // A second independent exact success is ambiguous even though only one
        // pair can match the task's canonical frozen path.
        let rival = "land-20261201T000000Z-fedcba98";
        let rival_pair = |row: &Value, task: &str| {
            let mut row = row.clone();
            row.set("landing_id", string(rival)).unwrap();
            row.set("task", string(task)).unwrap();
            row.set(
                "patch",
                string(format!(".oms/landing-patches/{rival}.patch")),
            )
            .unwrap();
            let receipt = patch_landing_receipt_digest(&row).unwrap();
            row.set("receipt_sha", string(receipt)).unwrap();
            row
        };
        let mut competing = rows.clone();
        competing.extend(rows.iter().map(|r| rival_pair(r, "task")));
        assert!(run(&competing, &expected, frozen).is_empty());
        // A fully valid completion for another task is unrelated history: it is
        // outside the exact identity key, so it neither competes nor is validated.
        let mut unrelated = rows.clone();
        unrelated.extend(rows.iter().map(|r| rival_pair(r, "other")));
        assert_eq!(
            run(&unrelated, &expected, frozen),
            [("task".into(), hash.clone())]
        );
        // Ownership: another lease, an original outside the repository, or an
        // unreadable, changed, foreign or unsuccessful delegate index never proves landing.
        let failed = |key: &str, value: Value| {
            build(
                &lease,
                &original_path,
                &index_value("op", Some((key, value))),
            )
        };
        for variant in [
            build("other", &original_path, &index),
            build(&lease, "/etc/passwd", &index),
            build(&lease, &original_path, &missing_index),
            build(&lease, &original_path, &changed_index),
            build(&lease, &original_path, &other_index),
            failed("exit", number(1)),
            failed("verify_exit", number(2)),
            failed("verification", string("failed")),
            failed("state", string("blocked")),
            failed("no_change", Value::Bool(true)),
            failed("kind", string("other")),
            failed("plan_binding", object([("schema", number(1))])),
        ] {
            let (rows, expected, _) = landed(&variant, landing, None);
            assert!(run(&rows, &expected, frozen).is_empty());
        }
        // An absent outcome is not a proof either.
        let sparse = index_value("op", None);
        let mut value =
            json::parse(&plan.store.read(sparse.text("path"), 64 * 1024).unwrap()).unwrap();
        for key in ["exit", "verify_exit", "verification", "state", "no_change"] {
            value.remove(key).unwrap();
            let sealed = seal(&json::pretty(&value).unwrap(), ".json");
            let task = build(&lease, &original_path, &sealed);
            let (rows, expected, _) = landed(&task, landing, None);
            assert!(run(&rows, &expected, frozen).is_empty());
        }
        // Either ReviewFence marker requires the strict paired proof.
        let fence = |report_sha: &str| {
            json::parse(
                &json::canonical(&object([
                    (
                        "binding",
                        object([
                            ("schema", number(1)),
                            ("plan_id", string(&plan_id)),
                            ("task_id", string("task")),
                            ("task_sha256", string("d".repeat(64))),
                            ("lease_id", string(&lease)),
                            ("lease_epoch", number(1)),
                            ("base_sha", string(&base)),
                        ]),
                    ),
                    ("report_sha256", string(report_sha)),
                    ("patch_sha256", string(&digest)),
                ]))
                .unwrap(),
            )
            .unwrap()
        };
        let good = fence(report.text("sha256"));
        let mut stamped = task.clone();
        crate::ReviewFence::parse(&json::canonical(&good).unwrap())
            .unwrap()
            .stamp_landing_task(&mut stamped)
            .unwrap();
        let (rows, expected, hash) = landed(&stamped, landing, Some(&good));
        assert_eq!(run(&rows, &expected, frozen), [("task".into(), hash)]);
        let (rows, expected, _) = landed(&stamped, landing, None);
        assert!(run(&rows, &expected, frozen).is_empty());
        let (rows, expected, _) = landed(&task, landing, Some(&good));
        assert!(run(&rows, &expected, frozen).is_empty());
        let (rows, expected, _) = landed(&stamped, landing, Some(&fence(&"9".repeat(64))));
        assert!(run(&rows, &expected, frozen).is_empty());
        let mut review = task.clone();
        review.set("state", string("review")).unwrap();
        let (rows, expected, _) = landed(&review, landing, None);
        assert!(run(&rows, &expected, frozen).is_empty());
    }
}
