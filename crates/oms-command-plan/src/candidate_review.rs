//! Candidate evidence shared by the Peer producer and Plan consumers.
use crate::engine::{REVIEW_TTL, check_indexed_delegate, parse_ts, receipt_id, room_id};
use crate::json::{self, Value, object, string};
use crate::repository::{self, ProductIndex, trim};
use crate::storage::{MAX_JSON, MAX_PATCH, MAX_STREAM, Store};
use crate::{DelegateBinding, Plan, Result, error, require};
use std::collections::BTreeSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

pub const PROOF_DIRECTORY: &str = ".oms/artifacts/candidate-review-proofs-v1";
const INDEX: &str = ".oms/artifacts/index.jsonl";
pub const VERSION: u64 = 1;
pub(crate) const REQUIREMENT: &str = "candidate_review_requirement";
pub(crate) const ACCEPTANCE: &str = "candidate_review_acceptance";
pub(crate) const COMPLETION_SHA256: &str = "candidate_review_completion_sha256";
/// Plan record of an exact retained patch re-admitted on a drifted base.
pub(crate) const REAPPLY: &str = "candidate_reapply";

#[derive(Clone, Debug)]
pub struct CandidateReviewRequirement(String);

impl CandidateReviewRequirement {
    pub fn gate(contract_sha256: &str) -> Result<Self> {
        require(
            json::hex(contract_sha256, 64),
            "invalid candidate review admission contract digest",
        )?;
        Ok(Self(contract_sha256.to_owned()))
    }

    pub fn value(&self) -> Value {
        object([
            ("version", json::number(VERSION as i128)),
            ("mode", string("gate")),
            ("admission_contract_sha256", string(&self.0)),
        ])
    }
}

pub(crate) fn required(task: &Value) -> Result<bool> {
    let Some(requirement) = task.opt(REQUIREMENT) else {
        return Ok(false);
    };
    same_value(
        requirement,
        &CandidateReviewRequirement::gate(requirement.text("admission_contract_sha256"))?.value(),
        "unsupported candidate review requirement",
    )?;
    Ok(true)
}

pub(crate) fn cancelled(snapshot: &crate::engine::Snapshot, task: &Value) -> Result<bool> {
    if !required(task)? {
        return Ok(false);
    }
    let digest = task.get(REQUIREMENT).text("admission_contract_sha256");
    Ok(snapshot.tasks()?.iter().any(|(_, other)| {
        other.text("state") == "cancelled"
            && other.get(REQUIREMENT).text("admission_contract_sha256") == digest
    }))
}

pub(crate) fn verifier_consent(task: &mut Value, consent: &Value) -> Result<()> {
    require(
        matches!(consent, Value::Bool(_)),
        "allow_verifier_change must be a boolean",
    )?;
    task.set("allow_verifier_change", consent.clone())
}

pub(crate) fn forbid_alternate_completion(task: &Value) -> Result<()> {
    require(
        !required(task)?,
        "candidate review required: task must complete through canonical landing",
    )
}

fn verifier_paths(command: &str, root: &Path) -> Result<BTreeSet<PathBuf>> {
    // shlex handles quoting and escaping. Separate unquoted shell operators
    // first so adjacent redirects and command separators are boundaries.
    let mut input = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut word_start = true;
    let mut comment = false;
    for ch in command.chars() {
        let mut next = ch;
        if comment {
            comment = ch != '\n';
        } else if escaped {
            escaped = false;
            word_start &= ch == '\n';
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
            word_start = false;
        } else if ch == '#' && word_start {
            comment = true;
        } else if ";|&<>()`".contains(ch) {
            next = ' ';
            word_start = true;
        } else {
            word_start = matches!(ch, ' ' | '\t' | '\n');
        }
        input.push(next);
    }
    let words = shlex::split(&input).ok_or_else(|| error("invalid frozen verifier shell words"))?;
    Ok(words
        .iter()
        .filter_map(|word| {
            let mut path = PathBuf::new();
            for part in Path::new(word).components() {
                match part {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        if !path.pop() && !path.has_root() {
                            return None;
                        }
                    }
                    _ => path.push(part),
                }
            }
            if path.is_absolute() {
                path = path.strip_prefix(root).ok()?.to_owned();
            }
            Some(path)
        })
        .collect())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    BeforeAcceptance,
    AcceptedReplay,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disposition {
    Pass,
    BlockingFail,
    Inconclusive,
    Cancelled,
}

impl Disposition {
    fn complete(self) -> bool {
        matches!(self, Self::Pass | Self::BlockingFail)
    }

    pub fn exit(self) -> usize {
        match self {
            Self::Pass => 0,
            Self::BlockingFail => 1,
            Self::Inconclusive => 2,
            Self::Cancelled => 130,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::BlockingFail => "blocking-fail",
            Self::Inconclusive => "inconclusive",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug)]
pub struct CheckedCandidateReview {
    pub disposition: Disposition,
    pub reason: &'static str,
}

impl CheckedCandidateReview {
    pub fn evidence(&self) -> Value {
        object([
            ("kind", string(self.disposition.name())),
            ("reason", string(self.reason)),
        ])
    }
}

/// The selection comes from Plan and its source index. The frozen revision is
/// kept separately so replay never substitutes the post-acceptance task.
pub struct CandidateBinding {
    value: Value,
    task: Value,
    patch: Vec<u8>,
    review_diff: Vec<u8>,
    minimum_seats: usize,
}

impl CandidateBinding {
    pub fn evidence(&self) -> &Value {
        &self.value
    }

    pub fn patch(&self) -> &[u8] {
        &self.patch
    }

    pub fn review_diff(&self) -> &[u8] {
        &self.review_diff
    }

    pub fn minimum_seats(&self) -> usize {
        self.minimum_seats
    }

    /// The caller must retain this pre-review revision in its acceptance receipt.
    pub fn frozen_task(&self) -> &Value {
        &self.task
    }

    pub fn verifier(&self) -> &str {
        self.task.text("verify")
    }

    pub fn candidate(&self) -> Value {
        let patch = self.value.get("patch");
        object([
            ("patch", patch.get("path").clone()),
            ("patch_sha256", patch.get("sha256").clone()),
            ("base", self.value.get("base_sha").clone()),
            ("result_tree", self.value.get("result_tree").clone()),
            ("event_id", self.value.get("event_id").clone()),
        ])
    }
}

/// The same family rules used to check requested and executed reviewer routes.
pub fn model_family(provider: &str, model: &str) -> Option<&'static str> {
    let model = model.to_ascii_lowercase();
    let model = model.rsplit('/').next().unwrap_or(&model);
    if model.is_empty() || model == "provider-default" {
        return None;
    }
    if model.starts_with("gpt-")
        || model.starts_with("gpt ")
        || ["o1", "o3", "o4"].iter().any(|prefix| {
            model == *prefix
                || model
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.starts_with('-'))
        })
    {
        Some("openai")
    } else if model.starts_with("claude-")
        || model.starts_with("claude ")
        || provider == "claude" && matches!(model, "opus" | "sonnet" | "fable" | "haiku")
    {
        Some("anthropic")
    } else if model.starts_with("gemini-") || model.starts_with("gemini ") {
        Some("google")
    } else {
        None
    }
}

pub fn terminal_verdict(answer: &str) -> Option<&'static str> {
    let mut lines = answer
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let terminal = match lines.next_back()? {
        "GATE: pass" => "pass",
        "GATE: fail" => "fail",
        _ => return None,
    };
    (!lines.any(|line| {
        line.trim_start_matches(['*', '`', '>', '#', ' '])
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("GATE:"))
    }))
    .then_some(terminal)
}

pub fn test_path(path: &str) -> bool {
    static TEST_PATH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    TEST_PATH
        .get_or_init(|| {
            regex::Regex::new(
                r"(^|/)(tests?|spec)/|(^|/)test_[^/]+$|[^/]*(_test|_spec|\.test|\.spec)\.[^/.]+$",
            )
            .expect("valid verifier test path pattern")
        })
        .is_match(path)
}

pub fn verifier_surface(path: &str) -> bool {
    test_path(path)
        || [
            "pytest.ini",
            "tox.ini",
            "pyproject.toml",
            "package.json",
            "Makefile",
        ]
        .contains(&path)
}

fn read_ref(store: &Store, reference: &Value, limit: usize) -> Result<Vec<u8>> {
    json::keys(reference, &["path", "sha256"], &[])?;
    let path = reference.text("path");
    crate::decision::relative(path)?;
    require(
        path.starts_with(".oms/artifacts/") && json::hex(reference.text("sha256"), 64),
        "candidate evidence requires a bounded artifact path and digest",
    )?;
    let bytes = store.read(path, limit)?;
    require(
        !bytes.is_empty() && json::sha(&bytes) == reference.text("sha256"),
        "candidate evidence bytes changed",
    )?;
    Ok(bytes)
}

fn indexed_ref(index: &Value, path: &str, digest: &str) -> Value {
    object([
        ("path", index.get(path).clone()),
        ("sha256", index.get(digest).clone()),
    ])
}

fn current_room(source: &Plan<'_>, room: &str, participant: &str) -> Result<Value> {
    if room.is_empty() {
        return Ok(Value::Null);
    }
    require(room_id(room), "invalid candidate review Room")?;
    let raw = source
        .store
        .read(format!(".oms/threads/{room}.jsonl"), MAX_STREAM)?;
    let state = crate::provenance::room_projection(source, room, &raw)?;
    require(
        state.get("closed") == &Value::Bool(false),
        "candidate review Room is closed",
    )?;
    let membership = if participant.is_empty() {
        Value::Null
    } else {
        let member = state
            .get("participants")
            .array()?
            .iter()
            .find(|member| {
                member.text("participant") == participant
                    && member.get("joined") == &Value::Bool(true)
            })
            .ok_or_else(|| error("candidate review Room membership is stale"))?;
        require(
            member.get("seq").int()? > 0,
            "candidate review Room membership lacks its epoch",
        )?;
        object([
            ("participant", string(participant)),
            ("seq", member.get("seq").clone()),
        ])
    };
    Ok(object([("id", string(room)), ("membership", membership)]))
}

/// Apply exact candidate patch bytes on `base` in an isolated index and check
/// the result against the frozen Plan scope and verifier surfaces.
fn checked_tree(
    source: &Plan<'_>,
    task: &Value,
    base: &str,
    patch: &[u8],
) -> Result<(ProductIndex, String)> {
    let command = task.text("verify");
    let git = source.git();
    let owner_namespace = source.state_git().namespace()?;
    require(
        git.namespace()? == owner_namespace,
        "candidate checkout belongs to a different Git repository",
    )?;
    require(
        repository::commit(base)
            && git.text(&["rev-parse", "--verify", &format!("{base}^{{commit}}")])? == base,
        "candidate base must be an available exact commit",
    )?;
    let product = ProductIndex::new(&git)?;
    product.run(&git, &["read-tree", base], None)?;
    product.run(
        &git,
        &["apply", "--cached", "--binary", "--whitespace=nowarn", "-"],
        Some(patch),
    )?;
    let tree = product.run(&git, &["write-tree"], None)?;
    let tree = std::str::from_utf8(trim(&tree)).map_err(error)?.to_owned();
    let tree = tree.as_str();
    require(repository::commit(tree), "candidate result tree is invalid")?;
    let paths = product.run(
        &git,
        &[
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            base,
            "--",
        ],
        None,
    )?;
    let allowed = task.get("allowed_paths").strings()?;
    let forbidden = task.get("forbidden_paths").strings()?;
    for pattern in allowed.iter().chain(&forbidden) {
        oms_contract_markdown::scope::validate_pattern(pattern).map_err(error)?;
    }
    let matches =
        |path, pattern| oms_contract_markdown::scope::matches(path, pattern).unwrap_or(false);
    let allow_verifier_change = matches!(task.get("allow_verifier_change"), Value::Bool(true));
    let verifier_paths = if allow_verifier_change {
        BTreeSet::new()
    } else {
        verifier_paths(command, &source.context.execution_repo)?
    };
    require(!paths.is_empty(), "candidate does not change the base tree")?;
    for raw in paths
        .strip_suffix(&[0])
        .ok_or_else(|| error("invalid candidate path inventory"))?
        .split(|byte| *byte == 0)
    {
        let path = std::str::from_utf8(raw).map_err(error)?;
        require(
            !path.is_empty()
                && !path.chars().any(char::is_control)
                && path.split('/').next().is_some_and(|root| {
                    !root.eq_ignore_ascii_case(".oms") && !root.eq_ignore_ascii_case(".git")
                })
                && !forbidden.iter().any(|pattern| matches(path, pattern))
                && (allowed.is_empty() || allowed.iter().any(|pattern| matches(path, pattern))),
            "candidate patch changes a path outside its Plan scope",
        )?;
        require(
            !verifier_paths.contains(Path::new(path)),
            "verifier-surface-changed: candidate changes a file named by the frozen verifier",
        )?;
    }
    let diff = |options: &[&str]| {
        let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-renames"];
        args.extend_from_slice(options);
        args.extend([base, tree, "--"]);
        product.run(&git, &args, None)
    };
    if !allow_verifier_change {
        let existing = diff(&["--name-only", "-z", "--diff-filter=a"])?;
        require(
            !existing
                .split(|byte| *byte == 0)
                .any(|path| std::str::from_utf8(path).is_ok_and(verifier_surface)),
            "verifier-surface-changed: candidate changes an existing verification surface",
        )?;
    }
    Ok((product, tree.to_owned()))
}

fn derive(source: &Plan<'_>, plan_id: &str, task: &Value, room: Value) -> Result<CandidateBinding> {
    require(
        source.context.canonical() && task.text("state") == "review",
        "candidate requires canonical Plan Review",
    )?;
    let retained = task.get("delegate_result");
    require(
        retained.object().is_ok(),
        "candidate review required: missing retained native delegate review provenance",
    )?;
    let index = source.retained_delegate_index(task, retained)?;
    let issue = index.get("plan_binding");
    DelegateBinding::parse(&json::canonical(issue)?)?;
    let reapply = task.opt(REAPPLY);
    let base = reapply.map_or(index.text("base_sha"), |r| r.text("base_sha"));
    require(
        index.get("schema").is_int(1)
            && index.text("kind") == "delegate"
            && ["event_id", "attempt_id", "operation_id"]
                .iter()
                .all(|key| receipt_id(index.text(key), 160))
            && index.text("task_id") == task.text("id")
            && index.text("provider") == task.text("provider")
            && index.get("model").str().is_ok()
            && index.text("state") == "review"
            && index.get("exit").is_int(0)
            && index.get("verify_exit").is_int(0)
            && index.get("no_change") == &Value::Bool(false)
            && index.text("verification") == "passed"
            && issue.text("plan_id") == plan_id
            && retained.text("plan_id") == plan_id
            && issue.text("task_id") == task.text("id")
            && issue.text("lease_id") == task.text("lease_id")
            && issue.text("lease_id") == task.text("review_lease_id")
            && issue.get("lease_epoch") == task.get("lease_epoch")
            && issue.text("base_sha") == index.text("base_sha"),
        "delegate attempt, Plan, lease or base differs from retained Review",
    )?;
    check_indexed_delegate(&source.store, &index)?;
    let artifact_ref = indexed_ref(&index, "artifact", "artifact_sha256");
    let patch_ref = indexed_ref(&index, "patch", "patch_sha256");
    let live_artifact = read_ref(&source.store, &artifact_ref, MAX_JSON)?;
    let patch = read_ref(&source.store, &patch_ref, MAX_PATCH)?;
    require(
        live_artifact
            == source.retained_delegate_bytes(task, &index, "artifact", "artifact_sha256")?
            && patch == source.retained_delegate_bytes(task, &index, "patch", "patch_sha256")?,
        "live and retained delegate bytes differ",
    )?;
    let command = task.text("verify");
    require(
        !command.trim().is_empty(),
        "candidate requires the frozen Plan verifier",
    )?;

    let git = source.git();
    let owner_namespace = source.state_git().namespace()?;
    let (product, tree) = checked_tree(source, task, base, &patch)?;
    let tree = tree.as_str();
    if let Some(reapply) = reapply {
        let from = reapply.get("reapplied_from");
        require(
            reapply.text("result_tree") == tree
                && reapply.text("patch_sha256") == json::sha(&patch)
                && from.text("index_sha256") == json::hash(&index)?
                && from.text("base_sha") == index.text("base_sha")
                && from.text("lease_id") == task.text("lease_id")
                && from.get("lease_epoch") == task.get("lease_epoch")
                && reapply.get("generation").is_int(1),
            "reapplied candidate differs from its exact retained patch",
        )?;
    }
    let diff = |options: &[&str]| {
        let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-renames"];
        args.extend_from_slice(options);
        args.extend([base, tree, "--"]);
        product.run(&git, &args, None)
    };
    let sizes = diff(&["--numstat", "-z"])?;
    let review_diff = diff(&["--full-index"])?;
    // The native producer and every replay share the release's candidate floor.
    // Advisory review can still use its runtime review-depth configuration.
    let policy = json::parse(include_bytes!("../../../config/review-depth.json"))?;
    let depth = crate::review_depth::classify(&sizes, &review_diff, &policy)?;
    let instruction_change = depth
        .get("paths")
        .strings()?
        .into_iter()
        .any(crate::review_depth::candidate_instruction_path);
    let minimum_seats = if depth.get("spec_stage").truth() || instruction_change {
        2
    } else {
        1
    };
    let contract = object([
        ("allowed_paths", task.get("allowed_paths").clone()),
        ("forbidden_paths", task.get("forbidden_paths").clone()),
        ("verify", string(command)),
    ]);
    let writer_provider = index.get("provider").clone();
    let writer_model = index.get("model").clone();
    let value = object([
        ("state_root", json::os(source.store.repo().as_os_str())),
        ("repository_sha256", string(owner_namespace)),
        ("owner_id", task.get("autopilot_owner_id").clone()),
        ("room", room),
        ("plan_id", string(plan_id)),
        ("task_id", task.get("id").clone()),
        ("task_sha256", string(json::hash(task)?)),
        ("event_id", index.get("event_id").clone()),
        ("index_sha256", string(json::hash(&index)?)),
        ("attempt_id", index.get("attempt_id").clone()),
        ("operation_id", index.get("operation_id").clone()),
        ("lease_id", task.get("lease_id").clone()),
        ("lease_epoch", task.get("lease_epoch").clone()),
        ("review_lease_id", task.get("review_lease_id").clone()),
        ("base_sha", string(base)),
        ("patch", patch_ref),
        ("artifact", artifact_ref),
        ("result_tree", string(tree)),
        ("scope_verifier_sha256", string(json::hash(&contract)?)),
        ("command_sha256", string(json::sha(command))),
        ("writer_provider", writer_provider),
        ("writer_model", writer_model),
    ]);
    let mut value = value;
    if let Some(reapply) = reapply {
        value.set("candidate_generation", reapply.get("generation").clone())?;
        value.set("reapplied_from", reapply.get("reapplied_from").clone())?;
    }
    Ok(CandidateBinding {
        value,
        task: task.clone(),
        patch,
        review_diff,
        minimum_seats,
    })
}

/// Re-derive `expected` on `base` from its exact retained patch bytes. `Err`
/// names why no re-admission is provable; the caller requeues instead.
pub(crate) fn reapply_record(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    base: &str,
) -> Result<std::result::Result<Value, &'static str>> {
    // Only an unreviewed or passing candidate is re-admitted; any other
    // verdict on these exact bytes keeps the ordinary fresh-writer refresh.
    if selected_outcome(source, expected, &source.store.rows(INDEX, false)?)?
        .is_some_and(|(_, checked)| checked.disposition != Disposition::Pass)
    {
        return Ok(Err("reviewed-candidate"));
    }
    // The original verification ran the frozen verifier's files as they were
    // on the old base. Drift touching any of them would make the fresh gate run
    // different verifier bytes, so this holds even with verifier-change consent
    // (which covers only the candidate's own patch). Command words cannot
    // name implicit inputs (`make check` reads `Makefile`), so the shared
    // verification-surface classifier applies too. An unprovable inventory
    // re-admits nothing; the caller's bounded requeue takes over.
    let old_base = expected.value.text("base_sha");
    let inventory = verifier_paths(expected.task.text("verify"), &source.context.execution_repo)
        .and_then(|named| {
            let drift = source.git().run(&[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--name-only",
                "-z",
                old_base,
                base,
                "--",
            ])?;
            Ok((named, drift))
        });
    let (named, drift) = match inventory {
        Ok(inventory) => inventory,
        Err(failure) => {
            return proof_interrupted(source, failure).map(|()| Err("verifier-drift-unproven"));
        }
    };
    if drift.split(|byte| *byte == 0).any(|raw| {
        let path = Path::new(std::ffi::OsStr::from_bytes(raw));
        // A bare `.` names no file; an empty prefix would match every path.
        // A path the classifier cannot read (non-UTF-8) counts as a surface.
        !raw.is_empty()
            && (std::str::from_utf8(raw).ok().is_none_or(verifier_surface)
                || named
                    .iter()
                    .any(|verifier| !verifier.as_os_str().is_empty() && path.starts_with(verifier)))
    }) {
        return Ok(Err("verifier-drift"));
    }
    let tree = match checked_tree(source, &expected.task, base, &expected.patch) {
        Ok((_, tree)) => tree,
        Err(failure) => {
            return proof_interrupted(source, failure).map(|()| Err("reapply-unproven"));
        }
    };
    let old = &expected.value;
    let from = object([
        ("base_sha", old.get("base_sha").clone()),
        ("result_tree", old.get("result_tree").clone()),
        ("event_id", old.get("event_id").clone()),
        ("attempt_id", old.get("attempt_id").clone()),
        ("operation_id", old.get("operation_id").clone()),
        ("index_sha256", old.get("index_sha256").clone()),
        ("task_sha256", old.get("task_sha256").clone()),
        ("lease_id", old.get("lease_id").clone()),
        ("lease_epoch", old.get("lease_epoch").clone()),
        ("patch", old.get("patch").clone()),
    ]);
    Ok(Ok(object([
        ("generation", json::number(1)),
        ("base_sha", string(base)),
        ("result_tree", string(&tree)),
        ("patch_sha256", old.get("patch").get("sha256").clone()),
        ("reapplied_from", from),
    ])))
}

/// A reapply proof cut by cancellation (a child exit 130 or the interrupt
/// flag, which an undeadlined Git proof reports as an ordinary failure) is not
/// domain unprovability: it propagates as 130 so the caller neither requeues
/// nor spends budget. `Ok` means `failure` was a genuine proof failure.
fn proof_interrupted(source: &Plan<'_>, failure: crate::Error) -> Result<()> {
    if failure.code == 130
        || source
            .interrupted
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(crate::Error {
            code: 130,
            message: format!("candidate reapply proof interrupted: {}", failure.message),
        });
    }
    Ok(())
}

pub(crate) fn current_candidate(source: &Plan<'_>, task_id: &str) -> Result<CandidateBinding> {
    let snapshot = source.load()?;
    snapshot.require_contract()?;
    let task = snapshot.task(task_id)?;
    require(
        !cancelled(&snapshot, task)?,
        "candidate contract was cancelled",
    )?;
    require(
        crate::contracts::stale(&snapshot.registry, task)?.is_empty(),
        "candidate Plan contract is stale",
    )?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(error)?
        .as_secs();
    require(
        parse_ts(task.text("updated")).is_some_and(|updated| {
            (0..i128::from(REVIEW_TTL)).contains(&(i128::from(now) - updated))
        }),
        "candidate review lease expired",
    )?;
    require(
        source.context.owner_id.is_empty()
            || source.context.owner_id == task.text("autopilot_owner_id"),
        "candidate Plan owner changed",
    )?;
    let room = current_room(source, &source.context.room_id, &source.context.participant)?;
    derive(source, snapshot.plan.text("plan_id"), task, room)
}

pub fn expected_candidate(source: &Plan<'_>, task: &str) -> Result<CandidateBinding> {
    source.context.parent()?;
    source.locked(false, None, || current_candidate(source, task))
}

/// Reconstruct the expected binding from a trusted acceptance receipt's
/// frozen Plan task and Room lineage. Callers must authenticate that receipt
/// independently. Values from a review outcome or its proof cannot serve here.
pub fn expected_frozen_candidate(
    source: &Plan<'_>,
    plan_id: &str,
    task: &Value,
    room: &Value,
) -> Result<CandidateBinding> {
    require(
        source.stored_plan_id()? == plan_id,
        "frozen candidate belongs to a different canonical Plan",
    )?;
    derive(source, plan_id, task, room.clone())
}

/// Hold the canonical Plan lock for the final source check and publication.
pub fn with_current_candidate<T>(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    publish: impl FnOnce() -> T,
) -> Result<T> {
    source.context.parent()?;
    source.locked(false, None, || {
        let current = current_candidate(source, expected.value.text("task_id"))?;
        same_value(
            &current.value,
            &expected.value,
            "candidate task, lease or source changed",
        )?;
        Ok(publish())
    })
}

fn same_value(actual: &Value, expected: &Value, message: &str) -> Result<()> {
    require(
        json::canonical(actual)? == json::canonical(expected)?,
        message,
    )
}

fn same_snapshot(execution: &Value) -> bool {
    json::hex(execution.text("pre_snapshot_sha256"), 64)
        && execution.get("pre_snapshot_sha256") == execution.get("post_snapshot_sha256")
}

pub fn disposition(
    binding: &CandidateBinding,
    verifier: &Value,
    minimum: usize,
    seats: &[Value],
) -> CheckedCandidateReview {
    let writer = model_family(
        binding.value.text("writer_provider"),
        binding.value.text("writer_model"),
    );
    let mut families = BTreeSet::new();
    let independent = writer.is_some()
        && seats.len() >= minimum
        && seats.iter().all(|seat| {
            let family = model_family(seat.text("provider"), seat.text("model"));
            family.is_some_and(|family| {
                Some(family) != writer && family == seat.text("family") && families.insert(family)
            })
        });
    let executions = seats.iter().map(|seat| seat.get("execution"));
    let (disposition, reason) = if verifier.get("interrupted").truth()
        || verifier.get("exit").is_int(130)
        || executions
            .clone()
            .any(|execution| execution.get("exit").is_int(130))
    {
        (Disposition::Cancelled, "interrupted")
    } else if verifier.get("cleanup_complete") != &Value::Bool(true)
        || executions.clone().any(|execution| {
            execution != &Value::Null && execution.get("cleanup_complete") != &Value::Bool(true)
        })
    {
        (Disposition::Inconclusive, "cleanup-unconfirmed")
    } else if verifier.text("status") == "seat-launch-failed" {
        (Disposition::Inconclusive, "seat-launch-failed")
    } else if verifier.text("status") == "independent-seats-unavailable" {
        (Disposition::Inconclusive, "independent-seats-unavailable")
    } else if !same_snapshot(verifier) {
        (Disposition::Inconclusive, "verifier-mutated-checkout")
    } else if !verifier.get("exit").is_int(0) || verifier.get("complete") != &Value::Bool(true) {
        (Disposition::Inconclusive, "verifier-incomplete")
    } else if executions
        .clone()
        .any(|execution| execution != &Value::Null && !same_snapshot(execution))
    {
        (Disposition::Inconclusive, "seat-mutated-checkout")
    } else if seats.iter().any(|seat| seat.get("launch_failed").truth()) {
        (Disposition::Inconclusive, "seat-launch-failed")
    } else if !independent
        || seats.iter().any(|seat| {
            seat.get("execution") != &Value::Null
                && !matches!(seat.text("family_evidence"), "reported" | "pinned")
        })
    {
        (Disposition::Inconclusive, "independent-seats-unavailable")
    } else if executions.clone().any(|execution| {
        !execution.get("exit").is_int(0)
            || execution.get("complete") != &Value::Bool(true)
            || !matches!(execution.text("verdict"), "pass" | "fail")
    }) {
        (Disposition::Inconclusive, "seat-incomplete")
    } else if executions
        .clone()
        .any(|execution| execution.text("verdict") == "fail")
    {
        (Disposition::BlockingFail, "blocking-verdict")
    } else {
        (Disposition::Pass, "verified-independent-pass")
    };
    CheckedCandidateReview {
        disposition,
        reason,
    }
}

pub fn compatibility_seats(seats: &[Value]) -> Value {
    Value::Array(
        seats
            .iter()
            .filter_map(|seat| {
                let execution = seat.get("execution");
                (execution != &Value::Null).then(|| {
                    object([
                        ("provider", seat.get("provider").clone()),
                        ("model", seat.get("model").clone()),
                        ("family", seat.get("family").clone()),
                        ("verdict", execution.get("verdict").clone()),
                        ("artifact", execution.get("artifact").get("path").clone()),
                        (
                            "artifact_sha256",
                            execution.get("artifact").get("sha256").clone(),
                        ),
                    ])
                })
            })
            .collect(),
    )
}

/// Reopen all evidence from its original owner. A telemetry outcome on its
/// own grants no candidate evidence, even if its compatibility scalars pass.
pub fn validate_candidate_review(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    outcome_row: &Value,
    phase: Phase,
) -> Result<CheckedCandidateReview> {
    let verify = || {
        let current = match phase {
            Phase::BeforeAcceptance => current_candidate(source, expected.value.text("task_id"))?,
            Phase::AcceptedReplay => expected_frozen_candidate(
                source,
                expected.value.text("plan_id"),
                &expected.task,
                expected.value.get("room"),
            )?,
        };
        same_value(
            &current.value,
            &expected.value,
            "candidate task, lease or source changed",
        )?;
        let rows = source.store.rows(INDEX, false)?;
        validate_selected_outcome(source, &current, outcome_row, &rows)
    };
    match phase {
        Phase::BeforeAcceptance => source.locked(false, None, verify),
        Phase::AcceptedReplay => verify(),
    }
}

/// Read the outcome of one already reserved operation with its checked seat manifest.
pub fn checked_operation(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    operation: &str,
    phase: Phase,
) -> Result<(CheckedCandidateReview, Value)> {
    let read = || {
        let rows = source.store.rows(INDEX, false)?;
        let (outcome, checked) = checked_reserved_outcome(source, expected, operation, &rows)?;
        Ok((checked, outcome_proof(&source.store, outcome)?))
    };
    match phase {
        Phase::BeforeAcceptance => with_current_candidate(source, expected, read)?,
        Phase::AcceptedReplay => read(),
    }
}

fn operation_outcome<'a>(rows: &'a [Value], operation: &str) -> Result<&'a Value> {
    let mut outcomes = rows.iter().filter(|row| {
        row.text("kind") == "review-outcome" && row.text("operation_id") == operation
    });
    let outcome = outcomes
        .next()
        .ok_or_else(|| error("reserved candidate review outcome unknown"))?;
    require(
        outcomes.next().is_none(),
        "ambiguous reserved candidate review outcome",
    )?;
    Ok(outcome)
}

fn checked_reserved_outcome<'a>(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    operation: &str,
    rows: &'a [Value],
) -> Result<(&'a Value, CheckedCandidateReview)> {
    let outcome = operation_outcome(rows, operation)?;
    let checked = validate_selected_outcome(source, expected, outcome, rows)?;
    if checked.disposition.complete() {
        let candidate = expected.candidate();
        for other in rows.iter().filter(|row| {
            row.text("kind") == "review-outcome"
                && row.get("event_id") != outcome.get("event_id")
                && row.get("task_id") == expected.evidence().get("task_id")
                && row.get("review").get("candidate") == &candidate
                && (row.get("exit").is_int(0) || row.get("exit").is_int(1))
        }) {
            require(
                outcome_proof(&source.store, other)?.get("binding") != expected.evidence(),
                "ambiguous candidate binding has multiple complete proofs",
            )?;
        }
    }
    Ok((outcome, checked))
}

/// Seal only blocking findings that cite exact source in the reviewed result tree.
pub fn seal_repair_finding(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    operation: &str,
) -> Result<Value> {
    with_current_candidate(source, expected, || {
        let finding = repair_finding(source, expected, operation)?;
        crate::decision::retain_native(&source.store, &finding)
    })?
}

fn repair_finding(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    operation: &str,
) -> Result<Value> {
    let rows = source.store.rows(INDEX, false)?;
    let (outcome, checked) = checked_reserved_outcome(source, expected, operation, &rows)?;
    require(
        checked.disposition == Disposition::BlockingFail,
        "semantic repair requires a complete blocking candidate verdict",
    )?;
    let proof = outcome_proof(&source.store, outcome)?;
    let task = expected.frozen_task();
    let allowed = task.get("allowed_paths").strings()?;
    let forbidden = task.get("forbidden_paths").strings()?;
    let scope =
        oms_contract_markdown::scope::Classifier::new(&allowed, &forbidden).map_err(error)?;
    let mut findings = Vec::new();
    for seat in proof.get("required_seats").array()? {
        let execution = seat.get("execution");
        if execution.text("verdict") != "fail" {
            continue;
        }
        let reference = execution.get("artifact");
        let raw = read_ref(&source.store, reference, MAX_JSON)?;
        let answer = seat_answer(execution, &raw)?;
        let block = answer
            .lines()
            .skip_while(|line| line.trim() != "```findings")
            .skip(1)
            .take_while(|line| line.trim() != "```");
        let before = findings.len();
        for line in block.filter(|line| !line.trim().is_empty()) {
            require(
                findings.len() < 16 && line.len() <= 4096,
                "candidate findings exceed bound",
            )?;
            let entry = json::parse(line.as_bytes())?;
            json::keys(
                &entry,
                &["file", "line", "severity", "summary", "quote"],
                &["rule"],
            )?;
            if entry.text("severity") == "advisory" {
                continue;
            }
            let file = entry.get("file").str()?;
            let quote = entry.get("quote").str()?;
            let summary = entry.get("summary").str()?;
            let line = usize::try_from(entry.get("line").int()?).map_err(error)?;
            require(
                entry.text("severity") == "blocking"
                    && line > 0
                    && !summary.trim().is_empty()
                    && !quote.trim().is_empty()
                    && crate::decision::relative(file).is_ok()
                    && file.split('/').next().is_some_and(|root| {
                        !root.eq_ignore_ascii_case(".oms") && !root.eq_ignore_ascii_case(".git")
                    })
                    && scope.classify(file)
                        == oms_contract_markdown::scope::Classification::Allowed,
                "candidate blocking finding lacks a source anchor in the approved scope",
            )?;
            let tree = expected.evidence().text("result_tree");
            let revision = format!("{tree}:{file}");
            let raw = source.git().run(&["cat-file", "blob", &revision])?;
            require(
                std::str::from_utf8(&raw)
                    .map_err(error)?
                    .lines()
                    .nth(line - 1)
                    == Some(quote),
                "candidate blocking finding quote differs from the reviewed source line",
            )?;
            findings.push(object([
                ("file", string(file)),
                ("line", entry.get("line").clone()),
                ("quote", string(quote)),
                ("summary", string(summary)),
                ("source_sha256", string(json::sha(&raw))),
                ("seat_artifact", reference.clone()),
            ]));
        }
        require(
            findings.len() > before,
            "a blocking candidate seat lacks a source-bound finding",
        )?;
    }
    Ok(object([
        ("schema", json::number(1)),
        ("kind", string("candidate-repair-finding")),
        ("trust", string("untrusted")),
        ("operation_id", string(operation)),
        ("candidate", expected.candidate()),
        ("outcome_event_id", outcome.get("event_id").clone()),
        ("proof", outcome.get("review").get("proof").clone()),
        ("findings", Value::Array(findings)),
    ]))
}

pub fn check_repair_finding(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    raw: &[u8],
) -> Result<()> {
    check_frozen_repair_finding(source, expected, raw)?;
    require(
        source.git().text(&["rev-parse", "HEAD"])? == expected.evidence().text("base_sha"),
        "candidate repair base moved",
    )
}

/// Verify the sealed source-bound finding without requiring its base to be current.
pub fn check_frozen_repair_finding(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    raw: &[u8],
) -> Result<()> {
    let packet = json::parse(raw)?;
    let finding = repair_finding(source, expected, packet.text("operation_id"))?;
    require(
        json::canonical(&finding)? == raw,
        "sealed candidate repair finding changed",
    )
}

fn seat_answer<'a>(execution: &Value, raw: &'a [u8]) -> Result<&'a str> {
    let start = usize::try_from(execution.get("output_start").int()?).map_err(error)?;
    let count = usize::try_from(execution.get("output_bytes").int()?).map_err(error)?;
    raw.get(start..start.saturating_add(count))
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .ok_or_else(|| error("candidate review artifact lacks its exact answer"))
}

/// Select the current passing proof and freeze its Plan input for replay.
pub fn review_gate(source: &Plan<'_>, task_id: &str, candidate: &Value) -> Result<Value> {
    source.locked(false, None, || {
        let delegate_event = candidate.text("event_id");
        let rows = source.store.rows(INDEX, false)?;
        require(
            rows.iter().any(|row| {
                row.text("kind") == "review-outcome"
                    && row.text("task_id") == task_id
                    && row.get("review").get("candidate").text("event_id") == delegate_event
                    && row.get("review").get("proof").object().is_ok()
            }),
            "candidate outcome lacks an immutable proof reference",
        )?;
        let expected = current_candidate(source, task_id)?;
        require(
            expected.evidence().text("index_sha256") == json::hash(candidate)?,
            "selected candidate index differs from the retained Review",
        )?;
        let (row, checked) = selected_outcome(source, &expected, &rows)?.ok_or_else(|| {
            error("candidate lacks a passing review gate with an immutable proof reference")
        })?;
        passing_gate(&expected, delegate_event, row, &checked)
    })
}

fn outcome_proof(store: &Store, outcome: &Value) -> Result<Value> {
    let reference = outcome.get("review").get("proof");
    require(
        reference.text("path") == format!("{PROOF_DIRECTORY}/{}.json", reference.text("sha256")),
        "candidate outcome lacks an immutable proof reference",
    )?;
    json::parse(&read_ref(store, reference, MAX_JSON)?)
}

fn selected_outcome<'a>(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    rows: &'a [Value],
) -> Result<Option<(&'a Value, CheckedCandidateReview)>> {
    let candidate = expected.candidate();
    let mut latest = None;
    let mut complete: Option<(&Value, CheckedCandidateReview)> = None;
    for row in rows.iter().rev().filter(|row| {
        row.text("kind") == "review-outcome"
            && row.get("task_id") == expected.evidence().get("task_id")
            && row.get("review").get("candidate").get("event_id") == candidate.get("event_id")
    }) {
        let review = row.get("review");
        if review.get("proof").object().is_err() && review.get("candidate") != &candidate {
            continue;
        }
        let proof = outcome_proof(&source.store, row)?;
        let bound = proof.get("binding");
        let current = expected.evidence();
        if [
            "plan_id",
            "task_id",
            "task_sha256",
            "event_id",
            "base_sha",
            "result_tree",
            "command_sha256",
        ]
        .iter()
        .any(|key| bound.get(key) != current.get(key))
            || bound.get("patch").get("sha256") != current.get("patch").get("sha256")
        {
            continue;
        }
        let checked = validate_proof(source, expected, row, &proof, rows)?;
        if checked.disposition.complete() {
            if let Some((_, newest)) = &complete {
                require(
                    newest.disposition != Disposition::Pass
                        || checked.disposition != Disposition::BlockingFail,
                    "candidate later Pass conflicts with an earlier BlockingFail",
                )?;
            } else {
                complete = Some((row, checked));
            }
        } else if latest.is_none() {
            latest = Some((row, checked));
        }
    }
    Ok(complete.or(latest))
}

fn validate_selected_outcome(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    outcome: &Value,
    rows: &[Value],
) -> Result<CheckedCandidateReview> {
    let (row, checked) = selected_outcome(source, expected, rows)?
        .ok_or_else(|| error("candidate outcome lacks an immutable proof for its binding"))?;
    same_value(
        outcome,
        row,
        "candidate outcome is not the latest complete outcome for its binding",
    )?;
    Ok(checked)
}

pub fn require_unreviewed(source: &Plan<'_>, expected: &CandidateBinding) -> Result<()> {
    with_current_candidate(source, expected, || {
        require_unreviewed_rows(source, expected, &source.store.rows(INDEX, false)?)
    })?
}

/// The autonomy controller may only create a first reservation for an event
/// whose native review outcome has never been indexed.
pub fn require_no_review_outcome(source: &Plan<'_>, expected: &CandidateBinding) -> Result<()> {
    with_current_candidate(source, expected, || {
        require_no_frozen_review_outcome(source, expected)
    })?
}

/// Check an authenticated frozen closure after its task has left review.
pub fn require_no_frozen_review_outcome(
    source: &Plan<'_>,
    expected: &CandidateBinding,
) -> Result<()> {
    require(
        !source.store.rows(INDEX, false)?.iter().any(|row| {
            let candidate = row.get("review").get("candidate");
            row.text("kind") == "review-outcome"
                && candidate.get("event_id") == expected.evidence().get("event_id")
                && (expected.evidence().opt("candidate_generation").is_none()
                    || candidate.get("base") == expected.evidence().get("base_sha"))
        }),
        "indexed candidate review outcome lacks its exact owner reservation",
    )
}

fn require_unreviewed_rows(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    rows: &[Value],
) -> Result<()> {
    require(
        !selected_outcome(source, expected, rows)?
            .is_some_and(|(_, checked)| checked.disposition.complete()),
        "candidate-already-reviewed: candidate binding already has a complete proof",
    )
}

fn passing_gate(
    expected: &CandidateBinding,
    delegate_event: &str,
    outcome: &Value,
    checked: &CheckedCandidateReview,
) -> Result<Value> {
    require(
        expected.evidence().text("event_id") == delegate_event
            && checked.disposition == Disposition::Pass,
        "candidate lacks a passing review gate for its delegate event",
    )?;
    let review = outcome.get("review");
    let reference = review.get("proof");
    Ok(object([
        ("event_id", outcome.get("event_id").clone()),
        (
            "patch_sha256",
            expected.candidate().get("patch_sha256").clone(),
        ),
        ("exit", outcome.get("exit").clone()),
        ("gate_verify_exit", review.get("gate_verify_exit").clone()),
        (
            "seat_verdicts",
            Value::Array(
                review
                    .get("seats")
                    .array()?
                    .iter()
                    .map(|seat| seat.get("verdict").clone())
                    .collect(),
            ),
        ),
        (
            "proof",
            object([
                ("path", reference.get("path").clone()),
                ("sha256", reference.get("sha256").clone()),
                ("event_id", outcome.get("event_id").clone()),
                ("disposition", string(checked.disposition.name())),
            ]),
        ),
        ("frozen_task", expected.frozen_task().clone()),
        ("room", expected.evidence().get("room").clone()),
    ]))
}

fn acceptance(gate: &Value) -> Result<Value> {
    let proof = gate.get("proof");
    Ok(object([
        (
            "input_task_sha256",
            string(json::hash(gate.get("frozen_task"))?),
        ),
        ("outcome_event_id", gate.get("event_id").clone()),
        (
            "proof",
            object([
                ("path", proof.get("path").clone()),
                ("sha256", proof.get("sha256").clone()),
            ]),
        ),
        ("disposition", proof.get("disposition").clone()),
        ("frozen_task", gate.get("frozen_task").clone()),
        ("room", gate.get("room").clone()),
    ]))
}

pub(crate) fn record_acceptance(task: &mut Value, gate: &Value) -> Result<()> {
    if required(task)? {
        task.set(ACCEPTANCE, acceptance(gate)?)?;
    }
    Ok(())
}

fn completion_digest(plan_id: &str, task: &Value) -> Result<String> {
    json::hash(&object([
        ("plan_id", string(plan_id)),
        ("done_receipt_sha256", string(json::receipt_digest(task)?)),
    ]))
}

/// Seal the exact proof and landing fields after Finish has replayed them.
pub(crate) fn record_completion(plan_id: &str, task: &mut Value) -> Result<()> {
    task.set(COMPLETION_SHA256, string(completion_digest(plan_id, task)?))
}

pub(crate) fn completion_verified(source: &Plan<'_>, plan_id: &str, task: &Value) -> Result<bool> {
    let stamp = task.text(COMPLETION_SHA256);
    if !source.context.canonical()
        || !json::hex(stamp, 64)
        || stamp != completion_digest(plan_id, task)?
    {
        return Ok(false);
    }
    let proof = task.get(ACCEPTANCE).get("proof");
    let path = proof.text("path");
    let digest = proof.text("sha256");
    if !std::path::Path::new(path).starts_with(PROOF_DIRECTORY)
        || crate::decision::relative(path).is_err()
        || !json::hex(digest, 64)
    {
        return Ok(false);
    }
    let bytes = source
        .store
        .optional(path, MAX_JSON)
        .map_err(|err| crate::Error {
            code: err.code,
            message: format!(
                "cannot read candidate review completion proof for task {}: {err}",
                task.text("id")
            ),
        })?;
    Ok(bytes.is_some_and(|bytes| !bytes.is_empty() && json::sha(bytes) == digest))
}

/// Read-only discovery projection of a task's retained candidate review gate.
/// Only a done task that passed the snapshot's own completion check carries
/// `exact-gate-proof`; every other recorded acceptance stays unverified. The
/// projection grants nothing and is `None` for tasks without the requirement.
pub fn gate_projection(snapshot: &crate::Snapshot, task: &Value) -> Result<Option<Value>> {
    if !required(task)? {
        return Ok(None);
    }
    let accepted = task.opt(ACCEPTANCE);
    let basis = match accepted {
        None => "no-recorded-acceptance",
        Some(_) if task.text("state") != "done" => "accepted-not-completed",
        Some(_) if snapshot.verified_done(task) => "exact-gate-proof",
        Some(_) => "completion-unverified",
    };
    let field = |name: &str| accepted.map_or(Value::Null, |a| a.get(name).clone());
    let proof = |name: &str| accepted.map_or(Value::Null, |a| a.get("proof").get(name).clone());
    Ok(Some(object([
        ("task_id", string(task.text("id"))),
        ("state", string(task.text("state"))),
        ("basis", string(basis)),
        ("disposition", field("disposition")),
        ("outcome_event_id", field("outcome_event_id")),
        ("proof_path", proof("path")),
        ("proof_sha256", proof("sha256")),
    ])))
}

/// Select the latest complete proof against R0 while the Plan writer lock is held.
pub(crate) fn prepare_landing(
    source: &Plan<'_>,
    plan_id: &str,
    task: &mut Value,
    base: &str,
    patch_sha256: &str,
) -> Result<()> {
    if !required(task)? {
        return Ok(());
    }
    let expected = if task.opt(ACCEPTANCE).is_some() {
        replay_acceptance(source, plan_id, task)?
    } else {
        let expected = current_candidate(source, task.text("id"))?;
        same_value(
            task,
            expected.frozen_task(),
            "candidate review input task changed",
        )?;
        let rows = source.store.rows(INDEX, false)?;
        let (row, checked) = selected_outcome(source, &expected, &rows)?.ok_or_else(|| {
            error("candidate review required: current candidate has no passing proof")
        })?;
        record_acceptance(
            task,
            &passing_gate(&expected, expected.value.text("event_id"), row, &checked)?,
        )?;
        expected
    };
    require(
        expected.value.text("base_sha") == base
            && expected.value.get("patch").text("sha256") == patch_sha256,
        "candidate review required: landing base or patch differs from the accepted candidate",
    )
}

pub(crate) fn replay_acceptance(
    source: &Plan<'_>,
    plan_id: &str,
    task: &Value,
) -> Result<CandidateBinding> {
    let receipt = task.get(ACCEPTANCE);
    let frozen = receipt.get("frozen_task");
    require(
        receipt.text("disposition") == "pass"
            && receipt.text("input_task_sha256") == json::hash(frozen)?
            && required(frozen)?
            && task.opt("completion_kind").is_none()
            && task.opt("completion_receipt").is_none(),
        "candidate review required: missing or invalid accepted proof",
    )?;
    // These fields are owned by the landing transitions. The replacement
    // patch path is checked by digest below. Everything else still equals R0.
    let mut current = task.clone();
    for field in [
        ACCEPTANCE,
        COMPLETION_SHA256,
        "panel_accept",
        "landing_review_sha256",
        "state",
        "updated",
        "patch",
        "history",
        "pr",
        "landing",
    ] {
        if let Some(value) = frozen.opt(field) {
            current.set(field, value.clone())?;
        } else {
            current.remove(field);
        }
    }
    same_value(
        &current,
        frozen,
        "accepted candidate task or contract changed",
    )?;
    let expected = derive(source, plan_id, frozen, receipt.get("room").clone())?;
    let rows = source.store.rows(INDEX, false)?;
    let row = find_outcome(receipt.text("outcome_event_id"), &rows)?;
    let checked = validate_candidate_review(source, &expected, row, Phase::AcceptedReplay)?;
    let gate = passing_gate(&expected, expected.value.text("event_id"), row, &checked)?;
    same_value(
        receipt,
        &acceptance(&gate)?,
        "accepted candidate proof reference changed",
    )?;
    if let Some(record) = task.opt("panel_accept") {
        same_value(
            record.get("review_gate"),
            &gate,
            "Panel acceptance differs from the canonical candidate proof",
        )?;
    }
    require(
        json::sha(source.evidence_read(task.text("patch"), MAX_PATCH)?)
            == expected.value.get("patch").text("sha256"),
        "landing patch differs from the accepted candidate",
    )?;
    Ok(expected)
}

pub(crate) fn check_commit(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    commit: &str,
) -> Result<()> {
    require(
        repository::commit(commit),
        "candidate landing requires a full commit SHA",
    )?;
    let git = source.git();
    let parents = git.text(&["rev-list", "--parents", "-n", "1", commit])?;
    require(
        parents
            .split_ascii_whitespace()
            .eq([commit, expected.value.text("base_sha")])
            && git.text(&["rev-parse", &format!("{commit}^{{tree}}")])?
                == expected.value.text("result_tree"),
        "landed commit differs from the accepted candidate base or tree",
    )
}

pub(crate) fn check_applied(source: &Plan<'_>, expected: &CandidateBinding) -> Result<()> {
    let git = source.git();
    let base = expected.value.text("base_sha");
    require(
        git.text(&["rev-parse", "HEAD"])? == base,
        "candidate landing base changed before finish",
    )?;
    let index = ProductIndex::new(&git)?;
    index.run(&git, &["read-tree", base], None)?;
    index.run(&git, &["add", "-A", "--", "."], None)?;
    let actual = index.run(&git, &["write-tree"], None)?;
    require(
        trim(&actual) == expected.value.text("result_tree").as_bytes(),
        "applied tree differs from the accepted candidate",
    )
}

/// Replay the proof pinned by an authenticated acceptance record.
pub(crate) fn replay_gate(
    source: &Plan<'_>,
    plan_id: &str,
    task: &Value,
    candidate: &Value,
    gate: &Value,
    rows: &[Value],
) -> Result<()> {
    require(
        gate.get("proof").object().is_ok(),
        "accepted candidate lacks a pinned review proof",
    )?;
    let frozen = gate.get("frozen_task");
    require(
        [
            "id",
            "lease_id",
            "lease_epoch",
            "review_lease_id",
            "provider",
            "claimed_by_participant",
            "autopilot_owner_id",
            "verify",
            "allowed_paths",
            "forbidden_paths",
            "allow_verifier_change",
            REQUIREMENT,
        ]
        .iter()
        .all(|field| frozen.get(field) == task.get(field)),
        "accepted candidate frozen task differs from the current lease or contract",
    )?;
    let expected = expected_frozen_candidate(source, plan_id, frozen, gate.get("room"))?;
    let row = pinned_outcome(gate, rows)?;
    let checked = validate_candidate_review(source, &expected, row, Phase::AcceptedReplay)?;
    require(
        expected.evidence().text("index_sha256") == json::hash(candidate)?,
        "accepted candidate index differs from the frozen review",
    )?;
    same_value(
        gate,
        &passing_gate(&expected, candidate.text("event_id"), row, &checked)?,
        "accepted candidate proof reference changed",
    )
}

fn pinned_outcome<'a>(gate: &Value, rows: &'a [Value]) -> Result<&'a Value> {
    find_outcome(gate.text("event_id"), rows)
}

fn find_outcome<'a>(event: &str, rows: &'a [Value]) -> Result<&'a Value> {
    require(
        receipt_id(event, 160),
        "accepted candidate lacks a pinned review outcome",
    )?;
    rows.iter()
        .find(|row| row.text("event_id") == event)
        .ok_or_else(|| error("accepted candidate review outcome is missing"))
}

/// The canonical Plan writer already holds its lock and the Room/lifecycle
/// guards when repeating the live proof check immediately before recording.
pub(crate) fn verify_current_gate(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    gate: &Value,
) -> Result<()> {
    let rows = source.store.rows(INDEX, false)?;
    let row = pinned_outcome(gate, &rows)?;
    let checked = validate_selected_outcome(source, expected, row, &rows)?;
    same_value(
        gate,
        &passing_gate(
            expected,
            expected.evidence().text("event_id"),
            row,
            &checked,
        )?,
        "current candidate proof reference changed",
    )
}

/// Producer preflight while the owner is publishing the two final index rows.
pub fn check_candidate_publication(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    indexed: &[u8],
    verifier: &Value,
    outcome: &Value,
) -> Result<()> {
    let mut rows = crate::storage::rows(indexed)?;
    require_unreviewed_rows(source, expected, &rows)?;
    rows.extend([verifier.clone(), outcome.clone()]);
    let proof = outcome_proof(&source.store, outcome)?;
    validate_proof(source, expected, outcome, &proof, &rows).map(|_| ())
}

fn check_execution(execution: &Value) -> Result<()> {
    require(
        (0..=255).contains(&execution.get("exit").int()?)
            && matches!(execution.get("complete"), Value::Bool(_))
            && matches!(execution.get("cleanup_complete"), Value::Bool(_))
            && json::hex(execution.text("pre_snapshot_sha256"), 64)
            && (execution.get("post_snapshot_sha256") == &Value::Null
                || json::hex(execution.text("post_snapshot_sha256"), 64)),
        "invalid candidate execution evidence",
    )
}

fn validate_proof(
    source: &Plan<'_>,
    expected: &CandidateBinding,
    outcome: &Value,
    proof: &Value,
    rows: &[Value],
) -> Result<CheckedCandidateReview> {
    let binding = expected.evidence();
    let mut matching = rows
        .iter()
        .filter(|row| row.get("event_id") == binding.get("event_id"));
    require(
        matching.next().map(json::hash).transpose()?.as_deref()
            == Some(binding.text("index_sha256"))
            && matching.next().is_none(),
        "indexed candidate changed while checking the review outcome",
    )?;
    let mut matching = rows
        .iter()
        .filter(|row| row.get("event_id") == outcome.get("event_id"));
    require(
        outcome.get("schema").is_int(1)
            && outcome.text("kind") == "review-outcome"
            && receipt_id(outcome.text("event_id"), 160)
            && outcome.get("task_id") == expected.value.get("task_id")
            && matching
                .next()
                .is_some_and(|row| same_value(row, outcome, "outcome differs from index").is_ok())
            && matching.next().is_none(),
        "candidate outcome is missing, altered or ambiguous",
    )?;
    let review = outcome.get("review");
    same_value(
        review.get("candidate"),
        &expected.candidate(),
        "candidate outcome selects different evidence",
    )?;
    json::keys(
        proof,
        &[
            "schema",
            "kind",
            "outcome_event_id",
            "run",
            "binding",
            "verifier",
            "minimum_seats",
            "required_seats",
            "disposition",
        ],
        &[],
    )?;
    require(
        proof.get("schema").is_int(1)
            && proof.text("kind") == "candidate-review-proof"
            && proof.get("outcome_event_id") == outcome.get("event_id")
            && receipt_id(proof.text("run"), 160)
            && proof.get("run") == outcome.get("operation_id"),
        "candidate proof belongs to another run or outcome",
    )?;
    same_value(
        proof.get("binding"),
        expected.evidence(),
        "candidate proof binding mismatch",
    )?;
    let verifier = proof.get("verifier");
    json::keys(
        verifier,
        &[
            "command_sha256",
            "exit",
            "complete",
            "pre_snapshot_sha256",
            "post_snapshot_sha256",
            "artifact",
            "cleanup_complete",
            "status",
            "interrupted",
        ],
        &[],
    )?;
    require(
        verifier.get("command_sha256") == expected.value.get("command_sha256"),
        "candidate verifier contract mismatch",
    )?;
    check_execution(verifier)?;
    require(
        matches!(
            verifier.text("status"),
            "started" | "seat-launch-failed" | "independent-seats-unavailable"
        ) && matches!(verifier.get("interrupted"), Value::Bool(_)),
        "candidate verifier start or interruption status is missing",
    )?;
    let verify_artifact = read_ref(&source.store, verifier.get("artifact"), MAX_JSON)?;
    let report = json::parse(&verify_artifact)?;
    for field in [
        "command_sha256",
        "exit",
        "complete",
        "pre_snapshot_sha256",
        "post_snapshot_sha256",
        "cleanup_complete",
        "status",
        "interrupted",
    ] {
        same_value(
            report.get(field),
            verifier.get(field),
            "candidate verifier report mismatch",
        )?;
    }
    require(
        report.get("run") == proof.get("run")
            && report.get("event_id") == expected.value.get("event_id"),
        "candidate verifier report belongs to another run",
    )?;
    let mut verify_rows = rows
        .iter()
        .filter(|row| row.text("kind") == "review-verify" && row.get("run") == proof.get("run"));
    require(
        verify_rows.next().is_some_and(|row| {
            row.get("artifact") == verifier.get("artifact").get("path")
                && row.get("artifact_sha256") == verifier.get("artifact").get("sha256")
                && row.get("exit") == verifier.get("exit")
                && row.get("status") == verifier.get("status")
        }) && verify_rows.next().is_none(),
        "candidate verifier index mismatch",
    )?;

    let minimum = expected.minimum_seats();
    require(
        proof.get("minimum_seats").is_int(minimum as i128),
        "candidate review seat minimum differs from the candidate diff",
    )?;
    let seats = proof.get("required_seats").array()?;
    require(
        verifier.text("status") == "started"
            || seats.is_empty()
                && verifier.get("exit").is_int(2)
                && verifier.get("complete") == &Value::Bool(false),
        "candidate proof records execution after a skipped verifier",
    )?;
    let seat_manifest = object([
        ("minimum_seats", proof.get("minimum_seats").clone()),
        ("required_seats", proof.get("required_seats").clone()),
    ]);
    require(
        report.text("seat_manifest_sha256") == json::hash(&seat_manifest)?,
        "candidate verifier artifact does not bind the required seat manifest",
    )?;
    let mut artifacts = BTreeSet::new();
    for seat in seats {
        json::keys(
            seat,
            &[
                "provider",
                "model",
                "family",
                "account",
                "execution",
                "launch_failed",
                "family_evidence",
            ],
            &[],
        )?;
        for key in ["provider", "model", "family", "account"] {
            seat.get(key).str()?;
        }
        require(
            matches!(seat.get("launch_failed"), Value::Bool(_))
                && (seat.get("family_evidence") == &Value::Null
                    || matches!(seat.text("family_evidence"), "reported" | "pinned")),
            "invalid candidate seat launch or served family evidence",
        )?;
        let execution = seat.get("execution");
        if execution == &Value::Null {
            require(
                seat.get("family_evidence") == &Value::Null,
                "unexecuted candidate seat has served family evidence",
            )?;
            continue;
        }
        json::keys(
            execution,
            &[
                "exit",
                "complete",
                "cleanup_complete",
                "pre_snapshot_sha256",
                "post_snapshot_sha256",
                "verdict",
                "quality",
                "artifact",
                "output_start",
                "output_bytes",
            ],
            &[],
        )?;
        check_execution(execution)?;
        require(
            execution.get("pre_snapshot_sha256") == verifier.get("pre_snapshot_sha256"),
            "candidate seat started from a different checkout snapshot",
        )?;
        let reference = execution.get("artifact");
        let raw = read_ref(&source.store, reference, MAX_JSON)?;
        require(
            artifacts.insert(reference.text("path")),
            "candidate proof repeats a seat artifact",
        )?;
        let mut seat_rows = rows.iter().filter(|row| {
            row.text("kind") == "review" && row.get("artifact") == reference.get("path")
        });
        require(
            seat_rows.next().is_some_and(|row| {
                row.get("run") == proof.get("run")
                    && row.get("provider") == seat.get("provider")
                    && row.get("model") == seat.get("model")
                    && row.get("account") == seat.get("account")
                    && row.get("artifact_sha256") == reference.get("sha256")
                    && row.get("exit") == execution.get("exit")
                    && row.get("complete") == execution.get("complete")
                    && row.get("quality") == execution.get("quality")
                    && row.get("launch_failed") == seat.get("launch_failed")
                    && row.opt("family_evidence") == seat.opt("family_evidence")
                    && row.get("output_start") == execution.get("output_start")
                    && row.get("output_bytes") == execution.get("output_bytes")
            }) && seat_rows.next().is_none(),
            "candidate review seat index mismatch",
        )?;
        let answer = seat_answer(execution, &raw)?;
        let verdict = if execution.get("exit").is_int(0)
            && execution.get("complete") == &Value::Bool(true)
            && execution.text("quality") == "ok"
        {
            terminal_verdict(answer).unwrap_or("unavailable")
        } else {
            "unavailable"
        };
        require(
            execution.text("verdict") == verdict,
            "candidate seat verdict does not match its terminal answer",
        )?;
    }

    let checked = disposition(expected, verifier, minimum, seats);
    same_value(
        proof.get("disposition"),
        &checked.evidence(),
        "candidate proof disposition mismatch",
    )?;
    same_value(
        review.get("seats"),
        &compatibility_seats(seats),
        "candidate outcome seats differ from proof",
    )?;
    require(
        review.get("gate_verify_exit") == verifier.get("exit")
            && review
                .get("overall")
                .is_int(checked.disposition.exit() as i128)
            && outcome
                .get("exit")
                .is_int(checked.disposition.exit() as i128),
        "candidate outcome result differs from proof",
    )?;
    Ok(checked)
}
