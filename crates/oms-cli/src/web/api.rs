//! What is answered under `/api/v1`, as JSON: readings of the core, a login, and the
//! actions of `act`.
use super::{
    Server, act, files,
    http::{self, Out, Refusal, Reply, told},
    login::{Door, Known, SESSION_SECS},
    pi, project, shown,
    snapshot::{self, Snapshot},
    tail::Subject,
    talk,
};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
};
use oms_core::{
    cache::{self, Reading},
    config::{Config, Machine, Paths},
    goal, machines,
    patches::Patch,
    projects::{self, registry},
    remote::{
        self,
        facts::{self, Facts, GpuState},
    },
    rpc, scrub,
    store::{PAGE, plain_id},
    types::Mode,
    usage,
};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap, path::Path, sync::Arc, time::Duration};
use tokio::{runtime::Handle, time::timeout};

const V1: &str = "/api/v1/";
/// The most that a login is.
const LOGIN: usize = 1024;
const BODY_WAIT: Duration = Duration::from_secs(5);
/// For a picture from a phone that is out of doors.
pub const PICTURE_WAIT: Duration = Duration::from_secs(60);
/// How long a request waits for one of the few places to read, and then for its files.
const PLACE_WAIT: Duration = Duration::from_secs(3);
const READ_WAIT: Duration = Duration::from_secs(15);
/// For the GPUs: `nvidia-smi` has 15 s, and a page gives up after 20.
const GPU_WAIT: Duration = Duration::from_secs(18);
/// How long a computer whose GPUs cannot be read is not asked again. Of a dead card each
/// question leaves a program behind that nothing can end.
const GPU_REST: i64 = 900;
const RUNS: usize = 50;
const MOST_RUNS: usize = 200;
const EVENTS: usize = 200;
const MOST_EVENTS: usize = 1000;
const MOST_JOBS: usize = 100;
/// Of a report; the rest is in the terminal.
const REPORT: usize = 256 * 1024;
/// Of a patch at once.
const PATCH_PAGE: usize = 512 * 1024;
/// And in all: every page is made from the whole of this.
pub const PATCH_READ: usize = 8 * 1024 * 1024;

/// What is sent and not read.
pub fn posts(path: &str) -> bool {
    let path = path.strip_prefix(V1);
    path.is_some_and(|p| {
        matches!(
            p,
            "login" | "logout" | "pictures" | "attachments" | "report"
        ) || act::verb(p).is_some()
    })
}

pub async fn route(
    server: &Arc<Server>,
    door: Door,
    session: Option<(String, Known)>,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    let (method, uri) = (request.method().clone(), request.uri().clone());
    let Some(path) = uri.path().strip_prefix(V1) else {
        return http::file(&method, uri.path(), request.headers());
    };
    // The one that is both read and sent.
    let today = path == "today" && method == Method::POST;
    if posts(uri.path()) {
        if method != Method::POST {
            return Err(Refusal::method("this is only sent"));
        }
        if path == "login" {
            return login(server, door, request).await;
        }
    } else if !today {
        http::reads(&method)?;
    }
    let Some((session, known)) = session else {
        return Err(Refusal::new(
            StatusCode::UNAUTHORIZED,
            "login_required",
            "log in with a code from `oms web link`",
        ));
    };
    if path == "logout" {
        server.logins.end(&session)?;
        let mut reply = told(StatusCode::OK, json!({}));
        cookie(&mut reply, "", door, 0);
        // Such as what somebody began to write.
        let kept = HeaderValue::from_static("\"storage\"");
        reply.headers_mut().insert("clear-site-data", kept);
        return Ok(reply);
    }
    if path == "pictures" {
        return shown::take(server, door, &known, request).await;
    }
    if path == "attachments" {
        return shown::attach(server, door, &known, request).await;
    }
    if path == "report" {
        return shown::report(server, door, &known, request).await;
    }
    if let Some((verb, id)) = act::verb(path).or(today.then_some((act::Verb::Today, ""))) {
        return act::act(server, door, known, verb, id, request).await;
    }
    let query = Query::new(uri.query().unwrap_or_default())?;
    let empty = method == Method::HEAD;
    match path.split('/').collect::<Vec<_>>()[..] {
        ["stream"] => {
            return stream(server, door, session, query, request.headers(), empty).await;
        }
        ["runs", id, what @ ("file" | "picture")] => {
            let shown = what == "picture";
            return files::send(server, id, &query, request.headers(), empty, shown).await;
        }
        ["shown", id] => return shown::send(server, id, &query, request.headers(), empty).await,
        ["pictures", id] => return shown::pending(server, id, empty).await,
        ["sessions", id, "picture"] => return talk::picture(server, id, &query, empty).await,
        _ => {}
    }
    let body = read(server, door, &known, path, query).await?;
    Ok(told(StatusCode::OK, body))
}

/// Events of the runs and conversations that change, until the page or its login goes.
async fn stream(
    server: &Arc<Server>,
    door: Door,
    session: String,
    query: Query<'_>,
    headers: &HeaderMap,
    empty: bool,
) -> Result<Reply, Refusal> {
    query.only(&["run", "session"])?;
    let place = server.streams.clone().try_acquire_owned();
    let place = place.map_err(|_| Refusal::busy("too many pages are open"))?;
    let subject = match (query.get("run"), query.get("session")) {
        (Some(_), Some(_)) => return Err(Refusal::bad("`run` or `session`, not both")),
        (Some(run), None) => {
            of_run(server, run, |_, _| Ok(Value::Null)).await?;
            Some(Subject::Run(run.into()))
        }
        // It may be open again soon.
        (None, Some(id)) if talk::plain(id) => Some(Subject::Session(id.into())),
        (None, Some(_)) => return Err(Refusal::bad("`session` is no id of a conversation")),
        (None, None) => None,
    };
    let last = headers.get("last-event-id").and_then(|l| l.to_str().ok());
    let out = if empty {
        Out::Text(Bytes::new())
    } else {
        let to = server.clone();
        let allowed = move || to.logins.knows(&session, door, oms_core::now()).is_some();
        Out::Events(Box::new(server.tail.follow(last, subject, allowed, place)?))
    };
    let mut reply = Response::new(out);
    let kind = HeaderValue::from_static("text/event-stream");
    reply.headers_mut().insert(header::CONTENT_TYPE, kind);
    Ok(reply)
}

/// The names and values after the `?`.
pub struct Query<'a>(BTreeMap<&'a str, Cow<'a, str>>);

/// What stands behind the escapes of a value: the bytes of a text.
fn plain(text: &str) -> Option<Cow<'_, str>> {
    let (first, rest) = match text.split_once('%') {
        None => return Some(text.into()),
        Some(parts) => parts,
    };
    let mut bytes = first.as_bytes().to_vec();
    for part in rest.split('%') {
        let digits = part.get(..2)?;
        // `+1` would pass for a number.
        let digits = digits
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
            .then_some(digits)?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        bytes.extend_from_slice(&part.as_bytes()[2..]);
    }
    String::from_utf8(bytes).ok().map(Cow::Owned)
}

impl<'a> Query<'a> {
    fn new(text: &'a str) -> Result<Self, Refusal> {
        let mut all = BTreeMap::new();
        for pair in text.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = plain(value);
            let value = value.ok_or_else(|| Refusal::bad(format!("`{name}` is not readable")))?;
            if all.insert(name, value).is_some() {
                return Err(Refusal::bad(format!("`{name}` is there twice")));
            }
        }
        Ok(Self(all))
    }
    /// What it said is refused if nobody here knows it.
    pub fn only(&self, known: &[&str]) -> Result<(), Refusal> {
        match self.0.keys().find(|k| !known.contains(k)) {
            Some(other) => Err(Refusal::bad(format!("unknown parameter `{other}`"))),
            None => Ok(()),
        }
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(AsRef::as_ref)
    }
    pub fn need(&self, name: &str) -> Result<&str, Refusal> {
        let text = self.get(name).filter(|t| !t.is_empty());
        text.ok_or_else(|| Refusal::bad(format!("`{name}` is missing")))
    }
    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, Refusal> {
        let read = |text: &str| {
            let wrong = |_| Refusal::bad(format!("`{name}` is no such number: {text}"));
            text.parse().map_err(wrong)
        };
        self.get(name).map(read).transpose()
    }
    pub fn count(&self, usual: usize, most: usize) -> Result<usize, Refusal> {
        let asked = self.number("limit")?.unwrap_or(usual);
        Ok(asked.clamp(1, most))
    }
}

async fn read(
    server: &Arc<Server>,
    door: Door,
    known: &Known,
    path: &str,
    query: Query<'_>,
) -> Result<Value, Refusal> {
    let parts: Vec<&str> = path.split('/').collect();
    match parts[..] {
        ["overview"] => {
            query.only(&[])?;
            overview(server, known).await
        }
        ["resources"] => {
            query.only(&["project"])?;
            let id = query.get("project").map(str::to_owned);
            reading(server, move |server| {
                let mut body = oms_core::resources::host();
                if let Some(id) = id {
                    let slice = act::root(server, &id)
                        .ok()
                        .and_then(|dir| oms_core::resources::snapshot(&dir).ok().flatten());
                    body["project"] = json!(slice);
                }
                Ok(body)
            })
            .await
        }
        ["gpu"] => {
            query.only(&[])?;
            gpu(server).await
        }
        ["pi"] => {
            query.only(&[])?;
            pi::state(server, door).await
        }
        ["projects"] => {
            query.only(&["all"])?;
            let all = query.get("all") == Some("1");
            let now = server.board.get().await?;
            let rows: Vec<_> = now.rows.iter().filter(|r| all || !r.archived).collect();
            Ok(json!({"projects": rows, "snapshot_at": now.at}))
        }
        ["projects", id] => {
            query.only(&[])?;
            let now = server.board.get().await?;
            let row = now.rows.iter().find(|r| r.id == id);
            let row = row.ok_or_else(|| Refusal::missing(format!("unknown project `{id}`")))?;
            Ok(json!({"project": row, "snapshot_at": now.at}))
        }
        ["projects", id, "runs"] => {
            query.only(&["before", "limit", "session"])?;
            runs(server, id, query).await
        }
        ["projects", id, "checkout"] => project::checkout(server, id, &query).await,
        ["projects", id, "changes"] => project::changes(server, id, &query).await,
        ["projects", id, "changes", change, "patch"] => {
            project::change(server, id, change, &query).await
        }
        ["projects", id, "goals"] => project::goals(server, id, &query).await,
        ["runs", id] => {
            query.only(&[])?;
            let terminal = server.control && known.control && server.terminal && known.terminal;
            // Without it the run is shown all the same.
            let now = server.board.get().await.ok();
            of_run(server, id, move |server, id| {
                let run = server.manager.get(id)?;
                let text = server.manager.store.result(id)?;
                let report = scrub::head(&text, REPORT);
                let own = now.as_ref().and_then(|n| n.registry.of(&run));
                let dir = Path::new(&run.cwd);
                let root = own.and_then(|own| own.root.as_deref());
                // What it wrote elsewhere is not what stands under that name here.
                let applied = run.applied_at.is_some() && !run.partially_applied;
                let here = run.remote.is_none() && (run.mode != Mode::Write || applied);
                let root = root.filter(|_| here);
                let files = root.map(|root| server.shown.named(report, dir, root));
                Ok(json!({
                    "run": rpc::view(&run),
                    // A web chat starts a new process per turn. Never expose its start token.
                    "chat_pid": run.child.as_ref().filter(|child| terminal && own.is_some()
                        && run.session.as_deref().is_some_and(|s| s.starts_with("web-chat-") || s.starts_with("web-project-"))
                        && oms_core::process::is_alive(child)).map(|child| child.pid),
                    // As the list of jobs says it: one that waits there does not run yet.
                    "phase": run.remote.as_deref().map(machines::phase),
                    "project_id": now.and_then(|n| n.of(&run)),
                    "report": report,
                    "files": files.unwrap_or_default(),
                    "report_cut": text.len() - report.len(),
                }))
            })
            .await
        }
        ["runs", id, "events"] => {
            query.only(&["after", "limit"])?;
            let after = query.number("after")?.unwrap_or(0);
            let limit = query.count(EVENTS, MOST_EVENTS)?;
            of_run(server, id, move |server, id| {
                let (events, seq) = server.manager.events(id, after, limit)?;
                Ok(json!({"events": events, "seq": seq}))
            })
            .await
        }
        ["runs", id, "output"] => {
            query.only(&["offset", "tail"])?;
            let offset = query.number("offset")?;
            if offset.is_some() && query.0.contains_key("tail") {
                return Err(Refusal::bad("`offset` or `tail`, not both"));
            }
            of_run(server, id, move |server, id| {
                let (text, next) = server.manager.store.transcript(id, offset, PAGE)?;
                Ok(json!({"text": text, "next": next}))
            })
            .await
        }
        ["runs", id, "patch"] => {
            query.only(&["offset"])?;
            let offset = query.number("offset")?.unwrap_or(0);
            of_run(server, id, move |server, id| {
                if server.manager.get(id)?.patch.is_none() {
                    return Err(Refusal::missing(format!("run {id} has no patch")));
                }
                patch_page(server.manager.patch_to_show(id, PATCH_READ)?, offset)
            })
            .await
        }
        ["runs", id, "files"] => files::list(server, id, &query).await,
        ["runs", id, "preview"] => files::preview(server, id, &query).await,
        ["sessions"] => {
            query.only(&[])?;
            talk::list(server).await
        }
        ["sessions", id] => talk::show(server, id, &query, known).await,
        ["machines"] => {
            query.only(&[])?;
            reading(server, machines).await
        }
        ["machines", name] => {
            query.only(&[])?;
            let now = server.board.get().await.ok();
            let name = name.to_string();
            reading(server, move |server| machine(server, &name, now.as_deref())).await
        }
        ["jobs"] => {
            query.only(&[])?;
            let now = server.board.get().await.ok();
            reading(server, move |server| {
                let mut page = json!({});
                jobs(server, now.as_deref(), None, &mut page);
                Ok(page)
            })
            .await
        }
        ["usage"] => {
            query.only(&["days", "by", "plans"])?;
            let plans = query.get("plans") == Some("1");
            let days: i64 = query.number("days")?.unwrap_or(7);
            if !(1..=90).contains(&days) {
                return Err(Refusal::bad("`days` is 1 to 90"));
            }
            let by = json!(query.get("by").unwrap_or("provider"));
            let by: usage::By = serde_json::from_value(by)
                .map_err(|_| Refusal::bad("`by` is provider, login, model, route or action"))?;
            reading(server, move |server| {
                let summary = usage::summary(&server.manager.store, days * projects::DAY, by);
                if plans {
                    let (plans, unreported) = usage::allowances(&server.manager, &summary.quota);
                    Ok(json!({"summary": summary, "plans": plans, "unreported": unreported}))
                } else {
                    Ok(json!({"summary": summary}))
                }
            })
            .await
        }
        ["today"] => {
            query.only(&[])?;
            Ok(server.today.view())
        }
        ["inbox"] => {
            query.only(&[])?;
            let now = server.board.get().await?;
            let item = |w| {
                let mut item = json!(w);
                item["task"] = json!(item["run"].as_str().and_then(|id| now.tasks.get(id)));
                item
            };
            let items: Vec<_> = now.inbox.iter().map(item).collect();
            Ok(json!({
                "items": items, "total": now.inbox_total, "decisions": now.decisions,
                "snapshot_at": now.at,
            }))
        }
        _ => Err(Refusal::missing("there is nothing here")),
    }
}

/// A patch from `offset` on, as somebody looks at it: `cut` counts what comes after this page,
/// with what is not read here at all. Every page is taken from the whole of what is read, so no
/// key is hidden in one page and half of it shown in the next.
pub fn patch_page(patch: Patch, offset: usize) -> Result<Value, Refusal> {
    let (all, redacted) = shown(&patch.text);
    let begins = offset == 0 || all.as_bytes().get(offset - 1) == Some(&b'\n');
    let rest = all.get(offset..).filter(|_| begins);
    let rest = rest.ok_or_else(|| Refusal::bad("no page of it begins at this `offset`"))?;
    // To the end of a line, however long that is.
    let after = rest.as_bytes().get(PATCH_PAGE..).unwrap_or_default();
    let end = after.iter().position(|b| *b == b'\n');
    let end = end.map_or(rest.len(), |at| PATCH_PAGE + at + 1);
    let left = rest.len() - end;
    let mut said = json!({
        "text": rest[..end],
        "next": (left > 0).then_some(offset + end),
        "cut": left as u64 + patch.cut,
        "redacted": redacted,
        // Names what is shown here to whoever applies it.
        "tree": patch.tree,
    });
    if offset == 0 {
        said["files"] = json!(patch.files);
        said["more_files"] = json!(patch.more);
        said["withheld"] = json!(patch.withheld);
    }
    Ok(said)
}

/// A patch as somebody decides on it, or what Pi said, and whether keys were left out. Its control
/// characters are named: taken out as from what a terminal got, some take the lines after them along.
pub fn shown(patch: &str) -> (String, bool) {
    // The colors around a key would keep it from being known as one. Then they go too, but
    // never what opens a text of its own, which can go on over lines.
    // Only an escape opens one: a line of a private key may begin with these letters too.
    let open = named(patch, |c, next| {
        c == '\u{1b}' && next.is_some_and(|c| "]PX^_".contains(c))
    });
    let bare = scrub::redact(&open);
    if bare != scrub::plain(&open) {
        return (bare.into_owned(), true);
    }
    let all = named(patch, |c, next| {
        !matches!(c, '\n' | '\t') && !(c == '\r' && next == Some('\n'))
    });
    let text = scrub::redact(&all).into_owned();
    let hidden = text != all;
    (text, hidden)
}

/// `text` with those control characters by their number that `which` picks, told the next one.
fn named(text: &str, which: impl Fn(char, Option<char>) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut all = text.chars().peekable();
    while let Some(c) = all.next() {
        match c.is_control() && which(c, all.peek().copied()) {
            true => out += &format!("<U+{:04X}>", u32::from(c)),
            false => out.push(c),
        }
    }
    out
}

/// Reads files off the loop, some at once. Of a read that hangs the place stays taken, but
/// nobody waits for it.
pub async fn reading<T: Send + 'static>(
    server: &Arc<Server>,
    read: impl FnOnce(&Server) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    let place = timeout(PLACE_WAIT, server.reads.clone().acquire_owned()).await;
    let place = place.map_err(|_| Refusal::busy("too much is read already"))?;
    let place = place.map_err(http::no_place)?;
    let server = server.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _place = place;
        read(&server)
    });
    match timeout(READ_WAIT, done).await {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => Err(Refusal::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unknown",
            e.to_string(),
        )),
        Err(_) => Err(Refusal::busy("the files did not answer in 15 s")),
    }
}

/// The same for the files of one run, if there is such a run.
pub async fn of_run<T: Send + 'static>(
    server: &Arc<Server>,
    id: &str,
    read: impl FnOnce(&Server, &str) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    let id = id.to_string();
    reading(server, move |server| {
        if !plain_id(&id) || !server.manager.store.dir(&id).is_dir() {
            return Err(Refusal::missing(format!("unknown run `{id}`")));
        }
        read(server, &id)
    })
    .await
}

async fn overview(server: &Server, known: &Known) -> Result<Value, Refusal> {
    let now = server.board.get().await?;
    let rows: Vec<_> = now.rows.iter().filter(|r| !r.archived).collect();
    // Archived ones too, so that the colours, which go by it, stay when one is put away.
    let mut known_projects: Vec<_> = now.rows.iter().map(|r| (r.first_at, &r.id)).collect();
    known_projects.sort();
    let mut all = projects::Counts::default();
    let mut sessions = 0;
    for project in rows.iter().filter_map(|r| r.now.as_ref()) {
        all.add(&project.counts);
        sessions += project.sessions.len();
    }
    let mut counts = json!(all);
    counts["projects"] = rows.len().into();
    counts["sessions"] = sessions.into();
    let control = server.control && known.control;
    let terminal = control && server.terminal && known.terminal;
    let mut body = json!({
        "version": oms_core::VERSION,
        "revision": oms_core::build().1,
        "read_only": !control,
        "terminal": terminal,
        "programs": if terminal { server.consoles.programs() } else { Vec::new() },
        "chats": if terminal { now.chats.clone() } else { Vec::new() },
        "counts": counts,
        // What the pages count as waiting: a run that only failed is not among it.
        "inbox_total": now.decisions,
        "projects": rows,
        "known_projects": known_projects.iter().map(|(_, id)| id).collect::<Vec<_>>(),
        "live": now.live,
        "snapshot_at": now.at,
    });
    // Group only for display. No registry mutation, disk probes or inference from names.
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")));
    let temp = std::env::temp_dir();
    for (i, row) in rows.iter().enumerate() {
        let Some(root) = &row.root else { continue };
        let under = |dir: &Path| {
            dir.is_absolute() && dir.parent().is_some() && root != dir && root.starts_with(dir)
        };
        if (under(&temp) || cache.as_deref().is_some_and(under))
            && matches!(
                row.presence,
                registry::Presence::Here | registry::Presence::Gone
            )
            && !row.replaced
            && row.linked == 0
            && act::in_use(row).is_none()
            && !row
                .now
                .as_ref()
                .is_some_and(|p| p.current || p.needs_you || p.changes > 0 || p.counts.patches > 0)
            && !server.consoles.active(&row.id)
        {
            body["projects"][i]["idle_temporary"] = true.into();
        }
    }
    Ok(body)
}

/// The GPUs of this computer. The core reads them at most once a minute for all that ask, and
/// goes on to the end when a page leaves: then what it found is kept.
async fn gpu(server: &Arc<Server>) -> Result<Value, Refusal> {
    let store = server.manager.store.clone();
    let place = server.gpu.clone().acquire_owned();
    let read = async {
        let place = place.await.map_err(http::no_place)?;
        let done = tokio::task::spawn_blocking(move || {
            let _place = place;
            let rests = |k: &Reading<Facts>| {
                let bad = k.value.as_ref().is_some_and(|f| f.gpu != GpuState::Works);
                bad && oms_core::now() - k.observed_at < GPU_REST
            };
            match cache::peek(&store, "local-gpu").filter(rests) {
                Some(kept) => Ok(kept),
                None => Handle::current().block_on(facts::local(&store, true, false)),
            }
        });
        let failed = StatusCode::INTERNAL_SERVER_ERROR;
        let kept = done.await;
        let kept = kept.map_err(|e| Refusal::new(failed, "unknown", e.to_string()))?;
        kept.map_err(Refusal::from)
    };
    let kept = timeout(GPU_WAIT, read).await;
    let kept = kept.map_err(|_| Refusal::busy("the GPUs did not answer in 18 s"))??;
    let found = kept.value.unwrap_or_default();
    let card = |c: &facts::Card| {
        json!({
            "name": c.name, "usage": c.usage(), "busy_percent": c.busy_percent,
            "used_mb": c.used_mb, "memory_mb": c.memory_mb,
        })
    };
    Ok(json!({
        "state": found.gpu,
        "why": kept.error.map(|e| e.message).or(found.gpu_detail),
        "looked_at": Some(kept.observed_at).filter(|at| *at > 0),
        "cards": found.cards.iter().map(card).collect::<Vec<_>>(),
    }))
}

async fn runs(server: &Arc<Server>, id: &str, query: Query<'_>) -> Result<Value, Refusal> {
    let limit = query.count(RUNS, MOST_RUNS)?;
    let before = query.get("before").map(|text| {
        let (at, id) = text.split_once('.')?;
        Some((at.parse().ok()?, id.to_string()))
    });
    let before = match before {
        Some(None) => return Err(Refusal::bad("`before` is what `next` said")),
        other => other.flatten(),
    };
    let session = query.get("session").map(str::to_owned);
    if session.as_deref().is_some_and(|s| !talk::plain(s)) {
        return Err(Refusal::bad("`session` is no id of a conversation"));
    }
    let now = server.board.get().await?;
    if !now.rows.iter().any(|r| r.id == id) {
        return Err(Refusal::missing(format!("unknown project `{id}`")));
    }
    let id = id.to_string();
    reading(server, move |server| {
        // One more says whether there is another page.
        let store = &server.manager.store;
        let (all, one) = (&now.registry, limit + 1);
        let first = before.is_none();
        let mut found = match &session {
            Some(session) => registry::session_runs(store, all, &id, session, before, one)?,
            None => registry::runs(store, all, &id, before, one)?,
        };
        let more = found.len() > limit;
        found.truncate(limit);
        let next = found.last().filter(|_| more);
        let next = next.map(|r| format!("{}.{}", r.created_at, r.id));
        // A session's list is of what its agents do, not of what they were told and made.
        let row = match session {
            Some(_) => snapshot::agent,
            None => rpc::view,
        };
        let runs: Vec<Value> = found.iter().map(row).collect();
        let mut page = json!({"runs": runs, "next": next});
        if first
            && let Some(session) = session
            && let Some(goal) = session_goal(server, &now, &id, &session)
        {
            page["goal"] = goal;
        }
        Ok(page)
    })
    .await
}

/// The session key alone is not evidence that the goal belongs to this project.
pub(super) fn session_goal(
    server: &Server,
    now: &Snapshot,
    id: &str,
    session: &str,
) -> Option<Value> {
    let (g, at) = goal::saved(&server.manager, session)?;
    if !matches!(g.state, goal::State::Active | goal::State::Paused)
        || now.registry.owner_of_goal(Path::new(&g.cwd), at)?.id != id
    {
        return None;
    }
    Some(json!({
        "state": g.state, "objective": scrub::redact(&g.objective),
        "verified": g.items.iter().filter(|c| c.verified).count(), "total": g.items.len(),
        "turns": g.turns, "max_turns": g.max_turns, "max_workers": g.max_workers,
        "deadline": g.deadline, "until": g.until,
    }))
}

/// Read only this machine's stored facts. A page never asks the daemon or
/// the peer and must not pin a device ID as a side effect of viewing it.
fn machine_row(
    server: &Server,
    heard: &machines::Heard,
    name: &str,
    m: &Machine,
) -> (Value, Option<Reading<Facts>>) {
    let store = &server.manager.store;
    let (state, last) = machines::last_seen(store, name, m);
    let kept = remote::facts::kept(store, name, m);
    let mut row = json!({
        "name": name,
        "role": m.role,
        "scheduler": m.scheduler,
        "state": state,
        "last": last,
        "looked_at": kept.as_ref().map(|k| k.observed_at).filter(|at| *at > 0),
        "hardware": kept.as_ref().and_then(|k| Some(k.value.as_ref()?.brief())),
        "off": kept.as_ref().and_then(|k| Some(k.value.as_ref()?.off())).unwrap_or_default(),
        "gpus": kept.as_ref().and_then(|k| k.value.as_ref()).map(|f| {
            f.gpus().iter().map(|(kind, free)| json!({"kind": kind, "free": free})).collect::<Vec<_>>()
        }),
        "room": kept.as_ref().and_then(|k| Some(k.value.as_ref()?.room(m.scheduler.is_some()))),
        "nodes_error": kept.as_ref().and_then(|k| k.value.as_ref()?.nodes_error.as_ref()),
        "note": m.notes,
    });
    if let Some(wanted) = &m.tailscale {
        row["tailscale"] = json!(heard.advertised(store, name, wanted));
    }
    (row, kept)
}

fn inventory() -> Result<Config, Refusal> {
    Paths::from_env()
        .and_then(|paths| Config::for_machines(&paths))
        .map_err(act::refused)
}

pub(super) fn machines(server: &Server) -> Result<Value, Refusal> {
    let cfg = inventory()?;
    let heard = machines::Heard::saved(&server.manager.store, &cfg);
    let all: Vec<_> = cfg
        .machines
        .iter()
        .map(|(name, m)| machine_row(server, &heard, name, m).0)
        .collect();
    // As the core last looked for work that was asked for here.
    let local = ["local-gpu", "local-cpu"].iter().find_map(|key| {
        let kept = cache::peek::<Facts>(&server.manager.store, key)?;
        Some(json!({"hardware": kept.value?.brief(), "looked_at": kept.observed_at}))
    });
    Ok(json!({"machines": all, "local": local}))
}

/// One of them, with all that is kept of it and what OMS started there.
fn machine(server: &Server, name: &str, now: Option<&Snapshot>) -> Result<Value, Refusal> {
    let cfg = inventory()?;
    let view = cfg
        .machines
        .get(name)
        .ok_or_else(|| Refusal::missing(format!("unknown machine `{name}`")))?;
    let heard = machines::Heard::saved(&server.manager.store, &cfg);
    let (mut said, kept) = machine_row(server, &heard, name, view);
    let kept = kept.as_ref();
    let facts = kept.and_then(|k| Some((k.value.as_ref()?, oms_core::now() - k.observed_at)));
    let facts = facts.map(|(f, age)| f.lines(age.max(0), view.scheduler.is_some()));
    said["facts"] = json!(facts.unwrap_or_default());
    // Of the last look, where what is kept is from one before.
    let failed = kept.and_then(|k| Some((k.error.as_ref()?, k.tried_at / 1000)));
    said["failed"] = json!(failed.map(|(e, at)| json!({"at": at, "message": e.message})));
    said["submit"] = json!(view.submit);
    said["until"] = json!(view.until);
    said["data"] = json!(view.data);
    jobs(server, now, Some(name), &mut said);
    Ok(said)
}

/// What OMS started on other machines, or on one, as its own records last heard of it.
fn jobs(server: &Server, now: Option<&Snapshot>, on: Option<&str>, page: &mut Value) {
    let store = &server.manager.store;
    let row = |record: &remote::Record| {
        let run = store.load(&record.id).ok();
        json!({
            "id": record.id,
            "machine": record.machine,
            "project_id": now.zip(run).and_then(|(n, run)| n.of(&run)),
            "phase": machines::phase(record),
            "why": machines::why(record).map(|w| scrub::redact(&w).into_owned()),
            "task": scrub::redact(&record.command),
            "job": record.slurm.as_ref().map(|s| &s.job),
            "started_at": record.started_at,
            "seen_at": record.seen_at,
            "live": record.live(),
        })
    };
    let mut all = remote::records(store);
    all.retain(|r| on.is_none_or(|on| r.machine == on));
    // Records arrive newest start first. Do not let a burst of short jobs hide
    // unfinished work, or a long job whose end was only just observed.
    all.sort_by_key(|r| (!r.live()).then_some(std::cmp::Reverse(r.seen_at)));
    page["jobs_total"] = json!(all.len());
    page["jobs_live"] = json!(all.partition_point(remote::Record::live));
    page["jobs"] = Value::Array(all.iter().take(MOST_JOBS).map(row).collect());
}

/// What a request brings, which must say that it is JSON.
pub async fn body(request: Request<Incoming>, most: usize) -> Result<Bytes, Refusal> {
    sent(request, most, "application/json", BODY_WAIT).await
}

/// The same for what is of a type that begins so.
pub async fn sent(
    request: Request<Incoming>,
    most: usize,
    of: &str,
    wait: Duration,
) -> Result<Bytes, Refusal> {
    let kind = request.headers().get(header::CONTENT_TYPE);
    let kind = kind.and_then(|k| k.to_str().ok()?.split(';').next());
    let kind = kind.unwrap_or_default().trim().to_ascii_lowercase();
    // A form of another page cannot send either.
    if kind != of && !(of.ends_with('/') && kind.starts_with(of)) {
        return Err(Refusal::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            match of {
                "image/" => "no_picture",
                "application/octet-stream" => "not_file",
                _ => "not_json",
            },
            format!(
                "send {of}{}",
                if of.ends_with('/') { "\u{2026}" } else { "" }
            ),
        ));
    }
    let body = Limited::new(request.into_body(), most).collect();
    let body = timeout(wait, body).await.map_err(|_| {
        let late = format!("the request did not come in {} s", wait.as_secs());
        Refusal::new(StatusCode::REQUEST_TIMEOUT, "timeout", late)
    })?;
    let body = body.map_err(|e| match e.is::<LengthLimitError>() {
        true => {
            let why = format!("the request is larger than {} KiB", most / 1024);
            Refusal::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", why)
        }
        false => Refusal::bad(e.to_string()),
    })?;
    Ok(body.to_bytes())
}

async fn login(server: &Server, door: Door, request: Request<Incoming>) -> Result<Reply, Refusal> {
    let body: Option<Value> = serde_json::from_slice(&body(request, LOGIN).await?).ok();
    let code = body.as_ref().and_then(|b| b["code"].as_str());
    let code = code.ok_or_else(|| Refusal::bad("expected {\"code\": \"...\"}"))?;
    let token = server.logins.claim(code, door, oms_core::now())?;
    let token = token.ok_or_else(|| {
        let why = "the code is wrong, used or too old; `oms web link` prints a new one";
        Refusal::new(StatusCode::UNAUTHORIZED, "wrong_code", why)
    })?;
    let mut reply = told(StatusCode::OK, json!({}));
    cookie(&mut reply, &token, door, SESSION_SECS);
    // While OMS was off anybody here could have the port, and leave a page or a worker in the
    // browser that would read along from now on. Not the cache for the tailnet, where that needs
    // OMS and its client killed: Chromium holds the reply, cookie included, until the cache of
    // all sites is looked through, on a phone longer than anybody waits.
    let kept = HeaderValue::from_static(match door {
        Door::Local => "\"cache\", \"storage\"",
        Door::Tailnet => "\"storage\"",
    });
    reply.headers_mut().insert("clear-site-data", kept);
    Ok(reply)
}

fn cookie(reply: &mut Reply, token: &str, door: Door, secs: i64) {
    // The browser talks HTTPS to Tailscale Serve and plain HTTP to this computer.
    let secure = match door {
        Door::Local => "",
        Door::Tailnet => "; Secure",
    };
    let text =
        format!("oms_web={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={secs}{secure}");
    if let Ok(value) = HeaderValue::from_str(&text) {
        reply.headers_mut().insert(header::SET_COOKIE, value);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_private_key_is_hidden_whatever_its_lines_begin_with() {
        let begin = format!("-----BEGIN RSA {} KEY-----", "PRIVATE");
        let end = begin.replace("BEGIN", "END");
        for first in ["MIIabc", "PabcDEF", "XabcDEF", "/abcDEF"] {
            for (mark, color) in [("", ""), ("+", ""), ("", "\u{1b}[31m")] {
                let text = format!(
                    "a\n{color}{mark}{begin}\n{mark}MIIone\n{mark}{first}\n{mark}Plast+/=\n{mark}{end}\nrest"
                );
                let (shown, hidden) = super::shown(&text);
                assert!(hidden, "{text:?}");
                for part in ["MIIone", first, "Plast"] {
                    assert!(!shown.contains(part), "{text:?} gives {shown:?}");
                }
                assert!(
                    shown.starts_with("a\n") && shown.ends_with("\nrest"),
                    "{shown:?}"
                );
            }
        }
    }
}
