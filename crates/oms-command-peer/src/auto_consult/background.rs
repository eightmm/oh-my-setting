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
            max_depth: args.limit("max-depth", self.max_depth, 1, 2)?,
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
    #[serde(default)]
    pub commit: Option<String>,
    cancelled: bool,
    acknowledged: bool,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    interrupted: bool,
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

fn session(args: &Args) -> Result<String> {
    let host = if std::env::var("OMS_AGENT").as_deref() == Ok("pi")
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
        let session = session(args)?;
        if args.has("async") && session == storage::hash(b"") {
            return fail("supply --session when the host has no session ID");
        }
        Ok(Self {
            caller: caller.into(),
            session,
            parent: origin
                .and_then(|o| {
                    grant.calls.iter().find(|c| {
                        c.result
                            .as_ref()
                            .is_some_and(|r| r.attempt_id == o.attempt_id)
                    })
                })
                .map(|c| c.request_id.clone())
                .or_else(|| args.has("follow-up").then(|| args.get("follow-up").into())),
            background: args.has("async"),
            commit: None,
            queued: args.has("async").then(|| question.to_owned()),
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
// inside a grant mutation. Read-only projections never acquire locks. The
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
          "parent":d.and_then(|d|d.parent.as_ref()),"status":status(c),"acknowledged":d.is_some_and(|d|d.acknowledged),"dismissed":d.is_some_and(|d|d.dismissed)})
    }).collect::<Vec<_>>();
    json!({"enabled":grant.enabled,"available":if grant.enabled{grant.max_calls.saturating_sub(grant.calls.len()+grant.held_returns().len())}else{0},
        "pending":grant.calls.iter().filter(|c|c.result.is_none()).count(),"calls":calls,"ready":ready,
        "cooldownSeconds":grant.limits.cooldown_seconds,"limits":grant.limits})
}
/// Read-only session projection for lifecycle hooks and both panel transports.
/// Empty session IDs never receive notices. No prompt or result bytes escape.
pub fn collaboration(repo: &Path, session: &str) -> Value {
    match State::for_repo(repo).and_then(|s| s.read()) {
        Ok(grant) => project(&grant, session),
        Err(_) => Value::Null,
    }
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
pub(super) fn billing(limits: Limits, target: &str) -> Result<()> {
    let keys: &[&str] = match target.split(':').next() {
        Some("codex") => &["OPENAI_API_KEY", "CODEX_API_KEY"],
        Some("claude") => &[
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ],
        Some("antigravity") => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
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

pub(super) fn select(
    grant: &Grant,
    repo: &Path,
    id: &str,
    caller: &str,
    requested: Option<&str>,
    prior: Option<(&Call, &Settlement)>,
    managed: bool,
) -> Result<String> {
    let previous = grant
        .calls
        .iter()
        .find(|c| c.request_id == id)
        .or_else(|| prior.map(|(c, _)| c));
    let candidates = grant.targets.iter().filter(|raw| {
        let provider = raw.split(':').next().unwrap_or("");
        provider != caller
            && requested.is_none_or(|r| r == provider)
            && previous.is_none_or(|c| c.target == **raw)
    });
    let target = if managed || previous.is_some() || requested.is_some() {
        candidates.into_iter().next()
    } else {
        let eligible: Vec<_> = candidates
            .filter(|raw| billing(grant.limits, raw).is_ok())
            .collect();
        if eligible.len() < 2 {
            eligible.first().copied()
        } else {
            crate::providers::preferred_consultation(repo, &eligible)
        }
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
    let _guard = state.lock(&request_lock(id), context.interrupted)?;
    let (target, question, mut dispatch) = state.update(context.interrupted, |grant| {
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
        billing(grant.limits, &call.target)?;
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
        Ok((call.target.clone(), question, dispatch))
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
        let result = invoke(
            &dispatch,
            repo,
            &target,
            &question,
            &Context {
                interrupted: stop,
                ..*context
            },
            None,
        );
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
        observe_interrupted(&state, &mut grant);
        assert_eq!(status(&grant.calls[0]), "queued");
        let owner = state.lock(&request_lock(id), &stop).unwrap();
        grant.calls[0].delivery.as_mut().unwrap().queued.take();
        observe_interrupted(&state, &mut grant);
        assert_eq!(status(&grant.calls[0]), "running");
        drop(owner);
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
