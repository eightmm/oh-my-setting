//! Candidate evidence shared by the Peer producer and Plan consumers.
use crate::engine::{REVIEW_TTL, check_indexed_delegate, parse_ts, receipt_id, room_id};
use crate::json::{self, Value, object, string};
use crate::repository::{self, ProductIndex, trim};
use crate::storage::{MAX_JSON, MAX_PATCH, MAX_STREAM, Store};
use crate::{DelegateBinding, Plan, Result, error, require};
use std::collections::BTreeSet;

pub const PROOF_DIRECTORY: &str = ".oms/artifacts/candidate-review-proofs-v1";
const INDEX: &str = ".oms/artifacts/index.jsonl";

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
}

impl CandidateBinding {
    pub fn evidence(&self) -> &Value {
        &self.value
    }

    pub fn patch(&self) -> &[u8] {
        &self.patch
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
        return match provider {
            "codex" => Some("openai"),
            "claude" => Some("anthropic"),
            "antigravity" => Some("google"),
            _ => None,
        };
    }
    if model.starts_with("gpt-")
        || model.starts_with("gpt ")
        || ["o1", "o3", "o4"]
            .iter()
            .any(|prefix| model.starts_with(prefix))
    {
        Some("openai")
    } else if model.starts_with("claude-")
        || model.starts_with("claude ")
        || provider == "claude" && matches!(model, "opus" | "sonnet" | "fable" | "haiku")
    {
        Some("anthropic")
    } else if model.starts_with("gemini-")
        || model.starts_with("gemini ")
        || provider == "antigravity" && model.starts_with("orchestrator")
    {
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

fn derive(source: &Plan<'_>, plan_id: &str, task: &Value, room: Value) -> Result<CandidateBinding> {
    require(
        source.context.canonical() && task.text("state") == "review",
        "candidate requires canonical Plan Review",
    )?;
    let retained = task.get("delegate_result");
    let index = source.retained_delegate_index(task, retained)?;
    let issue = index.get("plan_binding");
    DelegateBinding::parse(&json::canonical(issue)?)?;
    let base = index.text("base_sha");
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
            && issue.text("base_sha") == base,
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
        Some(&patch),
    )?;
    let tree = product.run(&git, &["write-tree"], None)?;
    let tree = std::str::from_utf8(trim(&tree)).map_err(error)?;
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
    }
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
    Ok(CandidateBinding {
        value,
        task: task.clone(),
        patch,
    })
}

pub(crate) fn current_candidate(source: &Plan<'_>, task_id: &str) -> Result<CandidateBinding> {
    let snapshot = source.load()?;
    snapshot.require_contract()?;
    let task = snapshot.task(task_id)?;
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
        source.load()?.plan.text("plan_id") == plan_id,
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
    let (disposition, reason) = if verifier.get("exit").is_int(130)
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
    } else if !same_snapshot(verifier) {
        (Disposition::Inconclusive, "verifier-mutated-checkout")
    } else if !verifier.get("exit").is_int(0) || verifier.get("complete") != &Value::Bool(true) {
        (Disposition::Inconclusive, "verifier-incomplete")
    } else if !independent {
        (Disposition::Inconclusive, "independent-seats-unavailable")
    } else if executions
        .clone()
        .any(|execution| execution != &Value::Null && !same_snapshot(execution))
    {
        (Disposition::Inconclusive, "seat-mutated-checkout")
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
        validate_proof(source, &current, outcome_row, &rows)
    };
    match phase {
        Phase::BeforeAcceptance => source.locked(false, None, verify),
        Phase::AcceptedReplay => verify(),
    }
}

/// Select a passing outcome for the exact retained delegate. Once saved, the
/// gate pins the outcome and its frozen Plan input, regardless of later reviews.
pub fn review_gate(
    source: &Plan<'_>,
    task_id: &str,
    candidate: &Value,
    rows: &[Value],
) -> Result<Value> {
    let delegate_event = candidate.text("event_id");
    let row = rows
        .iter()
        .rev()
        .find(|row| {
            row.text("kind") == "review-outcome"
                && row.text("task_id") == task_id
                && row.get("review").get("candidate").text("event_id") == delegate_event
        })
        .ok_or_else(|| error("candidate lacks a passing review gate for its delegate event"))?;
    require(
        row.get("review").get("proof").object().is_ok(),
        "candidate outcome lacks an immutable proof reference",
    )?;
    let expected = expected_candidate(source, task_id)?;
    require(
        expected.evidence().text("index_sha256") == json::hash(candidate)?,
        "selected candidate index differs from the retained Review",
    )?;
    let checked = validate_candidate_review(source, &expected, row, Phase::BeforeAcceptance)?;
    passing_gate(&expected, delegate_event, row, &checked)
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
    let event = gate.text("event_id");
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
    let checked = validate_proof(source, expected, row, &rows)?;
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
    rows.extend([verifier.clone(), outcome.clone()]);
    validate_proof(source, expected, outcome, &rows).map(|_| ())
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
    let reference = review.get("proof");
    require(
        reference.text("path") == format!("{PROOF_DIRECTORY}/{}.json", reference.text("sha256")),
        "candidate outcome lacks an immutable proof reference",
    )?;
    let raw = read_ref(&source.store, reference, MAX_JSON)?;
    let proof = json::parse(&raw)?;
    json::keys(
        &proof,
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
        ],
        &[],
    )?;
    require(
        verifier.get("command_sha256") == expected.value.get("command_sha256"),
        "candidate verifier contract mismatch",
    )?;
    check_execution(verifier)?;
    let verify_artifact = read_ref(&source.store, verifier.get("artifact"), MAX_JSON)?;
    let report = json::parse(&verify_artifact)?;
    for field in [
        "command_sha256",
        "exit",
        "complete",
        "pre_snapshot_sha256",
        "post_snapshot_sha256",
        "cleanup_complete",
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
        }) && verify_rows.next().is_none(),
        "candidate verifier index mismatch",
    )?;

    let minimum = match proof.get("minimum_seats").int()? {
        1 => 1,
        2 => 2,
        _ => return Err(error("invalid candidate review seat minimum")),
    };
    let seats = proof.get("required_seats").array()?;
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
            &["provider", "model", "family", "account", "execution"],
            &[],
        )?;
        for key in ["provider", "model", "family", "account"] {
            seat.get(key).str()?;
        }
        let execution = seat.get("execution");
        if execution == &Value::Null {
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
                    && row.get("output_start") == execution.get("output_start")
                    && row.get("output_bytes") == execution.get("output_bytes")
            }) && seat_rows.next().is_none(),
            "candidate review seat index mismatch",
        )?;
        let start = usize::try_from(execution.get("output_start").int()?).map_err(error)?;
        let count = usize::try_from(execution.get("output_bytes").int()?).map_err(error)?;
        let answer = raw
            .get(start..start.saturating_add(count))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| error("candidate review artifact lacks its exact answer"))?;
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
