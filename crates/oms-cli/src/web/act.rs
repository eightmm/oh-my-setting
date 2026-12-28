//! What a login that was given for it may do. Each action is a function of the core, runs off
//! the loop to its end whether or not the browser is still there, and is kept in a log. The
//! run's record is the truth about it, and not the reply.
use super::{
    Server, api,
    http::{Refusal, Reply, told},
    login::{Door, Known, acts},
};
use hyper::{
    HeaderMap, Request, StatusCode,
    body::Incoming,
    header::{self, HeaderName},
};
use oms_core::{
    scrub,
    types::{Failure, FailureKind, RunStatus, Verdict},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::timeout,
};

const BODY: usize = 64 * 1024;
/// At once, and within a minute.
const PLACES: u32 = 4;
const MOST: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);
/// How long the end of the server waits for what is under way.
const LAST: Duration = Duration::from_secs(15);
/// From this size on the log begins anew, and the one before it is kept.
const LOG: u64 = 1024 * 1024;

pub struct Acts {
    places: Arc<Semaphore>,
    recent: Mutex<VecDeque<Instant>>,
    stopping: watch::Sender<bool>,
    /// `actions.jsonl`, written by one at a time.
    log: Mutex<PathBuf>,
}

#[derive(Clone, Copy)]
pub enum Verb {
    Cancel,
    Verdict,
}

/// The action that a path below `/api/v1/` stands for, and the run it is for.
pub fn verb(path: &str) -> Option<(Verb, &str)> {
    let (id, verb) = path.strip_prefix("runs/")?.split_once('/')?;
    let verb = match verb {
        "cancel" => Verb::Cancel,
        "verdict" => Verb::Verdict,
        _ => return None,
    };
    Some((verb, id))
}

/// An action with what was sent for it.
enum Act {
    Cancel,
    Verdict(Verdict),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// Of the verdicts there are, those that a user gives.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Judged {
    verdict: Said,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Said {
    Accepted,
    Rejected,
}

impl Verb {
    fn read(self, body: &[u8]) -> Result<Act, Refusal> {
        match self {
            Self::Cancel => parse(body, "{}").map(|Nothing {}| Act::Cancel),
            Self::Verdict => {
                let form = "{\"verdict\": \"accepted\" or \"rejected\"}";
                let said: Judged = parse(body, form)?;
                Ok(Act::Verdict(match said.verdict {
                    Said::Accepted => Verdict::Accepted,
                    Said::Rejected => Verdict::Rejected,
                }))
            }
        }
    }
}

fn parse<T: DeserializeOwned>(body: &[u8], form: &str) -> Result<T, Refusal> {
    // An array would pass for the fields in their order.
    let object = body.trim_ascii_start().starts_with(b"{");
    let read = object.then(|| serde_json::from_slice(body).ok()).flatten();
    read.ok_or_else(|| Refusal::bad(format!("expected {form}")))
}

impl Act {
    /// What the log says of it.
    fn line(&self) -> Value {
        match self {
            Self::Cancel => json!({"act": "cancel"}),
            Self::Verdict(verdict) => json!({"act": "verdict", "verdict": verdict}),
        }
    }
}

/// What came of an action, and with which status it is told.
type Done = Result<(StatusCode, Value), Refusal>;

pub async fn act(
    server: &Arc<Server>,
    door: Door,
    known: Known,
    verb: Verb,
    id: &str,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    allowed(server, door, &known, request.headers())?;
    let act = verb.read(&api::body(request, BODY).await?)?;
    api::of_run(server, id, |_, _| Ok(Value::Null)).await?;
    let place = server.acts.begin()?;
    let mut line = act.line();
    line["login"] = known.name.into();
    line["door"] = json!(door);
    line["run"] = id.into();
    let (server, id) = (server.clone(), id.to_string());
    let work = tokio::task::spawn_blocking(move || {
        let done = logged(&server, line, || run(&server, &id, &act));
        // Held until the reply is on its way: the server does not end before.
        (done, place)
    });
    // Whoever leaves drops this and not the work.
    let (done, _place) = work
        .await
        .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "unknown", e.to_string()))?;
    done.map(|(status, body)| told(status, body))
}

/// Whether this request may act. That it comes from no other page is known only if it says
/// so: a page on another port of this name is sent our cookie, and passes for the same site.
fn allowed(server: &Server, door: Door, known: &Known, headers: &HeaderMap) -> Result<(), Refusal> {
    let refused = |kind, why| Err(Refusal::new(StatusCode::FORBIDDEN, kind, why));
    if !server.control {
        let why = "this server only reads; start it with `oms web --control`";
        return refused("read_only", why);
    }
    if !acts(door) {
        let why = "on this system only a login through Tailscale may act";
        return refused("read_only", why);
    }
    if !known.control {
        let why = "this login only reads; `oms web link --control` prints one that may act";
        return refused("read_only", why);
    }
    // Which one it names was looked at for every request.
    let mut ours = headers.get_all(HeaderName::from_static("x-oms-act")).iter();
    let ours = ours.next().is_some_and(|v| v == "1") && ours.next().is_none();
    if !headers.contains_key(header::ORIGIN) || !ours {
        let why = "the request does not say which page sent it";
        return refused("wrong_origin", why);
    }
    Ok(())
}

impl Acts {
    pub fn new(dir: &Path) -> Self {
        Self {
            places: Arc::new(Semaphore::new(PLACES as usize)),
            recent: Mutex::default(),
            stopping: watch::Sender::default(),
            log: Mutex::new(dir.join("actions.jsonl")),
        }
    }

    fn begin(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        if *self.stopping.borrow() {
            return Err(Refusal::busy("the server stops"));
        }
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        while recent.front().is_some_and(|at| at.elapsed() >= MINUTE) {
            recent.pop_front();
        }
        if recent.len() == MOST {
            return Err(Refusal::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many",
                format!("more than {MOST} actions within a minute; wait a little"),
            ));
        }
        let place = self.places.clone().try_acquire_owned();
        let full = format!("{PLACES} actions are under way; wait for one to end");
        let place = place.map_err(|_| Refusal::busy(&full))?;
        recent.push_back(Instant::now());
        Ok(place)
    }

    /// Lets no action begin any more, and waits for those that did.
    pub async fn stop(&self) {
        self.stopping.send_replace(true);
        match timeout(LAST, self.places.acquire_many(PLACES)).await {
            Ok(Ok(all)) => all.forget(),
            _ => eprintln!("oms web: an action was still under way; look at its run"),
        }
    }

    /// Adds a line to the log.
    fn note(&self, line: &Value) -> std::io::Result<()> {
        let path = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        match fs::metadata(&*path) {
            Ok(meta) if meta.len() >= LOG => {
                fs::rename(&*path, path.with_file_name("actions.old.jsonl"))?;
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut options = fs::OpenOptions::new();
        let mut log = options.append(true).create(true).mode(0o600).open(&*path)?;
        log.write_all(format!("{line}\n").as_bytes())
    }
}

/// Does something between two lines of the log, and not at all without the first.
fn logged(server: &Server, mut line: Value, run: impl FnOnce() -> Done) -> Done {
    line["at"] = oms_core::now().into();
    line["step"] = "begun".into();
    server.acts.note(&line).map_err(|e| {
        let why = format!("the action log could not be written, so nothing was done: {e}");
        Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "unknown", why)
    })?;
    let done = run();
    line["at"] = oms_core::now().into();
    line["step"] = "ended".into();
    match &done {
        Ok((_, body)) => line["result"] = body["result"].clone(),
        Err(e) => {
            line["result"] = "failed".into();
            line["message"] = scrub::redact(&e.message).into();
        }
    }
    if let Err(e) = server.acts.note(&line) {
        eprintln!("oms web: the action log could not be written: {e}");
    }
    server.board.changed();
    done
}

/// A refusal of the core, whose words stay as they are.
fn refused(e: Failure) -> Refusal {
    let status = match e.kind {
        FailureKind::InvalidRequest => {
            return Refusal::new(StatusCode::CONFLICT, "refused", e.message);
        }
        FailureKind::LimitReached | FailureKind::Timeout => return Refusal::busy(&e.message),
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    Refusal {
        status,
        kind: json!(e.kind),
        message: e.message,
    }
}

fn run(server: &Server, id: &str, act: &Act) -> Done {
    match act {
        Act::Cancel => cancel(server, id),
        Act::Verdict(verdict) => judge(server, id, *verdict),
    }
}

/// Asks the owner of a run to stop it: when it has, its record says so.
fn cancel(server: &Server, id: &str) -> Done {
    let manager = &server.manager;
    let mut run = manager.get(id).map_err(refused)?;
    let orphaned = run.status == RunStatus::Orphaned;
    if run.status.is_live() {
        run = manager.cancel(id).map_err(refused)?;
    }
    let body = match run.status.is_live() {
        true if orphaned => json!({"result": "orphaned"}),
        true => json!({"result": "requested"}),
        false => json!({"result": "ended", "status": run.status}),
    };
    Ok((StatusCode::OK, body))
}

/// Of two that decide at once, or one who saw an old page, the first counts.
fn judge(server: &Server, id: &str, verdict: Verdict) -> Done {
    let result = match server.manager.judge_open(id, verdict) {
        Ok(_) => "recorded",
        Err(e) => {
            let now = server.manager.get(id);
            if !now.is_ok_and(|run| run.verdict == Some(verdict)) {
                return Err(refused(e));
            }
            "already"
        }
    };
    let body = json!({"result": result, "verdict": verdict});
    Ok((StatusCode::OK, body))
}
