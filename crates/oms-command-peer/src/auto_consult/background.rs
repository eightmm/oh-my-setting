//! An optional outbox on the existing private checkout grant. Only the transition
//! from queued to claimed can return the brief to a supervised provider process.
use super::*;
use serde_json::{Value, json};
use std::num::NonZeroUsize;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
    // Admission closes at this Unix second. Existing results remain readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_soft_limit: Option<NonZeroUsize>,
    pub timeout_seconds: usize,
    pub max_concurrent: usize,
    pub max_depth: usize,
    cooldown_seconds: usize,
    #[serde(default)]
    pub committed_only: bool,
    #[serde(default)]
    pub allow_api: bool,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            expires_at: None,
            session_soft_limit: None,
            timeout_seconds: 90,
            max_concurrent: 1,
            max_depth: 2,
            cooldown_seconds: 600,
            committed_only: false,
            allow_api: false,
        }
    }
}
impl Limits {
    pub(super) fn expired(self) -> bool {
        self.expires_at
            .is_some_and(|deadline| crate::seconds() >= deadline)
    }
    pub(super) fn dispatch(self, args: &mut Args) {
        args.set_value("print-timeout", format!("{}s", self.timeout_seconds));
        if let Some(end) = self.expires_at {
            args.set_value("_consult-expires-at", end.to_string());
        }
    }
    pub fn overrides(self, args: &Args) -> Result<Self> {
        Ok(Self {
            expires_at: if args.has("expires-at") {
                Some(
                    chrono::DateTime::parse_from_rfc3339(args.required("expires-at")?)
                        .ok()
                        .and_then(|date| u64::try_from(date.timestamp()).ok())
                        .filter(|seconds| *seconds > crate::seconds())
                        .ok_or_else(|| {
                            Error::new(2, "--expires-at requires a future RFC3339 timestamp")
                        })?,
                )
            } else {
                None
            },
            committed_only: args.has("committed-only"),
            allow_api: args.has("allow-api"),
            session_soft_limit: NonZeroUsize::new(args.limit(
                "session-soft-limit",
                self.session_soft_limit.map_or(0, NonZeroUsize::get),
                0,
                MAX_CALLS,
            )?),
            timeout_seconds: args.limit("timeout-seconds", self.timeout_seconds, 1, 3600)?,
            max_concurrent: args.limit("max-concurrent", self.max_concurrent, 1, 4)?,
            max_depth: args.limit("max-depth", self.max_depth, 1, 3)?,
            cooldown_seconds: args.limit("cooldown-seconds", self.cooldown_seconds, 60, 86400)?,
        })
    }
}
fn defaults_path(state: &State) -> PathBuf {
    state.path.with_file_name("user-defaults")
}
pub(super) fn defaults(state: &State) -> Result<Limits> {
    let raw = state
        .root
        .read_no_follow_retrying(&defaults_path(state), GRANT_BYTES)
        .map_err(|_| Error::new(2, "user consultation defaults unavailable"))?;
    if raw.is_empty() {
        return Ok(Limits::default());
    }
    serde_json::from_slice::<Limits>(&raw)
        .map_err(|_| Error::new(2, "invalid user defaults"))?
        .overrides(&Args::default())
}
pub(super) fn set_defaults(state: &State, args: &Args, ctx: &Context<'_>) -> Result<Output> {
    if !std::io::stdin().is_terminal() || peer::detect_caller()?.is_some() {
        return fail("set consultation defaults from your own terminal");
    }
    let limits = Limits::default().overrides(args)?;
    let bytes = serde_json::to_vec(&limits).map_err(|_| Error::new(2, "cannot encode defaults"))?;
    state
        .root
        .atomic_mutate_checked(
            &defaults_path(state),
            oms_safe_fs::MutationOptions {
                read: GRANT_BYTES,
                create_parent: true,
                max_output: 4096,
                ..Default::default()
            },
            |_| Ok(bytes.clone()),
            || crate::check(ctx.interrupted),
        )
        .map_err(|_: oms_safe_fs::MutationError<Error>| {
            Error::new(2, "cannot publish user defaults")
        })?;
    Ok(out(bytes))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Delivery {
    caller: String,
    #[serde(default)]
    created_at: u64,
    pub(super) session: String,
    pub(super) parent: Option<String>,
    pub background: bool,
    queued: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    // The typed question is an origin receipt, never the answer to deliver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<Settlement>,
    #[serde(default)]
    pub commit: Option<String>,
    pub cancelled: bool,
    acknowledged: bool,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    pub interrupted: bool,
}
// These are local delivery addresses within one operator's checkout grant,
// never proof of ownership or a way to mint additional permissions. The
// participant survives native panel swaps, unlike an attempt or thread ID.
fn address(id: &str) -> String {
    if let (Ok(room), Ok(member), Ok(attempt)) = (
        std::env::var("OMS_ROOM_ID"),
        std::env::var("OMS_ROOM_PARTICIPANT"),
        std::env::var("OMS_PANEL_MAIN_ATTEMPT"),
    ) && [&room, &member, &attempt]
        .iter()
        .all(|v| storage::identifier(v))
    {
        return storage::hash(format!("panel\0{room}\0{member}").as_bytes());
    }
    storage::hash(id.as_bytes())
}

fn session_id(args: &Args) -> Result<String> {
    let (_, host) = oms_command_operations::peer_operations::host_session()
        .map_err(|message| Error::new(2, message))?;
    let id = if args.has("session") {
        let label = args.required("session")?;
        if !host.is_empty() && host != label {
            return fail("session conflicts with this host");
        }
        label
    } else {
        &host
    };
    if id.len() > 512 || id.chars().any(char::is_control) {
        return fail("invalid session id");
    }
    Ok(id.to_owned())
}

pub(crate) fn session(args: &Args) -> Result<String> {
    Ok(address(&session_id(args)?))
}
impl Delivery {
    pub fn new(
        args: &Args,
        caller: &str,
        question: &str,
        origin: Option<WorkerConsultOrigin<'_>>,
        grant: &Grant,
    ) -> Result<Self> {
        // The detached host may have no native ID. Nested turns always
        // belong to the original outbox, even with an explicit session label.
        let session = match origin.and_then(|o| root(grant, o.root_attempt_id)) {
            Some(d) => d.session.clone(),
            None => session(args)?,
        };
        if args.has("async") && session == storage::hash(b"") {
            return fail("supply --session when the host has no session ID");
        }
        Ok(Self {
            caller: caller.into(),
            created_at: crate::seconds(),
            session,
            parent: origin
                .and_then(|o| {
                    grant.calls.iter().find(|c| {
                        c.origin_result()
                            .is_some_and(|r| r.attempt_id == o.attempt_id)
                    })
                })
                .map(|c| c.request_id.clone())
                .or_else(|| args.has("follow-up").then(|| args.get("follow-up").into())),
            background: args.has("async"),
            commit: None,
            queued: args.has("async").then(|| question.to_owned()),
            intent: args.has("intent").then(|| args.get("intent").to_owned()),
            helper: args
                .has("peer-if-needed")
                .then(|| args.get("peer-if-needed").to_owned()),
            initial: None,
            cancelled: false,
            acknowledged: false,
            dismissed: false,
            interrupted: false,
        })
    }
}
pub(super) fn active(call: &Call) -> bool {
    call.result.is_none() && call.delivery.as_ref().is_some_and(|d| d.background)
}
pub(super) fn root<'a>(grant: &'a Grant, attempt: &str) -> Option<&'a Delivery> {
    grant
        .calls
        .iter()
        .filter(|c| active(c))
        .filter_map(|c| c.delivery.as_ref())
        .find(|d| d.initial.as_ref().is_some_and(|r| r.attempt_id == attempt))
}

// Nested turns use the root's slot, but every turn spends a separate call.
pub(super) fn pending_roots(grant: &Grant) -> impl Iterator<Item = &Call> {
    grant.calls.iter().filter(|c| {
        c.result.is_none()
            && !c
                .root_attempt_id
                .as_deref()
                .is_some_and(|id| root(grant, id).is_some())
    })
}

pub(super) fn queued(call: &Call) -> bool {
    active(call) && call.delivery.as_ref().is_some_and(|d| d.queued.is_some())
}
pub(super) fn interrupted(call: &Call) -> bool {
    active(call) && call.delivery.as_ref().is_some_and(|d| d.interrupted)
}
fn request_lock(id: &str) -> String {
    format!("request-{}", storage::hash(id.as_bytes()))
}

// A claimed brief has no safe replay. Only a proven free owner lock
// distinguishes a lost runner from a slow or silent provider. Probe only
// inside a grant mutation or an explicit status check. Hook and panel projections never acquire locks. The
// request guard is taken first by runners, so this reverse check cannot wait.
pub(super) fn observe_interrupted(state: &State, grant: &mut Grant) {
    for c in grant.calls.iter_mut().filter(|c| active(c) && !queued(c)) {
        let path = state.path.with_extension(request_lock(&c.request_id));
        if let (Some(dir), Some(key)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
            && let Ok(lock) =
                oms_lock::Lock::for_store(&state.home.join(dir), key, oms_lock::Mode::Flock)
            && lock.path() == state.home.join(dir).join(".oms-locks").join(key)
            && lock.try_acquire().is_ok()
            && let Some(d) = c.delivery.as_mut()
        {
            d.interrupted = true;
        }
    }
}
// Probe the owner only on explicit request. If a runner finished between
// the snapshot and the lock probe, show its settlement instead of a false loss.
pub(super) fn inspect(state: &State) -> Result<Grant> {
    let mut snapshot = state.read()?;
    observe_interrupted(state, &mut snapshot);
    if snapshot.calls.iter().any(interrupted) {
        let mut current = state.read()?;
        if current.id == snapshot.id {
            for c in current.calls.iter_mut().filter(|c| active(c) && !queued(c)) {
                if snapshot
                    .calls
                    .iter()
                    .any(|old| old.request_id == c.request_id && interrupted(old))
                    && let Some(d) = c.delivery.as_mut()
                {
                    d.interrupted = true;
                }
            }
        }
        return Ok(current);
    }
    Ok(snapshot)
}

pub(super) fn revoke(state: &State, grant: &mut Grant) {
    observe_interrupted(state, grant);
    for c in grant.calls.iter_mut().filter(|c| active(c)) {
        if interrupted(c) {
            c.result = Some(Settlement {
                code: 75,
                text: "consultation outcome unknown".into(),
                ..cancelled()
            });
        } else if let Some(d) = c.delivery.as_mut() {
            d.cancelled = true;
            if d.queued.take().is_some() {
                c.result = Some(cancelled());
            }
        }
    }
}

fn status(call: &Call) -> &'static str {
    let delivery = call.delivery.as_ref();
    match &call.result {
        Some(r) if r.code == 75 => "unknown",
        Some(r) if r.code == 0 && !r.succeeded() => "failed",
        Some(r) => crate::peer_exit(i64::from(r.code)),
        None if interrupted(call) => "unknown",
        None if delivery.is_some_and(|d| d.cancelled) => "cancelling",
        None if delivery.is_some_and(|d| d.queued.is_some()) => "queued",
        None if active(call) => "running",
        None => "unsettled",
    }
}
// MCP always supplies ambient custody. Only a local CLI can supply a label.
fn task_eligible(call: &Call, args: &Args) -> bool {
    call.root_attempt_id.is_none()
        && call.kind.is_none()
        && call.delivery.as_ref().is_some_and(|d| {
            d.background
                && d.created_at > 0
                && d.session != storage::hash(b"")
                && session(args).is_ok_and(|s| s == d.session)
        })
}

fn delivery(call: &Call) -> Option<&'static str> {
    let d = call.delivery.as_ref()?;
    (d.background && call.result.is_some())
        .then(|| crate::delivery_state(d.acknowledged, d.dismissed))
}

fn receipt_value(grant: &str, call: &Call) -> Value {
    let time = |seconds: u64| {
        chrono::DateTime::from_timestamp(seconds.try_into().ok()?, 0)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    };
    let created = call
        .delivery
        .as_ref()
        .filter(|d| d.created_at > 0)
        .and_then(|d| time(d.created_at));
    let updated = call
        .result
        .as_ref()
        .filter(|r| r.settled_at > 0)
        .and_then(|r| time(r.settled_at));
    json!({"request_id":call.request_id,"target":call.target,"status":status(call),"delivery":delivery(call),
        "grant_id":grant, "created_at":created, "updated_at":updated, "task_eligible":task_eligible(call, &Args::default())})
}

pub(super) fn receipt(grant: &str, call: &Call, root: Option<&str>, text: Option<&str>) -> Reply {
    let mut payload = receipt_value(grant, call);
    if let Some(text) = text {
        payload["text"] = json!(text);
    }
    if let Some(root) = root {
        payload["context_request"] = json!(root);
    }
    Reply::Receipt(payload)
}

// Only explicit detail reads compare HEAD. Never put the revision in the
// checkout graph, hook payload or a transport receipt.
fn revision(
    grant: &Grant,
    call: &Call,
    args: &Args,
    context: &Context<'_>,
    repo: &Path,
) -> Result<Value> {
    recipient(call, args)?;
    if !grant.enabled || session(args)? == storage::hash(b"") {
        return fail("an enabled grant and originating session are required");
    }
    if !call.task_id.is_empty()
        && !plan_binding(repo, &call.task_id)
            .is_ok_and(|(plan, revision)| plan == call.plan_id && revision == call.task_sha256)
    {
        return fail("consultation belongs to an earlier task revision");
    }
    let basis = call
        .checked_commit()
        .filter(|_| grant.limits.committed_only);
    let head = basis.and_then(|_| {
        let bytes =
            crate::process::git(context, repo, &["rev-parse", "--verify", "HEAD^{commit}"]).ok()?;
        let sha = std::str::from_utf8(&bytes).ok()?.trim();
        oms_command_plan::json::hex(sha, 40).then(|| sha.to_owned())
    });
    let comparison = match basis.zip(head.as_deref()) {
        Some((a, b)) if a == b => "same_commit",
        Some(_) => "changed",
        None => "unknown",
    };
    let previous = call
        .delivery
        .as_ref()
        .and_then(|d| d.parent.as_ref())
        .and_then(|id| {
            grant.calls.iter().find(|c| {
                c.request_id == *id
                    && recipient(c, args).is_ok()
                    && c.plan_id == call.plan_id
                    && c.task_id == call.task_id
                    && c.task_sha256 == call.task_sha256
            })
        })
        .and_then(Call::checked_commit)
        .filter(|_| grant.limits.committed_only);
    Ok(json!({"basis":basis, "head":head,"comparison":comparison,"previous_basis":previous}))
}

pub(super) fn detail(
    grant: &Grant,
    args: &Args,
    context: &Context<'_>,
    repo: &Path,
) -> Result<Output> {
    let id = args.required("request-id")?;
    let call = grant
        .calls
        .iter()
        .find(|c| c.request_id == id)
        .or_else(|| {
            // Synchronous peer workflows name each physical stage separately.
            let first = crate::worker_peer::stage_id(id, "start");
            grant.calls.iter().find(|c| {
                c.request_id == first && c.delivery.as_ref().is_some_and(|d| !d.background)
            })
        })
        .filter(|c| c.root_attempt_id.is_none() && recipient(c, args).is_ok())
        .ok_or_else(|| Error::new(2, "no consultation for this session"))?;
    let mut receipt = receipt_value(&grant.id, call);
    if let Some(intent) = call.delivery.as_ref().and_then(|d| d.intent.as_ref()) {
        receipt["intent"] = json!(intent);
        receipt["routing_policy"] =
            json!("grant pins, seat health, operator preference, continuity, same-model effort");
    }
    receipt["revision"] = revision(grant, call, args, context, repo)?;
    // A correlation key for an existing verification or handoff journal row.
    // Reading it never records a decision, acknowledges or publishes a result.
    if let Some(d) = call
        .delivery
        .as_ref()
        .filter(|d| d.acknowledged && status(call) == "done")
        && let Some(result) = call.result.as_ref()
    {
        let binding = serde_json::to_vec(&(
            &grant.id,
            &d.session,
            &call.request_id,
            &result.attempt_id,
            &call.fingerprint,
        ))
        .expect("string tuple");
        receipt["evidence_ref"] = json!(format!("peer-{}", storage::hash(&binding)));
    }
    Ok(out(format!("{receipt}\n")))
}

/// An explicit panel detail may name an attempt, never a session or request
/// supplied by the displayed row. Resolve ownership from the private grant.
pub fn consultation_revision(
    repo: &Path,
    attempt: &str,
    interrupted: &AtomicBool,
) -> Option<String> {
    if attempt.is_empty() {
        return None;
    }
    let grant = State::for_repo(repo).ok()?.read().ok()?;
    // A background root also carries the final child's result. Match the
    // physical turn, whose checked commit can differ in older workflows.
    let call = grant
        .calls
        .iter()
        .find(|c| c.origin_result().is_some_and(|r| r.attempt_id == attempt))?;
    let args = Args::default();
    if let Some(root_id) = &call.root_attempt_id {
        let root = grant.calls.iter().find(|c| {
            c.root_attempt_id.is_none()
                && c.plan_id == call.plan_id
                && c.task_id == call.task_id
                && c.task_sha256 == call.task_sha256
                && c.origin_result().is_some_and(|r| r.attempt_id == *root_id)
        })?;
        recipient(root, &args).ok()?;
    }
    let context = Context {
        cwd: repo,
        source: repo,
        interrupted,
        executor: &crate::process::Native,
        heartbeat: None,
    };
    let info = revision(&grant, call, &args, &context, repo).ok()?;
    let basis = info["basis"].as_str().unwrap_or_default();
    Some(match info["comparison"].as_str()? {
        "same_commit" => format!("Peer base {} · same commit as HEAD", &basis[..12]),
        "changed" => format!(
            "Peer base {} · HEAD {} · review changes",
            &basis[..12],
            &info["head"].as_str()?[..12]
        ),
        _ => "Peer base · comparison unavailable".into(),
    })
}

pub(super) fn project(grant: &Grant, session: &str) -> Value {
    let awareness = !matches!(
        std::env::var("OMS_COLLABORATION_AWARENESS").as_deref(),
        Ok("0" | "false" | "FALSE" | "no" | "NO" | "off" | "OFF")
    );
    let mut ready = Vec::new();
    let mut unread = 0;
    let hash = address(session);
    let held = grant.held_returns().len();
    let remaining = if grant.enabled && !grant.limits.expired() {
        grant.remaining(held)
    } else {
        0
    };
    let addressed = |c: &Call| c.delivery.as_ref().is_some_and(|d| d.session == hash);
    let mut pending = 0;
    let mut session_pending = 0;
    let mut blocked = false;
    for c in pending_roots(grant) {
        pending += 1;
        session_pending += usize::from(!session.is_empty() && addressed(c));
        blocked |= !active(c) || interrupted(c);
    }
    let calls = grant.calls.iter().filter(|c| session.is_empty() || addressed(c)).map(|c| {
        let d = c.delivery.as_ref();
        let mut task = None;
        if grant.enabled && c.result.is_some()
            && let Some(d) = d.filter(|d| d.background && !d.acknowledged) {
            if status(c) == "done" {
                unread += 1;
            }
            if !session.is_empty() && !d.dismissed {
                ready.push(&c.request_id);
                if !c.task_id.is_empty() {
                    task = Some(storage::hash(format!("task:{}", c.task_id).as_bytes()));
                }
            }
        }
        json!({"taskDigest":task,"request_id":c.request_id,"caller":d.map(|d|&d.caller),"target":c.target,
          "parent":d.and_then(|d|d.parent.as_ref()),"status":status(c),"delivery":delivery(c),"background":d.is_some_and(|d|d.background),"acknowledged":d.is_some_and(|d|d.acknowledged),"dismissed":d.is_some_and(|d|d.dismissed)})
    }).collect::<Vec<_>>();
    let free = grant.limits.max_concurrent.saturating_sub(pending);
    let session_charged = (!session.is_empty()).then_some(calls.len());
    let soft = grant.limits.session_soft_limit.map(NonZeroUsize::get);
    // This ceiling only governs suggestions. Admission always rechecks the
    // checkout grant under lock, including reservations for nested returns.
    let advisory = if awareness && !blocked && !grant.targets.is_empty() {
        soft.zip(session_charged)
            .map_or(remaining, |(n, charged)| {
                n.saturating_sub(charged).min(remaining)
            })
            .min(free)
    } else {
        0
    };
    json!({"enabled":grant.enabled,"available":remaining,"remaining":remaining,"heldReturns":held,"unread":unread,
        "maxCalls":grant.max_calls, "charged":grant.calls.len(), "sessionCharged":session_charged,
        "maxConcurrent":grant.limits.max_concurrent,"freeSlots":free, "advisoryCapacity":advisory,
        "sessionSoftLimit":soft,
        "noticeScope":storage::hash(grant.id.as_bytes()), "awareness":awareness,
        "pending":pending,"sessionPending":session_pending,
        "calls":calls,"ready":ready,
        "cooldownSeconds":grant.limits.cooldown_seconds,"limits":grant.limits})
}
fn route_health(
    grant: &Grant,
    raw: &str,
    caller: &Result<Option<String>>,
    health: impl FnOnce(&str) -> (bool, Option<&'static str>),
) -> (bool, Option<&'static str>) {
    match caller {
        Err(_) => (false, Some("requester_unavailable")),
        Ok(Some(name)) if Some(name.as_str()) == raw.split(':').next() => {
            (false, Some("same_provider"))
        }
        _ => refusal(grant.limits, raw).map_or_else(|| health(raw), |reason| (false, Some(reason))),
    }
}

/// Local route validation only when a new suggestion would be delivered.
/// Results and pending notices never depend on a remaining route.
pub fn advisory_peer(repo: &Path, previous: &Value, session: &str) -> bool {
    let Ok(g) = State::for_repo(repo).and_then(|s| s.read()) else {
        return false;
    };
    // A different request can spend the last slot while the hook waits for
    // the session lock. Reuse the projection, including held return calls.
    let view = project(&g, session);
    if view["advisoryCapacity"] == 0
        || ["noticeScope", "calls", "pending"]
            .iter()
            .any(|k| view[*k] != previous[*k])
    {
        return false;
    }
    let caller = peer::detect_caller();
    g.targets.iter().any(|raw| {
        route_health(&g, raw, &caller, |target| {
            (crate::providers::consultation_available(repo, target), None)
        })
        .0
    })
}

// Status has no authority. Local capability checks and hook memory reads
// belong on explicit status / panel reads, never the hot tool callback path.
pub(super) fn report(repo: &Path, grant: &Grant, args: Option<&Args>) -> Value {
    // Panel reads request the checkout graph. A conflicting identity must
    // never widen a requested session view to that aggregate.
    let sid = args.map_or_else(|| Ok(String::new()), session_id);
    let mut reasons = Vec::new();
    let mismatch = sid.is_err();
    let sid = sid.unwrap_or_default();
    let mut view = project(grant, &sid);
    if mismatch {
        reasons.push("session_identity_mismatch");
        view["calls"] = json!([]);
        view["unread"] = Value::Null;
        view["sessionPending"] = Value::Null;
        view["advisoryCapacity"] = json!(0);
        view["inboxScope"] = json!("unavailable");
    } else {
        view["inboxScope"] = json!(if sid.is_empty() {
            "checkout"
        } else {
            "session"
        });
    }
    if !grant.enabled {
        reasons.push(if grant.id.is_empty() {
            "grant_not_configured"
        } else {
            "grant_revoked"
        });
    } else {
        if grant.limits.expired() {
            reasons.push("grant_expired");
        } else if view["remaining"] == 0 {
            reasons.push(if grant.calls.len() >= grant.max_calls {
                "budget_exhausted"
            } else {
                "budget_reserved_for_returns"
            });
        }
        if view["sessionCharged"]
            .as_u64()
            .zip(view["sessionSoftLimit"].as_u64())
            .is_some_and(|(n, limit)| n >= limit)
        {
            reasons.push("session_soft_limit_reached");
        }
        if view["freeSlots"] == 0 {
            reasons.push("concurrency_limit_reached");
        }
        if grant.calls.iter().any(interrupted) {
            reasons.push("outcome_unknown");
        }
        // Lost runners still reserve checkout capacity. There is no
        // evidence that their answer is coming.
        if view["calls"].as_array().is_some_and(|calls| {
            calls.iter().any(|call| {
                matches!(
                    call["status"].as_str(),
                    Some("queued" | "running" | "cancelling" | "unsettled")
                )
            })
        }) {
            reasons.push("result_pending");
        }
        if view["unread"].as_u64().is_some_and(|n| n > 0) {
            reasons.push("result_ready_unread");
        }
        let caller = peer::detect_caller();
        let health = crate::providers::consultation_health(repo);
        let mut eligible = 0;
        let mut routes = Vec::new();
        for raw in &grant.targets {
            let (usable, reason) = route_health(grant, raw, &caller, &health);
            eligible += usize::from(usable);
            routes.push(reason);
        }
        if eligible == 0 {
            reasons.push("no_eligible_peer");
            view["advisoryCapacity"] = json!(0);
        }
        for reason in routes.iter().flatten() {
            if !reasons.contains(reason) && (*reason != "same_provider" || eligible == 0) {
                reasons.push(reason);
            }
        }
        view["eligibleTargets"] = json!(eligible);
        view["targetReasons"] = json!(routes);
        if view["awareness"] == false {
            reasons.push("awareness_disabled");
        } else if !sid.is_empty() {
            let path = Path::new(".oms/hooks/sessions").join(format!(
                "{}.collaboration.json",
                &storage::hash(sid.as_bytes())[..32]
            ));
            let memory = storage::root(repo).ok().and_then(|r| {
                r.read_no_follow_retrying(
                    &path,
                    oms_safe_fs::ByteReadOptions {
                        missing_ok: true,
                        max_bytes: 8192,
                    },
                )
                .ok()
            });
            match memory.as_deref() {
                Some([]) => reasons.push("no_opportunity_observed"),
                Some(bytes) if let Ok(state) = serde_json::from_slice::<Value>(bytes) => {
                    if state["scope"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && view["noticeScope"] != s)
                    {
                        reasons.push("no_opportunity_observed");
                    } else {
                        if state["last_opportunity"] == "" {
                            reasons.push("no_opportunity_observed");
                        }
                        if state["deferred_boundary"] == true && !state["deferred"].is_null()
                            || state["opportunities"].as_array().is_some_and(|rows| {
                                rows.iter().any(|row| {
                                    row["boundary"] == true
                                        && row["at"].as_u64().is_some_and(|t| {
                                            crate::seconds().saturating_sub(t) < 7200
                                        })
                                })
                            })
                        {
                            reasons.push("unsupported_host_event");
                        }
                        if let Some(last) = state["last_nudge"].as_u64() {
                            let remaining = (grant.limits.cooldown_seconds as u64)
                                .saturating_sub(crate::seconds().saturating_sub(last));
                            view["cooldownRemainingSeconds"] = json!(remaining);
                            if remaining > 0 {
                                reasons.push("cooldown_active");
                            }
                        }
                    }
                }
                _ => reasons.push("awareness_unknown"),
            }
        }
    }
    view["reasons"] = json!(reasons);
    view
}

fn relay_path(digest: &str) -> PathBuf {
    Path::new(".oms/hooks/relay").join(format!("delegate-{digest}.json"))
}

// Best-effort notifications only. The operation remains the durable result.
// The relay cannot authorize work or supply a prompt, command or file path.
pub(crate) fn delegate_notice(repo: &Path, id: &str, ready: bool, ctx: &Context<'_>) {
    if let Ok(digest) = session(&Args::default())
        && digest != storage::hash(b"")
        && storage::identifier(id)
        && !id.starts_with('-')
    {
        let _ = storage::transaction(repo, &relay_path(&digest), ctx.interrupted, |bytes| {
            let mut ids = relay_ids(bytes);
            ids.retain(|i| i != id);
            if ready {
                ids.insert(0, id.to_owned());
            }
            ids.truncate(16);
            Ok((json!(ids).to_string().into_bytes(), ()))
        });
    }
}

fn relay_ids(bytes: &[u8]) -> Vec<String> {
    if bytes.len() > 4096 {
        return vec![];
    }
    serde_json::from_slice::<Vec<String>>(bytes)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| storage::identifier(id) && !id.starts_with('-'))
        .take(16)
        .collect()
}

fn delegated(repo: &Path, session: &str) -> Vec<String> {
    use oms_command_operations::peer_operations as ops;
    let owner = address(session);
    let path = relay_path(&owner);
    if !repo.join(&path).is_file() {
        return vec![];
    }
    let Some(bytes) = storage::root(repo).ok().and_then(|r| {
        r.read_no_follow_retrying(
            &path,
            oms_safe_fs::ByteReadOptions {
                missing_ok: true,
                max_bytes: 4096,
            },
        )
        .ok()
    }) else {
        return vec![];
    };
    relay_ids(&bytes)
        .into_iter()
        .filter(|id| {
            let op = crate::delegate::background::operation(id);
            let dir = repo.join(ops::RUN_ROOT).join(&op);
            ops::status(&dir).0 == "done"
                && ops::delegate_delivery(&dir).is_none()
                && ops::read_run(&dir, "meta.json", ops::META_LIMIT)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .is_some_and(|meta| {
                        meta["session"] == owner
                            && meta["operation"] == op
                            && meta["kind"] == "delegate"
                    })
        })
        .collect()
}

/// Read-only session projection for lifecycle hooks and both panel transports.
/// Empty session IDs never receive notices. No prompt or result bytes escape.
pub fn collaboration(repo: &Path, session: &str) -> Value {
    // These existence hints only skip advisory work. Never grant access
    // or read a receipt without the normal private root and no-follow checks.
    let mut projection = if !session.is_empty()
        && !std::env::var_os("HOME").is_some_and(|h| Path::new(&h).join(GRANT_DIR).is_dir())
    {
        Value::Null
    } else {
        match State::for_repo(repo).and_then(|s| s.read()) {
            Ok(grant) if session.is_empty() => report(repo, &grant, None),
            Ok(grant) => project(&grant, session),
            Err(_) => Value::Null,
        }
    };
    if !session.is_empty() {
        let ids = delegated(repo, session);
        if !ids.is_empty() {
            projection["delegated"] = json!(ids);
        }
    }
    projection
}
pub(super) fn recipient<'a>(call: &'a Call, args: &Args) -> Result<&'a str> {
    let hash = session(args)?;
    call.delivery
        .as_ref()
        .filter(|d| call.kind.is_none() && d.session == hash)
        .map(|d| d.caller.as_str())
        .ok_or_else(|| Error::new(2, "use the originating consultation session"))
}
pub(super) fn prior<'a>(
    grant: &'a Grant,
    args: &Args,
    task: &str,
    plan: &str,
    revision: &str,
) -> Result<Option<(&'a Call, &'a Settlement)>> {
    if !args.has("follow-up") {
        return Ok(None);
    }
    let id = args.required("follow-up")?;
    let call = grant
        .calls
        .iter()
        .find(|c| {
            c.request_id == id
                && c.root_attempt_id.is_none()
                && c.task_id == task
                && c.plan_id == plan
                && c.task_sha256 == revision
        })
        .ok_or_else(|| Error::new(2, "missing follow-up origin for this task revision"))?;
    recipient(call, args)?;
    if args.has("a2a")
        && (!task_eligible(call, args)
            || call.delivery.as_ref().is_some_and(|d| d.parent.is_some()))
    {
        return fail("the context must name the original background request");
    }
    let answer = call
        .result
        .as_ref()
        .ok_or_else(|| Error::new(2, "previous call has no result"))?;
    answer.validate_answer()?;
    Ok(Some((call, answer)))
}

// An explicit native account is not consent to switch to an API credential.
// Local CLI configuration and billing remain under the operator's control.
fn refusal(limits: Limits, target: &str) -> Option<&'static str> {
    let provider = target.split(':').next().unwrap_or_default();
    // A grant requires an exact pin and a typed response, unavailable on ACP.
    if !matches!(crate::providers::acp_selected(provider), Ok(false)) {
        return Some("model_or_effort_unsupported");
    }
    match provider {
        "codex" | "claude" | "antigravity" => (!limits.allow_api
            && oms_scrub::provider_env::billing_overrides(provider)
                .iter()
                .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty() && v != "0")))
        .then_some("billing_not_authorized"),
        "pi" => (!limits.allow_api).then_some("billing_not_authorized"),
        _ => Some("provider_unavailable"),
    }
}

pub(super) fn preflight(limits: Limits, target: &str) -> Result<()> {
    if limits.expired() {
        return fail("automatic consultation grant expired");
    }
    match refusal(limits, target) {
        None => Ok(()),
        Some("billing_not_authorized") => {
            fail("automatic consultation with API billing requires operator consent")
        }
        Some("model_or_effort_unsupported") => {
            fail("automatic consultation requires a model pin unavailable over ACP")
        }
        Some(_) => fail("unknown consultation provider"),
    }
}

fn recent_target<'a>(grant: &'a Grant, session: &str, task: &str) -> Option<&'a str> {
    if session == storage::hash(b"") {
        return None;
    }
    grant
        .calls
        .iter()
        .rev()
        .find(|call| {
            call.kind.is_none()
                && call.root_attempt_id.is_none()
                && call.task_id == task
                && call.delivery.as_ref().is_some_and(|d| {
                    d.session == session && !d.dismissed && (!d.background || d.acknowledged)
                })
                && call.result.as_ref().is_some_and(Settlement::succeeded)
        })
        .map(|call| call.target.as_str())
}

pub(super) fn select(
    grant: &Grant,
    repo: &Path,
    exclude: Option<&str>,
    caller: &str,
    requested: Option<&str>,
    pinned: Option<&Call>,
    request: Option<&Args>,
) -> Result<String> {
    let selection = requested.map(Target::parse).transpose()?;
    let candidates = grant.targets.iter().filter(|raw| {
        let provider = raw.split(':').next().unwrap_or("");
        provider != caller
            && Some(provider) != exclude
            && selection
                .as_ref()
                .is_none_or(|r| Target::parse(raw).is_ok_and(|t| t.matches_selection(r)))
            && pinned.is_none_or(|c| c.target == **raw)
    });
    let target = if let Some(args) = request {
        let mut eligible: Vec<_> = candidates
            .filter(|raw| preflight(grant.limits, raw).is_ok())
            .collect();
        let mut intent = "";
        if eligible.len() > 1 {
            // Break equal health/quota ties without loading transcripts or
            // inferring a task type from prose. Grant order is the final tie.
            let prefer = std::env::var("OMS_CONSULT_PROVIDER").ok();
            let session = session(args)?;
            let prior = recent_target(grant, &session, args.get("task-id"));
            if prior.is_none() && requested.is_none() && pinned.is_none() {
                intent = args.get("intent");
            }
            eligible.sort_by_key(|t| {
                (
                    prefer.as_deref() != t.split(':').next(),
                    prior != Some(t.as_str()),
                )
            });
        }
        crate::providers::preferred_consultation(repo, &eligible, intent)
    } else {
        candidates.into_iter().next()
    };
    target
        .cloned()
        .ok_or_else(|| Error::new(2, "no eligible independent peer in the project grant"))
}

fn cancelled() -> Settlement {
    Settlement {
        refused_operation: None,
        attempt_id: String::new(),
        settled_at: crate::seconds(),
        code: 130,
        text: "consultation cancelled".into(),
    }
}
// Follow only earlier reservations with the same custody. Validate the entire
// context before acknowledging a result, including CLI-created follow-ups.
fn conversation<'a>(grant: &'a Grant, mut call: &'a Call, args: &Args) -> Result<&'a str> {
    for prev in grant.calls.iter().rev() {
        let Some(parent) = call.delivery.as_ref().and_then(|d| d.parent.as_ref()) else {
            break;
        };
        if &prev.request_id == parent && task_eligible(prev, args) {
            call = prev;
        }
    }
    if !is_background_request_id(&call.request_id)
        || call.delivery.as_ref().is_none_or(|d| d.parent.is_some())
    {
        return fail("unavailable conversation context");
    }
    Ok(&call.request_id)
}

pub(super) fn receive(
    state: &State,
    repo: &Path,
    args: &Args,
    context: &Context<'_>,
    pin: Option<&str>,
) -> Result<Reply> {
    let id = args.required("request-id")?;
    let task = pin.is_some();
    let status_only = task && !args.has("cancel") && !args.has("result");
    let snapshot = if task && !args.has("cancel") {
        inspect(state)?
    } else {
        state.read()?
    };
    let mut root = None;
    if let Some(pin) = pin {
        let call = snapshot
            .calls
            .iter()
            .find(|c| snapshot.id == pin && c.request_id == id && task_eligible(c, args))
            .ok_or_else(|| Error::new(2, "no matching consultation task for this session"))?;
        if args.has("a2a") {
            root = Some(conversation(&snapshot, call, args)?);
        }
        if status_only
            || args.has("result")
                && (call.result.is_none() || !snapshot.enabled && status(call) != "done")
        {
            return Ok(receipt(pin, call, root, None));
        }
    }
    let respond = |call: &Call, text: Option<&str>| receipt(&snapshot.id, call, root, text);
    let bound = !args.has("cancel")
        && snapshot
            .calls
            .iter()
            .any(|c| c.request_id == id && !c.task_id.is_empty());
    let _writer = bound
        .then(|| plan_writer_lock(repo, context.interrupted))
        .transpose()?;
    state.update(context.interrupted, |grant| {
        if snapshot.id != grant.id {
            return fail("consultation grant changed");
        }
        observe_interrupted(state, grant);
        let call = grant
            .calls
            .iter_mut()
            .find(|c| c.request_id == id && c.delivery.as_ref().is_some_and(|d| d.background))
            .ok_or_else(|| Error::new(2, "no matching background request"))?;
        recipient(call, args)?;
        if interrupted(call) || task && args.has("cancel") && call.result.is_some() {
            return Ok(respond(call, None));
        }
        let d = call.delivery.as_mut().unwrap();
        if args.has("cancel") {
            d.dismissed = true;
            if call.result.is_none() {
                d.cancelled = true;
                if d.queued.take().is_some() {
                    call.result = Some(cancelled());
                }
            }
            return Ok(respond(call, None));
        }
        if !grant.enabled {
            return fail("consultation grant disabled");
        }
        let Some(result) = call.result.as_ref() else {
            return Ok(respond(call, None));
        };
        if result.code == 0 {
            result.validate_answer()?;
            if !call.task_id.is_empty()
                && (!bound
                    || !plan_binding(repo, &call.task_id).is_ok_and(|(plan, revision)| {
                        plan == call.plan_id && revision == call.task_sha256
                    }))
            {
                return fail("consultation result belongs to an earlier task revision. Use --cancel to dismiss its notice.");
            }
        }
        d.acknowledged = true;
        if task {
            return Ok(respond(call, (result.code == 0).then_some(result.text.as_str())));
        }
        Ok(Reply::Direct(render(result)))
    })
}

pub(super) fn resume(
    state: &State,
    repo: &Path,
    args: &Args,
    context: &Context<'_>,
) -> Result<Output> {
    let id = args.required("request-id")?;
    let grant_id = args.required("grant-id")?;
    fresh_session()?;
    let _guard = state.lock(&request_lock(id), context.interrupted)?;
    let (target, question, helper, task, mut dispatch) =
        state.update(context.interrupted, |grant| {
            if !grant.enabled || grant.id != grant_id {
                return fail("automatic consultation grant changed");
            }
            let call = grant
                .calls
                .iter_mut()
                .find(|c| {
                    c.request_id == id
                        && active(c)
                        && c.kind.is_none()
                        && grant.targets.contains(&c.target)
                })
                .ok_or_else(|| Error::new(2, "no pending consultation"))?;
            preflight(grant.limits, &call.target)?;
            let d = call.delivery.as_mut().unwrap();
            let question = d
                .queued
                .take()
                .ok_or_else(|| Error::new(2, "already claimed, outcome unknown"))?;
            safety::outbound_prompt(question.as_bytes())?;
            let mut dispatch = Args::default();
            dispatch.set_value("_consult-request-id", id);
            dispatch.set_value("_consult-scope", &d.session);
            if grant.limits.committed_only {
                let commit = d
                    .commit
                    .as_deref()
                    .ok_or_else(|| Error::new(2, "missing checked revision"))?;
                dispatch.set_value("_consult-base", commit);
            }
            if !d.caller.is_empty() {
                dispatch.set_value("_consult-requester", &d.caller);
            }
            if !call.task_id.is_empty() {
                dispatch.set_value("task-id", &call.task_id);
                dispatch.set_value("_consult-plan", &call.plan_id);
                dispatch.set_value("_consult-task-sha", &call.task_sha256);
            }
            grant.limits.dispatch(&mut dispatch);
            Ok((
                call.target.clone(),
                question,
                d.helper.clone(),
                call.task_id.clone(),
                dispatch,
            ))
        })?;
    dispatch.set_flag("output-json");
    // Only an active call observes revocation. Signal the existing supervisor
    // and let it drain its owned process group before publishing a terminal state.
    let stop = AtomicBool::new(false);
    let stop = &stop;
    let revoked = || {
        context.interrupted.load(Ordering::Acquire)
            || !state.read().is_ok_and(|g| {
                g.enabled
                    && g.id == grant_id
                    && g.calls.iter().any(|c| {
                        c.request_id == id
                            && active(c)
                            && c.delivery.as_ref().is_some_and(|d| !d.cancelled)
                    })
            })
    };
    let invoked = std::thread::scope(|scope| {
        let (done, wait) = std::sync::mpsc::channel::<()>();
        if revoked() {
            return fail("grant revoked before dispatch");
        }
        scope.spawn(move || {
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                wait.recv_timeout(Duration::from_secs(1))
            {
                if revoked() {
                    stop.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let ctx = Context {
            cwd: repo,
            interrupted: stop,
            ..*context
        };
        let brief = helper
            .as_deref()
            .map(|p| crate::worker_peer::assignment(p, &question));
        let result = invoke(
            &dispatch,
            repo,
            &target,
            brief.as_deref().unwrap_or(&question),
            &ctx,
            None,
        )
        .and_then(|answer| {
            let Some(helper) = helper.as_deref() else {
                return Ok(answer);
            };
            let Some(inquiry) = crate::worker_peer::question(&answer.text)? else {
                return Ok(answer);
            };
            state.update(stop, |g| {
                let call = g
                    .calls
                    .iter_mut()
                    .find(|c| c.request_id == id && active(c))
                    .ok_or_else(|| Error::new(2, "reservation lost"))?;
                let d = call.delivery.as_mut().unwrap();
                if !g.enabled || g.id != grant_id || d.cancelled || d.initial.is_some() {
                    return fail("origin no longer active");
                }
                d.initial = Some(answer);
                Ok(())
            })?;
            let (code, _, _) = crate::worker_peer::continue_background(
                &ctx, id, &task, helper, &question, inquiry,
            )?;
            if code != 0 {
                return Err(Error::new(code, "peer exchange failed"));
            }
            // Deliver the exact checked final turn with its own attempt ID.
            let last = crate::worker_peer::stage_id(&format!("async:{id}"), "resume");
            state
                .read()?
                .calls
                .into_iter()
                .find(|c| c.request_id == last)
                .and_then(|c| c.result)
                .ok_or_else(|| Error::new(2, "missing final response"))
        });
        drop(done);
        result
    });
    state.update(&AtomicBool::new(false), |grant| {
        if grant.id != grant_id {
            return fail("consultation grant changed before settlement");
        }
        let call = grant
            .calls
            .iter_mut()
            .find(|c| c.request_id == id && active(c))
            .ok_or_else(|| Error::new(2, "reservation lost"))?;
        call.result = Some(
            if !grant.enabled
                || stop.load(Ordering::Acquire)
                || call.delivery.as_ref().is_some_and(|d| d.cancelled)
            {
                cancelled()
            } else {
                invoked.unwrap_or_else(|error| Settlement {
                    refused_operation: None,
                    attempt_id: String::new(),
                    settled_at: crate::seconds(),
                    code: error.code,
                    text: "peer returned no usable answer".into(),
                })
            },
        );
        Ok(receipt(&grant.id, call, None, None).cli())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_routes_never_offer_a_peer() {
        let grant = Grant {
            enabled: true,
            max_calls: 2,
            ..Grant::default()
        };
        let view = project(&grant, "session");
        assert_eq!(view["available"], 2);
        assert_eq!(view["advisoryCapacity"], 0);
        let raw = "claude:model=fixture:account=default";
        assert_eq!(
            route_health(&grant, raw, &Ok(Some("claude".into())), |_| unreachable!()),
            (false, Some("same_provider"))
        );
        for reading in [(false, Some("account_unavailable")), (true, None)] {
            assert_eq!(
                route_health(&grant, raw, &Ok(Some("codex".into())), |_| reading),
                reading
            );
        }
    }

    #[test]
    fn selection_cannot_widen_a_pin_or_change_the_account_on_return() {
        let mut args = Args::default();
        args.set_value("to", "codex:model=gpt-6.2-sol");
        assert_eq!(
            grant_targets(&args).unwrap(),
            ["codex:model=gpt-6.2-sol:account=default"]
        );
        let mut pi = Args::default();
        pi.set_value("to", "pi:model=anthropic/claude-sonnet-5-5");
        assert!(grant_targets(&pi).is_err());
        pi.set_flag("allow-api");
        let targets = grant_targets(&pi).unwrap();
        assert_eq!(
            targets,
            ["pi:model=anthropic/claude-sonnet-5-5:account=default"]
        );
        assert!(preflight(Limits::default(), &targets[0]).is_err());
        pi.set_value("to", "pi:model=ambiguous");
        assert!(grant_targets(&pi).is_err());
        let grant = Grant {
            targets: vec![
                "codex:model=gpt-6.2-sol:account=default".into(),
                "codex:effort=high:model=gpt-6.2-sol:account=work".into(),
            ],
            limits: Limits {
                allow_api: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let find = |query, pin| {
            select(
                &grant,
                Path::new("."),
                None,
                "claude",
                Some(query),
                pin,
                None, // Match the grant shape independently of installed accounts.
            )
        };
        assert_eq!(find("codex:account=work", None).unwrap(), grant.targets[1]);
        assert!(find("codex:account=unknown", None).is_err());
        assert!(find("codex:effort=low:model=gpt-6.2-sol", None).is_err());
        assert!(find("codex:model=other", None).is_err());
        let mut root: Call =
            serde_json::from_value(json!({"request_id":"q1","target":grant.targets[1],
            "fingerprint":"f","task_id":"","plan_id":"","task_sha256":""}))
            .unwrap();
        assert_eq!(find("codex", Some(&root)).unwrap(), grant.targets[1]);
        assert!(find("codex:account=default", Some(&root)).is_err());
        let mut grant = grant;
        root.result = Some(Settlement {
            code: 0,
            text: "ok".into(),
            attempt_id: "attempt1".into(),
            ..cancelled()
        });
        let mut delivery =
            Delivery::new(&Args::default(), "claude", "question", None, &grant).unwrap();
        delivery.session = "first".into();
        root.delivery = Some(delivery);
        grant.calls.push(root);
        assert_eq!(
            recent_target(&grant, "first", ""),
            Some(grant.targets[1].as_str())
        );
        assert_eq!(recent_target(&grant, "second", ""), None);
        assert_eq!(recent_target(&grant, "first", "other-task"), None);
        grant.targets.push("antigravity:model=fixture".into());
        assert_eq!(
            select(
                &grant,
                Path::new("."),
                Some("codex"),
                "claude",
                None,
                None,
                None
            )
            .unwrap(),
            grant.targets[2]
        );
    }

    #[test]
    fn full_grant_preserves_charges_without_reading_retired_history() {
        let home = super::super::tests::scratch();
        let repo = home.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let state = State::in_home(&home, &repo).unwrap();
        let stop = AtomicBool::new(false);
        let mut opts = Args::default();
        opts.set_value("session-soft-limit", "65");
        assert!(Limits::default().overrides(&opts).is_err());
        opts.set_value("session-soft-limit", "1");
        let limits = Limits::default().overrides(&opts).unwrap();
        opts.set_value("session-soft-limit", "0");
        assert!(
            limits
                .overrides(&opts)
                .unwrap()
                .session_soft_limit
                .is_none()
        );

        state.update(&stop, |g| {
            g.enabled = true;
            g.max_calls = MAX_CALLS;
            for i in 0..MAX_CALLS {
                g.admit(None)?;
                let answer = json!({"attempt_id":format!("a{i}"), "code": if i==0 {130} else {0}, "settled_at":1, "text":"\u{1}".repeat(ANSWER_BYTES)});
                g.calls.push(serde_json::from_value(json!({
                    "request_id":format!("q{i}"), "fingerprint":"f","target":"claude",
                    "task_id":"", "plan_id":"", "task_sha256":"", "result":answer,
                    "delivery":{"caller":"codex","session":address("a"),"background":true,
                    "initial":answer,"cancelled":false,"acknowledged":false}
                })).unwrap());
            }
            Ok(())
        }).unwrap();
        let mut g = state.read().unwrap();
        assert!(g.admit(None).is_err());
        let view = project(&g, "a");
        assert_eq!(view["sessionCharged"], MAX_CALLS);
        assert_eq!(view["unread"], MAX_CALLS - 1);
        assert_eq!(view["advisoryCapacity"], 0);
        g.enabled = false;
        state.retain_charges(&g).unwrap();
        state.retain_charges(&g).unwrap();
        let path = home.join(GRANT_DIR).join("history");
        let files = std::fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 1);
        std::fs::write(&files[0], "damaged").unwrap();
        assert!(state.retain_charges(&g).is_err());
        assert_eq!(state.read().unwrap().calls.len(), MAX_CALLS);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn orphaned_request_stays_charged_and_only_an_unclaimed_request_can_resume() {
        let root = super::super::tests::scratch();
        let repo = root.join("repo");
        let home = root.join("home");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .unwrap();
        let state = State::in_home(&home, &repo).unwrap();
        let stop = AtomicBool::new(false);
        let id = "pending";
        let mut grant = Grant {
            enabled: true,
            max_calls: 1,
            ..Default::default()
        };
        let mut expiry = Args::default();
        expiry.set_value("expires-at", "2000-01-01T00:00:00Z");
        assert!(grant.limits.overrides(&expiry).is_err());
        expiry.set_value("expires-at", "2300-01-01T00:00:00Z");
        grant.limits = grant.limits.overrides(&expiry).unwrap();
        assert!(grant.admit(None).is_ok());
        grant.limits.expires_at = Some(crate::seconds());
        assert!(grant.admit(None).is_err());
        assert!(preflight(grant.limits, "claude").is_err());
        let view = report(&repo, &grant, None);
        assert_eq!(view["remaining"], 0);
        assert_eq!(view["reasons"][0], "grant_expired");
        grant.limits = Limits::default();
        let mut call: Call = serde_json::from_value(json!({
            "request_id":id, "fingerprint":"f", "target":"codex",
            "task_id":"", "plan_id":"", "task_sha256":""
        }))
        .unwrap();
        let mut args = Args::default();
        if session(&args).unwrap() == storage::hash(b"") {
            args.set_value("session", "a");
        }
        args.set_flag("async");
        call.delivery = Some(Delivery::new(&args, "claude", "brief", None, &grant).unwrap());
        grant.calls.push(call);
        let mut child: Call =
            serde_json::from_value(serde_json::to_value(&grant.calls[0]).unwrap()).unwrap();
        child.request_id = "follow".into();
        child.delivery.as_mut().unwrap().parent = Some(id.into());
        assert_eq!(conversation(&grant, &child, &args).unwrap(), id);
        grant.calls[0].delivery.as_mut().unwrap().background = false;
        assert!(conversation(&grant, &child, &args).is_err());
        grant.calls[0].delivery.as_mut().unwrap().background = true;
        grant.calls[0].delivery.as_mut().unwrap().session = address("a");
        assert_eq!(project(&grant, "a")["sessionPending"], 1);
        assert_eq!(project(&grant, "")["sessionPending"], 0);
        grant.calls[0].delivery.as_mut().unwrap().session = storage::hash(b"unrelated");
        assert_eq!(project(&grant, "a")["sessionPending"], 0);
        assert_eq!(project(&grant, "a")["pending"], 1);
        observe_interrupted(&state, &mut grant);
        assert_eq!(status(&grant.calls[0]), "queued");
        let owner = state.lock(&request_lock(id), &stop).unwrap();
        grant.calls[0].delivery.as_mut().unwrap().queued.take();
        observe_interrupted(&state, &mut grant);
        assert_eq!(status(&grant.calls[0]), "running");
        grant.calls[0].delivery.as_mut().unwrap().cancelled = true;
        assert_eq!(status(&grant.calls[0]), "cancelling");
        assert!(active(&grant.calls[0]));
        grant.calls[0].delivery.as_mut().unwrap().cancelled = false;
        state
            .update(&stop, |g| {
                *g = grant;
                Ok(())
            })
            .unwrap();
        let mut grant = inspect(&state).unwrap();
        assert_eq!(status(&grant.calls[0]), "running");
        drop(owner);
        assert_eq!(status(&inspect(&state).unwrap().calls[0]), "unknown");
        assert!(!interrupted(&state.read().unwrap().calls[0]));
        observe_interrupted(&state, &mut grant);
        assert_eq!(status(&grant.calls[0]), "unknown");
        let view = report(&repo, &grant, None);
        assert_eq!(view["pending"], 1);
        let reasons = view["reasons"].as_array().unwrap();
        assert!(reasons.iter().any(|r| r == "outcome_unknown"));
        assert!(!reasons.iter().any(|r| r == "result_pending"));
        assert!(!queued(&grant.calls[0]));
        assert!(grant.admit(None).is_err());
        revoke(&state, &mut grant);
        assert!(!active(&grant.calls[0]));
        assert_eq!(status(&grant.calls[0]), "unknown");
        assert!(grant.admit(None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
