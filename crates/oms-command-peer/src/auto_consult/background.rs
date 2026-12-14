//! An optional outbox on the existing private checkout grant. Only the transition
//! from queued to claimed can return the brief to a supervised provider process.
use super::*;
use serde_json::{Value, json};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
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
    pub fn overrides(self, args: &Args) -> Result<Self> {
        Ok(Self {
            committed_only: args.has("committed-only"),
            allow_api: args.has("allow-api"),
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
    session: String,
    parent: Option<String>,
    pub background: bool,
    queued: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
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

pub(crate) fn session(args: &Args) -> Result<String> {
    let pi = std::env::var("OMS_AGENT").as_deref() == Ok("pi")
        || std::env::var("OMS_AGENT").as_deref() == Ok("codex")
            && std::env::var_os("OMS_CODEX_HARNESS_URL").is_some_and(|url| !url.is_empty());
    let host = if pi
        && let Ok(id) = std::env::var("OMS_PANEL_MAIN_ATTEMPT")
        && !id.is_empty()
    {
        format!("oms-pi-{id}")
    } else {
        [
            "OMS_SESSION_ID",
            "CODEX_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
            "AGY_SESSION",
        ]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default()
    };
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
    Ok(address(id))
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

pub(super) fn pending(grant: &Grant) -> usize {
    pending_for(grant, None)
}

fn pending_for(grant: &Grant, session: Option<&str>) -> usize {
    grant
        .calls
        .iter()
        .filter(|c| {
            c.result.is_none()
                && session.is_none_or(|s| c.delivery.as_ref().is_some_and(|d| d.session == s))
                && !c
                    .root_attempt_id
                    .as_deref()
                    .is_some_and(|id| root(grant, id).is_some())
        })
        .count()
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
        Some(r) if r.succeeded() => "done",
        Some(r) if r.code == 130 => "cancelled",
        Some(r) if r.code == 124 => "timed_out",
        Some(r) if r.code == 75 => "unknown",
        Some(_) => "failed",
        None if interrupted(call) => "unknown",
        None if delivery.is_some_and(|d| d.cancelled) => "cancelling",
        None if delivery.is_some_and(|d| d.queued.is_some()) => "queued",
        None if active(call) => "running",
        None => "unsettled",
    }
}
pub(super) fn receipt(call: &Call) -> Output {
    out(format!(
        "{}\n",
        json!({"request_id":call.request_id,"target":call.target,"status":status(call)})
    ))
}
pub(super) fn project(grant: &Grant, session: &str) -> Value {
    let mut ready = Vec::new();
    let hash = address(session);
    let calls = grant.calls.iter().map(|c| {
        let d = c.delivery.as_ref();
        if grant.enabled && !session.is_empty() && c.result.is_some()
            && d.is_some_and(|d| d.background && !d.acknowledged && !d.dismissed && d.session == hash) {
            ready.push(&c.request_id);
        }
        json!({"request_id":c.request_id,"caller":d.map(|d|&d.caller),"target":c.target,
          "parent":d.and_then(|d|d.parent.as_ref()),"status":status(c),"background":d.is_some_and(|d|d.background),"acknowledged":d.is_some_and(|d|d.acknowledged),"dismissed":d.is_some_and(|d|d.dismissed)})
    }).collect::<Vec<_>>();
    json!({"enabled":grant.enabled,"available":if grant.enabled{grant.max_calls.saturating_sub(grant.calls.len()+grant.held_returns().len())}else{0},
        "pending":pending(grant),"sessionPending":if session.is_empty(){0}else{pending_for(grant,Some(&hash))},
        "calls":calls,"ready":ready,
        "cooldownSeconds":grant.limits.cooldown_seconds,"limits":grant.limits})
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
    let path = relay_path(&address(session));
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
            let dir = repo.join(ops::RUN_ROOT).join(op);
            ops::status(&dir).0 == "done"
        })
        .collect()
}

/// Read-only session projection for lifecycle hooks and both panel transports.
/// Empty session IDs never receive notices. No prompt or result bytes escape.
pub fn collaboration(repo: &Path, session: &str) -> Value {
    let mut projection = match State::for_repo(repo).and_then(|s| s.read()) {
        Ok(grant) => project(&grant, session),
        Err(_) => Value::Null,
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
    let answer = call
        .result
        .as_ref()
        .ok_or_else(|| Error::new(2, "previous call has no result"))?;
    answer.validate_answer()?;
    Ok(Some((call, answer)))
}

// An explicit native account is not consent to switch to an API credential.
// Local CLI configuration and billing remain under the operator's control.
pub(super) fn preflight(limits: Limits, target: &str) -> Result<()> {
    // Grants require an exact model and a typed result, both unavailable
    // on ACP. Check before charging and again before claiming a queued call.
    let provider = target.split(':').next();
    if crate::providers::acp_selected(provider.unwrap_or_default())? {
        return fail("automatic consultation requires a model pin unavailable over ACP");
    }
    let keys: &[&str] = match provider {
        Some("codex") => &["OPENAI_API_KEY", "CODEX_API_KEY"],
        Some("claude") => &[
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ],
        Some("antigravity") => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        Some("pi") if limits.allow_api => &[],
        Some("pi") => {
            return fail("automatic Pi consultation requires operator consent for API billing");
        }
        _ => return fail("unknown consultation provider"),
    };
    if !limits.allow_api
        && keys
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty() && v != "0"))
    {
        return fail("automatic consultation with API billing requires operator consent");
    }
    Ok(())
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
    let target = if let Some(args) = request.filter(|_| pinned.is_none()) {
        let mut eligible: Vec<_> = candidates
            .filter(|raw| preflight(grant.limits, raw).is_ok())
            .collect();
        if eligible.len() < 2 {
            eligible.first().copied()
        } else {
            // Break equal health/quota ties without loading transcripts or
            // inferring a task type from prose. Grant order is the final tie.
            let prefer = std::env::var("OMS_CONSULT_PROVIDER").ok();
            let session = session(args)?;
            let prior = recent_target(grant, &session, args.get("task-id"));
            eligible.sort_by_key(|t| {
                (
                    prefer.as_deref() != t.split(':').next(),
                    prior != Some(t.as_str()),
                )
            });
            crate::providers::preferred_consultation(repo, &eligible)
        }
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
        settled_at: unix_seconds(),
        code: 130,
        text: "consultation cancelled".into(),
    }
}
pub(super) fn receive(
    state: &State,
    repo: &Path,
    args: &Args,
    context: &Context<'_>,
) -> Result<Output> {
    let id = args.required("request-id")?;
    let snapshot = state.read()?;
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
        if interrupted(call) {
            return Ok(receipt(call));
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
            return Ok(receipt(call));
        }
        if !grant.enabled {
            return fail("consultation grant disabled");
        }
        let Some(result) = call.result.as_ref() else {
            return Ok(receipt(call));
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
        Ok(render(result))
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
            dispatch.set_value(
                "print-timeout",
                format!("{}s", grant.limits.timeout_seconds),
            );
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
                    settled_at: unix_seconds(),
                    code: error.code,
                    text: "peer returned no usable answer".into(),
                })
            },
        );
        Ok(receipt(call))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
                Some(&Args::default()),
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
                Some(&Args::default())
            )
            .unwrap(),
            grant.targets[2]
        );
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
        assert!(!queued(&grant.calls[0]));
        assert!(grant.admit(None).is_err());
        revoke(&state, &mut grant);
        assert!(!active(&grant.calls[0]));
        assert_eq!(status(&grant.calls[0]), "unknown");
        assert!(grant.admit(None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
