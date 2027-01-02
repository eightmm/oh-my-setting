//! What a login that was given for it may do. Each action is a function of the core, runs off
//! the loop to its end whether or not the browser is still there, and is kept in a log. The
//! run's record is the truth about it, and not the reply. Some are for no run: to look at a
//! machine now, to open Pi in a project, to write to a conversation in Pi, which is asked
//! for it (see `talk`), and to ask what to do next (see `today`).
use super::{
    Server, api,
    http::{Refusal, Reply, told},
    login::{Door, Known, acts},
    project, talk, today,
};
use super::{console, studio};
use crate::session;
use hyper::{
    HeaderMap, Request, StatusCode,
    body::Incoming,
    header::{self, HeaderName},
};
use oms_core::{
    config::{Config, Paths},
    history::{self, Kind},
    machines,
    projects::registry::{self, Change, Presence, Row},
    provider::pi,
    remote, scrub,
    store::Store,
    types::{Action, Failure, FailureKind, RunRecord, RunStatus, Verdict},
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
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::timeout,
};

const BODY: usize = 64 * 1024;
/// A chat message or clipboard paste can double in size when JSON-escaped.
const SEND_BODY: usize = 2 * talk::MESSAGE + BODY;
/// At once, and within a minute.
const PLACES: u32 = 4;
const MOST: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);
/// Names in one request; more are asked for as all of them.
const FILES: usize = 200;
/// A machine whose file system hangs gives no answer and keeps the connection.
const STOP: Duration = Duration::from_secs(150);
/// Longer than another session of OMS may look at the same one first, and then we.
const LOOK: Duration = Duration::from_secs(120);
/// For tmux to begin a session.
const OPEN: Duration = Duration::from_secs(10);
/// How long the end of the server waits for what is under way.
const LAST: Duration = Duration::from_secs(15);
/// From this size on the log begins anew, and the one before it is kept.
const LOG: u64 = 1024 * 1024;

pub struct Acts {
    places: Arc<Semaphore>,
    recent: Mutex<VecDeque<Instant>>,
    keys: Mutex<VecDeque<Instant>>,
    stopping: watch::Sender<bool>,
    /// One machine is looked at at a time.
    look: Semaphore,
    /// And one session begun.
    open: Arc<Semaphore>,
    /// `actions.jsonl`, written by one at a time.
    log: Mutex<PathBuf>,
    studio: Semaphore,
    marks: PathBuf,
    direct: super::direct::Previews,
}

#[derive(Clone, Copy)]
pub enum Verb {
    PiLogin,
    SignIns,
    Cancel,
    Stop,
    Verdict,
    Apply,
    Look,
    Tell,
    /// To a conversation, and the end of its turn.
    Send,
    Halt,
    Rename,
    Queue,
    Push,
    Finish(&'static str),
    Models,
    Swarm,
    Choose,
    Undo,
    Answer,
    Terminal,
    Studio,
    Direct,
    Open,
    Add,
    Listing(Listing),
    Today,
}

#[derive(Clone, Copy)]
pub enum Listing {
    Archive(bool),
    Pin(bool),
}

/// The action that a path below `/api/v1/` stands for, and the run, machine, project or
/// conversation it is for.
pub fn verb(path: &str) -> Option<(Verb, &str)> {
    if let Some(name) = path.strip_prefix("machines/") {
        return Some((Verb::Look, name.strip_suffix("/look")?));
    }
    if path == "pi/login" {
        return Some((Verb::PiLogin, ""));
    }
    if path == "pi/sign-ins" {
        return Some((Verb::SignIns, ""));
    }
    if path == "projects/add" {
        return Some((Verb::Add, ""));
    }
    if let Some(rest) = path.strip_prefix("projects/") {
        let (id, verb) = rest.split_once('/')?;
        let verb = match verb {
            "terminal" => Verb::Terminal,
            "studio" => Verb::Studio,
            "direct" => Verb::Direct,
            "open" => Verb::Open,
            "undo" => Verb::Undo,
            "archive" | "unarchive" => Verb::Listing(Listing::Archive(verb == "archive")),
            "pin" | "unpin" => Verb::Listing(Listing::Pin(verb == "pin")),
            _ => return None,
        };
        return Some((verb, id));
    }
    if let Some(rest) = path.strip_prefix("sessions/") {
        return match rest.split_once('/')? {
            (id, "send") => Some((Verb::Send, id)),
            (id, "stop") => Some((Verb::Halt, id)),
            (id, "rename") => Some((Verb::Rename, id)),
            (id, "queue") => Some((Verb::Queue, id)),
            (id, "push") => Some((Verb::Push, id)),
            (id, "close") => Some((Verb::Finish("close"), id)),
            (id, "delete") => Some((Verb::Finish("delete"), id)),
            (id, "reload") => Some((Verb::Finish("reload"), id)),
            (id, "models") => Some((Verb::Models, id)),
            (id, "swarm") => Some((Verb::Swarm, id)),
            (id, "choose") => Some((Verb::Choose, id)),
            (id, "answer") => Some((Verb::Answer, id)),
            _ => None,
        };
    }
    let (id, verb) = path.strip_prefix("runs/")?.split_once('/')?;
    let verb = match verb {
        "cancel" => Verb::Cancel,
        "stop" => Verb::Stop,
        "verdict" => Verb::Verdict,
        "apply" => Verb::Apply,
        "tell" => Verb::Tell,
        _ => return None,
    };
    Some((verb, id))
}

/// An action with what was sent for it.
enum Act {
    PiLogin(String),
    SignIns(Option<&'static str>),
    Cancel,
    Stop,
    Verdict(Verdict),
    Apply(Apply),
    Undo(Undo),
    Look(Check),
    Tell(talk::Instruction),
    Send(talk::Message),
    Halt(talk::Turn),
    Rename(talk::Rename),
    Queue(talk::Queue),
    Push(talk::Push),
    Finish(talk::Turn, &'static str),
    Models,
    Swarm(talk::Swarm),
    Choose(talk::Choice),
    Answer(talk::Answer),
    Terminal(console::Action),
    Direct(super::direct::Request),
    Studio(studio::Request),
    /// Whether another Pi is asked for, beside one that is open there.
    Open(Opening),
    Add(String),
    Listing(Listing),
    Today,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    #[serde(default)]
    automatic: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Opening {
    #[serde(default)]
    fresh: bool,
    /// The key profile that is to pay for it; the press of the user names it.
    #[serde(default)]
    confirm_paid_provider: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    directory: String,
}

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

/// Some files of a patch or all, as the page showed it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    /// What `/runs/{id}` said.
    project: Option<String>,
    /// What `/runs/{id}/patch` said.
    tree: String,
    files: Option<Vec<String>>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Undo {
    change: String,
    before: String,
    tree: String,
    dry_run: bool,
}

impl Apply {
    fn sound(&self) -> bool {
        let hash = |t: &str| matches!(t.len(), 40 | 64) && t.bytes().all(|b| b.is_ascii_hexdigit());
        // The core takes none for all of them.
        let some = |f: &Vec<String>| (1..=FILES).contains(&f.len());
        hash(&self.tree) && self.files.as_ref().is_none_or(some)
    }
}

impl Verb {
    fn read(self, body: &[u8]) -> Result<Act, Refusal> {
        match self {
            Self::Cancel => parse(body, "{}").map(|Nothing {}| Act::Cancel),
            Self::Stop => parse(body, "{}").map(|Nothing {}| Act::Stop),
            Self::Look => parse(body, "{automatic?: boolean}").map(Act::Look),
            Self::Add => {
                parse(body, "a project directory").map(|Folder { directory }| Act::Add(directory))
            }
            Self::Direct => parse(body, "a direct task or its confirmation").map(Act::Direct),
            Self::Open => {
                let form = "{\"fresh\": true or false, or none}";
                parse(body, form).map(Act::Open)
            }
            Self::Today => parse(body, "{}").map(|Nothing {}| Act::Today),
            Self::SignIns => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Check {
                    #[serde(default)]
                    api_provider: String,
                }
                let Check { api_provider } = parse(body, "a Pi API provider")?;
                if api_provider.is_empty() {
                    Ok(Act::SignIns(None))
                } else {
                    pi::key_provider(&api_provider)
                        .map(|id| Act::SignIns(Some(id)))
                        .ok_or_else(|| Refusal::bad("unsupported Pi API provider"))
                }
            }
            Self::PiLogin => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Login {
                    provider: String,
                }
                let Login { provider: id } = parse(body, "a Pi login name")?;
                if matches!(
                    id.as_str(),
                    "openai-codex" | "google-ai-ultra" | "anthropic" | "pending"
                ) || id
                    .strip_suffix("-shared")
                    .and_then(pi::key_provider)
                    .is_some()
                    || id
                        .strip_suffix("-console")
                        .and_then(pi::profile_provider)
                        .is_some()
                {
                    Ok(Act::PiLogin(id))
                } else {
                    Err(Refusal::bad("unsupported Pi login"))
                }
            }
            Self::Studio => parse(body, "a workspace action").map(Act::Studio),
            Self::Terminal => {
                let action: console::Action = parse(body, "a terminal action")?;
                action.check()?;
                Ok(Act::Terminal(action))
            }
            Self::Listing(change) => parse(body, "{}").map(|Nothing {}| Act::Listing(change)),
            Self::Verdict => {
                let form = "{\"verdict\": \"accepted\" or \"rejected\"}";
                let said: Judged = parse(body, form)?;
                Ok(Act::Verdict(match said.verdict {
                    Said::Accepted => Verdict::Accepted,
                    Said::Rejected => Verdict::Rejected,
                }))
            }
            Self::Undo => {
                let form = "the change, before, tree and dry_run";
                let undo: Undo = parse(body, form)?;
                let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
                if !undo
                    .change
                    .split_once("-c")
                    .is_some_and(|(key, c)| key.len() == 16 && hex(key) && c.len() <= 16 && hex(c))
                    || ![&undo.tree, &undo.before]
                        .iter()
                        .all(|s| matches!(s.len(), 40 | 64) && hex(s))
                {
                    return Err(expected(form));
                }
                Ok(Act::Undo(undo))
            }
            Self::Apply => {
                let form = "{\"project\": ID, \"tree\": TREE, \"files\": 1 to 200 names, or none \
                            for all, \"dry_run\": true or false}";
                let apply: Apply = parse(body, form)?;
                match apply.sound() {
                    true => Ok(Act::Apply(apply)),
                    false => Err(expected(form)),
                }
            }
            Self::Tell => {
                let form = "{\"id\": 32 hex digits, \"text\": TEXT}";
                let what: talk::Instruction = parse(body, form)?;
                what.read()?.map(Act::Tell).ok_or_else(|| expected(form))
            }
            Self::Send => {
                let form = "{\"id\": 32 hex digits, \"text\": TEXT, \"when\": \"now\" or \"after\", \
                            \"first\": {\"boot\": BOOT, \"age\": SECONDS}, or none, \
                            \"pictures\": 1 to 6 names, or none, \
                            \"files\": 1 to 6 of {\"id\", \"name\"}, or none; \
                            6 with the pictures at most}";
                let what: talk::Message = parse(body, form)?;
                what.read()?.map(Act::Send).ok_or_else(|| expected(form))
            }
            Self::Models => parse(body, "{}").map(|Nothing {}| Act::Models),
            Self::Swarm => parse::<talk::Swarm>(body, "a board request")?
                .checked()
                .map(Act::Swarm),
            Self::Choose => {
                let form = "a session model and optional effort";
                let choice: talk::Choice = parse(body, form)?;
                choice
                    .valid()
                    .then_some(Act::Choose(choice))
                    .ok_or_else(|| expected(form))
            }
            Self::Answer => {
                let form = "an open question, turn, boot and yes or no";
                let answer: talk::Answer = parse(body, form)?;
                answer
                    .valid()
                    .then_some(Act::Answer(answer))
                    .ok_or_else(|| expected(form))
            }
            Self::Push => parse::<talk::Push>(body, "a push subscription").map(Act::Push),
            Self::Queue => parse::<talk::Queue>(body, "a Pi queue")?
                .checked()
                .map(Act::Queue),
            Self::Rename => parse::<talk::Rename>(body, "a turn, previous name and new name")?
                .checked()
                .map(Act::Rename),
            Self::Finish(op) => {
                let what: talk::Turn = parse(body, "an idle session turn and boot")?;
                Ok(Act::Finish(what.checked()?, op))
            }
            Self::Halt => {
                let what: talk::Turn = parse(body, "{\"turn\": NUMBER, \"boot\": BOOT}")?;
                what.checked().map(Act::Halt)
            }
        }
    }
}

fn parse<T: DeserializeOwned>(body: &[u8], form: &str) -> Result<T, Refusal> {
    // An array would pass for the fields in their order.
    let object = body.trim_ascii_start().starts_with(b"{");
    let read = object.then(|| serde_json::from_slice(body).ok()).flatten();
    read.ok_or_else(|| expected(form))
}

fn expected(form: &str) -> Refusal {
    Refusal::bad(format!("expected {form}"))
}

impl Act {
    /// What the log says of it.
    fn line(&self) -> Value {
        match self {
            Self::Cancel => json!({"act": "cancel"}),
            Self::Stop => json!({"act": "stop"}),
            Self::Look(check) => json!({"act": "look", "automatic": check.automatic}),
            Self::Direct(req) => json!({"act":"direct", "operation":req.name()}),
            Self::Open(req) => {
                json!({"act": if req.confirm_paid_provider.is_some() {"open_console_api"} else {"open"}})
            }
            Self::Add(_) => json!({"act": "add_project"}),
            Self::Today => json!({"act": "today"}),
            Self::SignIns(_) => json!({"act": "pi_sign_ins"}),
            Self::PiLogin(id) => json!({"act":"pi_login", "operation":id}),
            Self::Studio(req) => json!({"act":"studio", "operation": req.name()}),
            Self::Terminal(what) => json!({"act": "terminal", "what": match what {
                console::Action::Open { .. } => "open",
                console::Action::Attach { .. } => "attach",
                console::Action::Close { .. } | console::Action::End { .. } => "close",
                console::Action::Paste { .. } => "paste",
                // Not logged.
                _ => "look or type",
            }}),
            Self::Listing(Listing::Archive(yes)) => {
                json!({"act": if *yes { "archive" } else { "unarchive" }})
            }
            Self::Listing(Listing::Pin(yes)) => json!({"act": if *yes { "pin" } else { "unpin" }}),
            Self::Verdict(verdict) => json!({"act": "verdict", "verdict": verdict}),
            Self::Undo(undo) => {
                json!({"act":"undo","change":undo.change,"tree":undo.tree,"dry_run":undo.dry_run})
            }
            Self::Apply(apply) => {
                let files = apply.files.as_ref().map(Vec::len);
                json!({"act": "apply", "tree": apply.tree, "files": files})
            }
            Self::Tell(what) => json!({"act": "tell", "id": what.id, "bytes": what.text.len()}),
            Self::Send(what) => json!({"act": "send", "id": what.id, "bytes": what.text.len()}),
            Self::Finish(what, op) => json!({"act": op, "turn": what.turn}),
            Self::Halt(what) => json!({"act": "stop", "turn": what.turn}),
            Self::Push(_) => json!({"act":"push"}),
            Self::Queue(_) => json!({"act":"queue"}),
            Self::Rename(what) => json!({"act":"rename", "turn":what.at.turn}),
            Self::Models => json!({"act": "models"}),
            Self::Swarm(_) => json!({"act": "swarm"}),
            Self::Choose(_) => json!({"act": "choose"}),
            Self::Answer(_) => json!({"act": "answer"}),
        }
    }
}

/// What came of an action, and with which status it is told.
pub type Done = Result<(StatusCode, Value), Refusal>;

pub async fn act(
    server: &Arc<Server>,
    door: Door,
    known: Known,
    verb: Verb,
    id: &str,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    allowed(server, door, &known, request.headers())?;
    if matches!(
        verb,
        Verb::PiLogin | Verb::Terminal | Verb::Studio | Verb::Push | Verb::Finish(_) | Verb::Add
    ) && !(server.terminal && known.terminal)
    {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "terminal_required",
            if server.owner.is_some() {
                "a control login through the owner's Tailscale account is required"
            } else {
                "a separate terminal login is required"
            },
        ));
    }
    let most = match verb {
        Verb::Send | Verb::Queue | Verb::Terminal | Verb::Direct => SEND_BODY,
        _ => BODY,
    };
    let body = api::body(request, most).await?;
    let act = verb.read(&body)?;
    if matches!(act, Act::Direct(_)) {
        console::authorised(server, &known)?;
    }
    if body.len() > BODY
        && !matches!(
            act,
            Act::Send(_)
                | Act::Queue(_)
                | Act::Direct(
                    super::direct::Request::Preview { .. }
                        | super::direct::Request::Board { post: Some(_) }
                )
                | Act::Terminal(console::Action::Paste { .. })
        )
    {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "the request is larger than 64 KiB",
        ));
    }
    let of = match act {
        // It is for all projects.
        Act::Today | Act::SignIns(_) | Act::PiLogin(_) | Act::Add(_) => None,
        Act::Look(_) => {
            let name = id.to_string();
            // Only the configuration names a machine, never a page.
            let known = api::reading(server, move |_| {
                Ok(settings()?.machines.contains_key(&name))
            });
            if !known.await? {
                return Err(Refusal::missing(format!("unknown machine `{id}`")));
            }
            Some("machine")
        }
        // Whether it is open is asked when something is sent to it, and not before.
        Act::Send(_)
        | Act::Halt(_)
        | Act::Rename(_)
        | Act::Queue(_)
        | Act::Push(_)
        | Act::Finish(..)
        | Act::Answer(_)
        | Act::Models
        | Act::Swarm(_)
        | Act::Choose(_) => {
            talk::known(id)?;
            Some("session")
        }
        Act::Open(_)
        | Act::Direct(_)
        | Act::Studio(_)
        | Act::Listing(_)
        | Act::Undo(_)
        | Act::Terminal(console::Action::Open { .. } | console::Action::Attach { .. }) => {
            project::project(server, id).await?;
            Some("project")
        }
        Act::Terminal(_)
            if id.len() == 9
                && id.starts_with('p')
                && id[1..].bytes().all(|c| c.is_ascii_hexdigit()) =>
        {
            Some("project")
        }
        Act::Terminal(_) => return Err(Refusal::bad("expected a project id")),
        _ => {
            api::of_run(server, id, |_, _| Ok(Value::Null)).await?;
            Some("run")
        }
    };
    use console::Action::{History, Paste, Resize, Scroll, Shells, Type, View};
    let screen = matches!(
        act,
        Act::Models | Act::Terminal(Shells {} | View { .. } | History { .. })
    );
    let place = if screen {
        server
            .reads
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::busy("too many reads"))?
    } else {
        let typing = matches!(
            act,
            Act::Terminal(Type { .. } | Paste { .. } | Resize { .. } | Scroll { .. })
        );
        server.acts.begin(typing)?
    };
    let mut line = act.line();
    line["login"] = known.name.clone().into();
    line["door"] = json!(door);
    if let Some(of) = of {
        line[of] = id.into();
    }
    let (server, id) = (server.clone(), id.to_string());
    let work = tokio::task::spawn_blocking(move || {
        let run = || Handle::current().block_on(run(&server, &id, &act, &known));
        let done = match &act {
            // It changes nothing.
            Act::Apply(apply) if apply.dry_run => run(),
            _ if screen => run(),
            // Keys come many in a second, and what they do is not said here anyway.
            Act::Terminal(Type { .. } | Resize { .. } | Scroll { .. }) => run(),
            _ => logged(&server, line, run),
        };
        // Held until the reply is on its way: the server does not end before.
        (done, place)
    });
    // Whoever leaves drops this and not the work.
    let (done, _place) = work
        .await
        .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "unknown", e.to_string()))?;
    done.map(|(status, body)| told(status, body))
}

/// The place of an action that is told here only of what it takes.
pub fn begin(
    server: &Server,
    door: Door,
    known: &Known,
    headers: &HeaderMap,
) -> Result<OwnedSemaphorePermit, Refusal> {
    allowed(server, door, known, headers)?;
    server.acts.begin(false)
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
            keys: Mutex::default(),
            stopping: watch::Sender::default(),
            look: Semaphore::new(1),
            open: Arc::new(Semaphore::new(1)),
            log: Mutex::new(dir.join("actions.jsonl")),
            studio: Semaphore::new(1),
            marks: dir.join("reading.json"),
            direct: Default::default(),
        }
    }

    fn begin(&self, typing: bool) -> Result<OwnedSemaphorePermit, Refusal> {
        if *self.stopping.borrow() {
            return Err(Refusal::busy("the server stops"));
        }
        // Interactive input is batched at the keyboard, not one action per command.
        // Opening a new pane still uses the ordinary admission and audit path.
        let (queue, period, limit) = if typing {
            (&self.keys, Duration::from_secs(1), 60)
        } else {
            (&self.recent, MINUTE, MOST)
        };
        let mut recent = queue.lock().unwrap_or_else(PoisonError::into_inner);
        while recent.front().is_some_and(|at| at.elapsed() >= period) {
            recent.pop_front();
        }
        if recent.len() >= limit {
            return Err(Refusal::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many",
                if typing {
                    "too many terminal inputs; check the screen before continuing".to_string()
                } else {
                    format!("more than {MOST} actions within a minute; wait a little")
                },
            ));
        }
        let place = self.places.clone().try_acquire_owned();
        let full = format!("{PLACES} actions are under way; wait for one to end");
        let place = place.map_err(|_| Refusal::busy(&full))?;
        recent.push_back(Instant::now());
        Ok(place)
    }

    /// Lets no action begin any more, breaks off what waits for another machine, and waits
    /// for the others.
    pub async fn stop(&self) {
        self.stopping.send_replace(true);
        match timeout(LAST, self.places.acquire_many(PLACES)).await {
            Ok(Ok(all)) => all.forget(),
            _ => eprintln!("oms web: an action was still under way; look at its run"),
        }
        self.direct.stop().await;
    }

    /// Once the server is to end.
    pub async fn stopped(&self) {
        // Its sender is here as long as this is.
        let _ = self.stopping.subscribe().wait_for(|now| *now).await;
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
    // Pi may repeat what it was sent, and nobody's words are kept here.
    let talks = line["session"].is_string()
        || line["act"] == "direct"
        || line["act"] == "tell"
        || line["act"] == "terminal"
        || line["act"] == "add_project"
        || line["act"] == "studio";
    match &done {
        Ok((_, body)) => line["result"] = body["result"].clone(),
        Err(e) => {
            let unsure = e.status == StatusCode::GATEWAY_TIMEOUT;
            line["result"] = if unsure { "unknown" } else { "failed" }.into();
            line["message"] = match talks {
                true => e.kind.clone(),
                false => scrub::redact(&e.message).into(),
            };
        }
    }
    if let Err(e) = server.acts.note(&line) {
        eprintln!("oms web: the action log could not be written: {e}");
    }
    // A conversation is no part of what the board shows.
    if line["session"].is_null() && line["act"] != "terminal" {
        server.board.changed();
    }
    done
}

/// A refusal of the core, whose words stay as they are.
pub fn refused(e: Failure) -> Refusal {
    let status = match e.kind {
        FailureKind::InvalidRequest => {
            return Refusal::new(StatusCode::CONFLICT, "refused", e.message);
        }
        FailureKind::LimitReached | FailureKind::Timeout => return Refusal::busy(&e.message),
        FailureKind::TransportError | FailureKind::AuthRequired => StatusCode::BAD_GATEWAY,
        // It was asked for, and may have been done.
        FailureKind::Interrupted => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    Refusal {
        status,
        kind: json!(e.kind),
        message: e.message,
    }
}

async fn run(server: &Arc<Server>, id: &str, act: &Act, login: &Known) -> Done {
    match act {
        Act::Terminal(request) => server.consoles.run(server, login, id, request).await,
        Act::Cancel => cancel(server, id).await,
        Act::Stop => stop(server, id).await,
        Act::Verdict(verdict) => judge(server, id, *verdict),
        Act::Apply(what) => apply(server, id, what).await,
        Act::Undo(what) => undo(server, id, what).await,
        Act::Look(check) => look(server, id, check.automatic).await,
        Act::Tell(what) => talk::tell(server, id, what).await,
        Act::Send(what) => talk::send(server, id, what).await,
        Act::Halt(what) => talk::stop(server, id, what).await,
        Act::Rename(what) => talk::rename(server, id, what).await,
        Act::Queue(what) => talk::queue(server, id, what).await,
        Act::Push(what) => talk::push(server, id, what).await,
        Act::Finish(what, op) => talk::finish(server, id, what, op).await,
        Act::Models => talk::models(server, id, None).await,
        Act::Swarm(what) => talk::swarm(server, id, what).await,
        Act::Choose(choice) => talk::models(server, id, Some(choice)).await,
        Act::Answer(answer) => talk::answer(server, id, answer, login).await,
        Act::Add(directory) => {
            let entry = registry::register(&server.manager.store, directory, oms_core::now())
                .map_err(refused)?;
            Ok((
                StatusCode::OK,
                json!({"result":"registered", "id":entry.id}),
            ))
        }
        Act::Direct(req) => server.acts.direct.run(server, login, id, req).await,
        Act::Open(req) => {
            let provider = req.confirm_paid_provider.as_deref();
            if let Some(provider) = provider {
                console::authorised(server, login)?;
                if pi::profile_provider(provider).is_none() {
                    return Err(Refusal::bad("unsupported Pi API profile"));
                }
                let paths = Paths::from_env().map_err(refused)?;
                let cfg = Config::load(&paths).map_err(refused)?;
                if !req.fresh
                    || !pi::console_allowed(&cfg, provider)
                    || pi::console_state(&cfg, &paths, provider).await != Some("api_key")
                {
                    return Err(Refusal::bad(
                        "a new session, a Pi API key and paid main permission are required",
                    ));
                }
                console::authorised(server, login)?;
            }
            open(server, id, req.fresh, provider).await
        }
        Act::Listing(change) => listing(server, id, *change).await,
        Act::Today => today::ask(server),
        Act::PiLogin(id) => {
            console::authorised(server, login)?;
            pi_login(server, login, id).await
        }
        Act::SignIns(selected) => {
            let paths = Paths::from_env().map_err(refused)?;
            let cfg = Config::load(&paths).map_err(refused)?;
            let provider = selected.unwrap_or("anthropic");
            let slots = pi::key_slots(&cfg, &paths, *selected).await;
            let mut result = json!({"api_provider":provider,"console":slots[provider][0],"key_slots":slots,"console_allowed":pi::console_allowed(&cfg, provider)});
            let (states, shared) = pi::sign_ins(&cfg, &paths, *selected).await;
            result["shared"] = json!(shared);
            if selected.is_none() {
                result["states"] = states;
                result["key_providers"] = json!(pi::KEY_PROVIDERS);
            }
            Ok((StatusCode::OK, result))
        }
        Act::Studio(req) => {
            let _permit = server
                .acts
                .studio
                .try_acquire()
                .map_err(|_| Refusal::busy("another workspace operation is running"))?;
            studio::run(&root(server, id)?, &server.acts.marks, req).await
        }
    }
}

// Only the official CLI sees login I/O. Its private terminal is never a web shell.
async fn pi_login(server: &Server, owner: &Known, id: &str) -> Done {
    use oms_core::provider::Kind;
    let paths = Paths::from_env().map_err(refused)?;
    let cfg = Config::load(&paths).map_err(refused)?;
    let pi = cfg.provider("pi");
    if pi.enabled == Some(false) || pi.home.is_some() {
        return Err(Refusal::bad("default Pi login unavailable"));
    }
    let mut cmd = tokio::process::Command::new("tmux");
    cmd.current_dir(&paths.state)
        .env_remove("TMUX")
        .args(["-f", "/dev/null", "-S"])
        .arg(paths.state.join("pi-auth.sock"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if id == "pending" {
        cmd.args(["has-session", "-t", "=pi-auth"]);
    } else {
        let program = Kind::Pi
            .find(&cfg)
            .ok_or_else(|| Refusal::bad("Pi unavailable"))?;
        cmd.args([
            "new-session",
            "-d",
            "-s",
            "pi-auth",
            "-x",
            "110",
            "-y",
            "32",
            "--",
            "timeout",
            "-k",
            "5s",
            "300s",
        ])
        .arg(program);
        if let Some(profile) = id.strip_suffix("-console") {
            let provider = pi::profile_provider(profile)
                .ok_or_else(|| Refusal::bad("invalid Pi key profile"))?;
            let login = pi::console_login(&cfg, &paths, profile, true)
                .ok_or_else(|| Refusal::bad("private Pi profile unavailable"))?;
            let env = oms_core::billing::worker_env(
                &cfg,
                &login,
                oms_core::process::own_env().into_iter(),
            );
            cmd.env_clear().envs(env).env_remove("TMUX").args([
                "auth",
                "login",
                provider,
                "--api-key",
            ]);
        } else if let Some(provider) = id.strip_suffix("-shared") {
            if pi::sign_ins(&cfg, &paths, Some(provider)).await.1 != Some("empty") {
                return Err(Refusal::bad(
                    "Pi already has a login or its status is unknown",
                ));
            }
            console::authorised(server, owner)?;
            cmd.args(["auth", "login", provider, "--api-key"]);
        } else {
            cmd.args(["auth", "login", id, "--no-browser"]);
        }
    }
    let started = timeout(Duration::from_secs(4), cmd.status())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Refusal::busy("Pi login terminal unavailable"))?
        .success();
    if !started && id != "pending" {
        return Err(Refusal::busy(
            "Pi login not started; check for a pending login",
        ));
    }
    Ok((StatusCode::OK, json!({"pending":started})))
}

/// Asks the owner of a run to stop it: when it has, its record says so.
async fn cancel(server: &Server, id: &str) -> Done {
    let manager = server.manager.clone();
    let mut run = manager.get(id).map_err(refused)?;
    let orphaned = run.status == RunStatus::Orphaned;
    if run.status.is_live() {
        // It waits while the worker cleans up, and others are served meanwhile.
        let id = id.to_string();
        let done = tokio::task::spawn_blocking(move || manager.cancel(&id)).await;
        run = done
            .map_err(|e| refused(Failure::new(FailureKind::Unknown, e.to_string())))?
            .map_err(refused)?;
    }
    let body = match run.status.is_live() {
        true if orphaned => json!({"result": "orphaned"}),
        true => json!({"result": "requested"}),
        false => json!({"result": "ended", "status": run.status}),
    };
    Ok((StatusCode::OK, body))
}

/// The configuration as it is now: a machine can have been added or switched off since this
/// server started.
pub fn settings() -> Result<Config, Refusal> {
    let cfg = Paths::from_env().and_then(|paths| Config::load(&paths));
    cfg.map_err(refused)
}

/// What another machine answers, or why nobody waits for it any more.
async fn answer<T>(
    server: &Server,
    name: &str,
    most: Duration,
    ask: impl Future<Output = T>,
) -> Result<T, String> {
    tokio::select! {
        done = timeout(most, ask) => done.map_err(|_| {
            format!("{name} did not answer within {} s", most.as_secs())
        }),
        () = server.acts.stopped() => {
            Err(format!("the server stopped before {name} answered"))
        }
    }
}

/// Reads anew what a machine has, over one connection, as `oms machines NAME` does: not
/// again within a minute, and never where no work may go.
async fn look(server: &Server, name: &str, automatic: bool) -> Done {
    let one = server.acts.look.try_acquire();
    let _one = one.map_err(|_| Refusal::busy("OMS looks at a machine already; wait for that"))?;
    let (store, cfg) = (&server.manager.store, settings()?);
    // Check after acquiring the permit: other tabs and devices share the same
    // last attempt, including failures. An explicit retry still works as before.
    if automatic {
        let machine = machines::allowed(&cfg, name, false).map_err(refused)?;
        if remote::facts::kept(store, name, machine)
            .is_some_and(|k| k.tried_ago() < Duration::from_secs(300))
        {
            return Ok((StatusCode::OK, json!({"result": "recent"})));
        }
    }
    let done = machines::detail(store, &cfg, name, Path::new("/"));
    let done = answer(server, name, LOOK, done).await;
    let late = |why| Refusal::new(StatusCode::GATEWAY_TIMEOUT, "timeout", why);
    done.map_err(late)?.map_err(refused)?;
    let kept = remote::facts::kept(store, name, machines::known(&cfg, name).map_err(refused)?);
    let body = match kept.and_then(|k| k.error) {
        Some(e) => json!({"result": "no_answer", "message": e.message}),
        None => json!({"result": "looked"}),
    };
    Ok((StatusCode::OK, body))
}

pub(super) fn root(server: &Server, id: &str) -> Result<PathBuf, Refusal> {
    let known = registry::load(&server.manager.store).map_err(refused)?;
    let project = known.entries().find(|e| e.id == id);
    let project = project.ok_or_else(|| Refusal::missing(format!("unknown project `{id}`")))?;
    // Another one may be at its path by now.
    let here = !project.archived && known.presence(project) == (Presence::Here, false);
    let root = project.root.clone().filter(|_| here).ok_or_else(|| {
        let why = "this project is not where OMS knows it, so nothing was opened";
        Refusal::new(StatusCode::CONFLICT, "refused", why)
    })?;
    Ok(root)
}

/// Opens Pi in a project, where OMS knows it to be, or says that it is open there. A `fresh`
/// one is another session of its own, or a refusal.
async fn open(server: &Server, id: &str, fresh: bool, console_api: Option<&str>) -> Done {
    let console_api = console_api.map(str::to_owned);
    let root = root(server, id)?;
    // A tmux that hangs takes this one place, and no more of those for all actions.
    let by = Instant::now() + OPEN;
    let place = timeout(OPEN, server.acts.open.clone().acquire_owned()).await;
    let place =
        place.map_err(|_| Refusal::busy("another session is being opened; wait for that"))?;
    let work = tokio::task::spawn_blocking(move || {
        let _place = place;
        session::open_at(&root, fresh, console_api.as_deref())
    });
    let left = by.saturating_duration_since(Instant::now());
    let late = |_| {
        let why = "tmux does not answer; Pi may have been opened all the same";
        Refusal::new(StatusCode::GATEWAY_TIMEOUT, "timeout", why)
    };
    let done = timeout(left, work).await.map_err(late)?;
    let done = done
        .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "unknown", e.to_string()))?;
    let (new, name) = done.map_err(refused)?;
    let result = if new { "opened" } else { "already" };
    Ok((StatusCode::OK, json!({"result": result, "terminal": name})))
}

/// Change the same list as `oms projects`. Never leave a busy project out of it.
async fn listing(server: &Server, id: &str, change: Listing) -> Done {
    let store = &server.manager.store;
    let now = oms_core::now();
    // As it is now: what the board shows may be old.
    let sessions = session::sessions();
    let known = registry::discover(store, &sessions, now).map_err(refused)?;
    // By its id only: the core would also take a name or a directory.
    let project = known.entries().find(|e| e.id == id);
    let project = project.ok_or_else(|| Refusal::missing(format!("unknown project `{id}`")))?;
    let (edit, already, result) = match change {
        Listing::Archive(yes) => (
            Change::Archive(yes),
            project.archived == yes,
            if yes { "archived" } else { "restored" },
        ),
        Listing::Pin(yes) => (
            Change::Pin(yes),
            project.pinned == yes,
            if yes { "pinned" } else { "unpinned" },
        ),
    };
    if already {
        return Ok((StatusCode::OK, json!({"result": "already"})));
    }
    if matches!(change, Listing::Archive(true)) {
        let rows = registry::board(store, &known, "", sessions.clone(), now);
        let row = rows
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| Refusal::missing("project no longer listed"))?;
        let mut why = in_use(row);
        if why.is_none() && server.consoles.active(id) {
            why = Some("a web terminal is open in it");
        }
        if why.is_none() && server.talk.in_project(&known, id).await? {
            why = Some("Pi is open in it");
        }
        if let Some(why) = why {
            let why = format!("{why}, so the project stays in the list");
            return Err(Refusal::new(StatusCode::CONFLICT, "refused", why));
        }
    }
    registry::change(store, &sessions, id, Path::new("/"), edit, now).map_err(refused)?;
    Ok((StatusCode::OK, json!({"result": result})))
}

/// Why a project is not to be left out of the list now.
pub(super) fn in_use(row: &Row) -> Option<&'static str> {
    if row.pinned {
        return Some("it is pinned");
    }
    busy_project(row)
}

fn busy_project(row: &Row) -> Option<&'static str> {
    if row.waiting > 0 {
        return Some("something in it waits for you");
    }
    let now = row.now.as_ref()?;
    if !now.sessions.is_empty() {
        return Some("a terminal session is open in it");
    }
    if now.counts.running + now.counts.waiting > 0 {
        return Some("work in it is running or queued");
    }
    (now.goals.active > 0 || now.goals.paused > 0).then_some("a goal in it is active or paused")
}

/// Ends a run on another machine, which is asked for it: only this and a look connect anywhere.
async fn stop(server: &Server, id: &str) -> Done {
    let store = &server.manager.store;
    let run = server.manager.get(id).map_err(refused)?;
    if run.action != Action::Remote {
        let why = format!("{id} runs on this computer; cancel it instead");
        return Err(Refusal::new(StatusCode::CONFLICT, "refused", why));
    }
    let record = remote::load(store, id).map_err(refused)?;
    if !record.live() {
        return Ok((StatusCode::OK, json!({"result": "ended"})));
    }
    let cfg = settings()?;
    let done = answer(server, &record.machine, STOP, remote::stop(store, &cfg, id)).await;
    let now = || remote::load(store, id).map_err(refused);
    let (record, late) = match done {
        Ok(Ok(record)) => (record, None),
        // One that Slurm had on hold is ended with an error, which says why it never began.
        Ok(Err(e)) => match now()? {
            record if record.live() => return Err(refused(e)),
            record => (record, None),
        },
        Err(why) => (now()?, Some(why)),
    };
    let taken = record.slurm.as_ref().is_some_and(|s| s.stopping);
    let body = match (record.live(), late) {
        (false, _) if record.cancelled => json!({"result": "stopped"}),
        (false, _) => json!({"result": "ended"}),
        (true, None) => json!({"result": "requested", "state": record.slurm.map(|s| s.state)}),
        (true, Some(_)) if taken => {
            json!({"result": "requested", "state": "cancel requested; nobody could check yet"})
        }
        (true, Some(why)) => {
            let why = format!("{why}; {id} may have been stopped all the same");
            return Err(Refusal::new(StatusCode::GATEWAY_TIMEOUT, "timeout", why));
        }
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

/// Only the registered worktree, never a browser-supplied directory or a run id.
async fn undo(server: &Server, id: &str, what: &Undo) -> Done {
    let store = &server.manager.store;
    let root = root(server, id)?;
    let known = registry::load(store).map_err(refused)?;
    let stale = || {
        Refusal::new(
            StatusCode::CONFLICT,
            "refused",
            "reopen the complete change in its original project",
        )
    };
    let (key, change) = what.change.split_once('-').ok_or_else(stale)?;
    let past = || {
        oms_core::past::all(store)
            .into_iter()
            .find(|p| p.root == root && p.key == key)
            .map(|p| p.entries)
            .unwrap_or_default()
    };
    let entry = past()
        .into_iter()
        .find(|e| e.id == change)
        .filter(|e| {
            e.before == what.before
                && e.after == what.tree
                && known.owner(&root, e.at).is_some_and(|p| p.id == id)
        })
        .ok_or_else(stale)?;
    let patch = oms_core::past::diff(&root, &entry, api::PATCH_READ)
        .await
        .map_err(refused)?;
    if !project::reviewable(&entry, &api::patch_page(patch, 0)?) {
        return Err(stale());
    }
    let rows = registry::board(store, &known, "", session::sessions(), oms_core::now());
    let row = rows.iter().find(|r| r.id == id).ok_or_else(stale)?;
    // What was applied last goes out as it came in, also while others work in the project.
    let last = past()
        .first()
        .is_some_and(|e| e.id == change && e.kind == Kind::Apply);
    if !last
        && (busy_project(row).is_some()
            || server.consoles.active(id)
            || server.talk.in_project(&known, id).await?)
    {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "refused",
            "project is in use; finish work and close sessions before undo",
        ));
    }
    if self::root(server, id)? != root {
        return Err(stale());
    }
    let request = history::Request {
        cwd: root.to_str().ok_or_else(stale)?.to_owned(),
        id: change.into(),
        files: Vec::new(),
        expected_tree: Some(what.tree.clone()),
        forward: false,
        dry_run: what.dry_run,
        session: None,
    };
    // The core rechecks conflicts under its write lock and records a reverse checkpoint.
    let done = server.manager.revert(&request).await.map_err(refused)?;
    if let Some(entry) = &done.entry {
        // Another run with the same patch waits again.
        server.manager.note_moved(&request.cwd, entry).await;
    }
    if !done.conflicts.is_empty() {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "conflict",
            format!("later edits conflict: {}", done.conflicts.join(", ")),
        ));
    }
    let result = if done.already {
        "already"
    } else if what.dry_run {
        "fits"
    } else {
        "undone"
    };
    Ok((
        StatusCode::OK,
        json!({"result":result,"directory":request.cwd,"total":done.total}),
    ))
}

/// Puts a patch into the files of the user, or says what that would do.
async fn apply(server: &Server, id: &str, what: &Apply) -> Done {
    let manager = &server.manager;
    let run = manager.get(id).map_err(refused)?;
    if run.patch.is_none() {
        return Err(Refusal::missing(format!("run {id} has no patch")));
    }
    // Without a root the core refuses by itself.
    let cwd = run.root.clone().unwrap_or_else(|| run.cwd.clone());
    placed(&manager.store, &run, &cwd, what.project.as_deref())?;
    // Whoever has an old page before them undoes no decision made since: then it is only
    // looked whether the patch is in place already, as after a second click.
    let decided = run.decided();
    let ask = history::Request {
        cwd,
        id: id.into(),
        files: what.files.clone().unwrap_or_default(),
        expected_tree: Some(what.tree.clone()),
        forward: true,
        dry_run: what.dry_run || decided,
        session: None,
    };
    let done = manager.revert(&ask).await.map_err(refused)?;
    if decided && !done.already {
        let why = "the run already has a decision";
        return Err(Refusal::new(StatusCode::CONFLICT, "refused", why));
    }
    if let Some(entry) = &done.entry {
        // Another patch that waits may be in place by this as well.
        manager.note_moved(&ask.cwd, entry).await;
    }
    let (status, result) = if !done.conflicts.is_empty() {
        (StatusCode::CONFLICT, "conflict")
    } else if done.already {
        (StatusCode::OK, "already")
    } else if what.dry_run {
        (StatusCode::OK, "fits")
    } else {
        (StatusCode::OK, "applied")
    };
    let body = json!({
        "result": result,
        "files": done.files,
        "total": done.total,
        "left_out": done.left_out,
        "conflicts": done.conflicts,
        "directory": ask.cwd,
        "change": done.entry.as_ref().and_then(|e| listed(&manager.store, &ask.cwd, e)),
    });
    Ok((status, body))
}

/// The name of a change in the lists of the projects, where it can be looked at and undone.
fn listed(store: &Store, cwd: &str, entry: &history::Entry) -> Option<String> {
    let same = |e: &history::Entry| {
        (&e.id, e.at, &e.before, &e.after) == (&entry.id, entry.at, &entry.before, &entry.after)
    };
    let mut all = oms_core::past::all(store).into_iter();
    let past = all.find(|p| Path::new(cwd).starts_with(&p.root) && p.entries.iter().any(same))?;
    Some(format!("{}-{}", past.key, entry.id))
}

/// Refuses unless the repository that the run worked in is known to be at `root` now. The core
/// goes by the path, and a clone that was put there has the same objects. Asked of what is saved
/// and of the disks as they are now: the board's answers may be old.
fn placed(
    store: &Store,
    run: &RunRecord,
    root: &str,
    project: Option<&str>,
) -> Result<(), Refusal> {
    let known = registry::load(store).map_err(refused)?;
    let own = known.of(run).filter(|e| Some(&*e.id) == project);
    let own = own.ok_or_else(|| {
        let why = "this run belongs to another project, or to one that OMS has not listed yet, \
                   which takes some seconds; reload the page then";
        Refusal::new(StatusCode::CONFLICT, "refused", why)
    })?;
    // The project may have been listed only after a clone took its place: then its Git
    // directory was made after the run.
    let earlier = own.ident.is_some() && own.born().is_none_or(|at| at <= run.created_at);
    // It can be here and yet not at the path of the run, which another one has by now.
    let here = known.presence(own) == (Presence::Here, false);
    let owner = known.owner(Path::new(root), oms_core::now());
    if earlier && here && owner.is_some_and(|o| o.id == own.id) {
        return Ok(());
    }
    let why = format!(
        "what is at {root} now is not known to be the repository that this patch was made in; \
         nothing was changed"
    );
    Err(Refusal::new(StatusCode::CONFLICT, "refused", why))
}
