//! Runs commands on the user's other machines, through the user's own `ssh`. The
//! code goes there as a commit, into a repository of OMS beside whatever the user
//! has there; a command then lives on its own, and this side only looks.
//!
//! A command has its name before anything is sent. When a connection breaks, the
//! next one asks for that name, so nothing ever starts twice.
use crate::{
    config::{Config, Machine, Project},
    machines::{self, State},
    process::{self, End, Spec},
    scrub,
    store::{Store, write_atomic},
    types::{Failure, FailureKind, Result},
    workspace::{self, Sendable},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    ffi::OsString,
    hash::Hasher,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const SCRIPT: &str = include_str!("remote.sh");
/// Nothing may ask, forward, or join a connection that has other settings. `ssh`
/// decides about host keys as the user has set it.
const OPTIONS: [&str; 13] = [
    "-T",
    "-a",
    "-x",
    "-oBatchMode=yes",
    "-oConnectTimeout=15",
    "-oServerAliveInterval=15",
    "-oServerAliveCountMax=4",
    "-oClearAllForwardings=yes",
    "-oRemoteCommand=none",
    "-oPermitLocalCommand=no",
    "-oControlMaster=no",
    "-oControlPath=none",
    "-oLogLevel=ERROR",
];
/// A server that hangs while it checks a login is not covered by the above.
const ANSWER: Duration = Duration::from_secs(90);
const LONGEST: Duration = Duration::from_secs(14 * 24 * 3600);
const PUSH: Duration = Duration::from_secs(1800);
/// How long a broken connection is tried again while nothing answers.
const PATIENCE: Duration = Duration::from_secs(600);
const MOST_BYTES: u64 = 200 << 20;
const MOST_RECORDS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "code")]
pub enum Progress {
    /// It was sent, and nobody has heard of it.
    Unknown,
    /// It ran when somebody last looked.
    Running,
    Ended(i32),
    /// Gone without an exit code, as after a restart of that machine.
    Lost,
    Never,
}

/// What was started, where, and from which code.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub machine: String,
    /// The repository's directory name and, with it, the place of its copies there.
    pub project: String,
    place: String,
    pub command: String,
    pub started_at: i64,
    /// When `progress` was last learned.
    pub seen_at: i64,
    pub progress: Progress,
    /// The commit that was checked out here, and the files that differed from it.
    pub head: Option<String>,
    pub changed: usize,
    /// What it runs on there: a commit, in a directory, on a computer.
    pub commit: Option<String>,
    /// Files that differ from that commit in a directory of the user's.
    pub changed_there: usize,
    pub directory: Option<String>,
    pub computer: Option<String>,
}

pub struct Asked<'a> {
    pub cwd: &'a Path,
    pub machine: &'a str,
    pub command: &'a str,
    /// Run in this directory there as it is, instead of on this project's code.
    pub within: Option<&'a str>,
}

/// What happens while a command is followed.
pub enum Event<'a> {
    /// The record changed.
    About(&'a Record),
    Output(&'a [u8]),
    /// Something a reader may want to know, such as a lost connection.
    Note(String),
}

/// Copies of a project keep to one place per machine, whatever worktree they
/// come from.
fn place(name: &str, objects: &Path) -> String {
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(objects.as_os_str().as_encoded_bytes());
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || "._-".contains(c) {
            c
        } else {
            '_'
        }
    };
    let name: String = name.chars().map(plain).take(60).collect();
    let name = name.trim_start_matches(['.', '-']);
    format!("{name}-{:08x}", hash.finish() as u32)
}

/// One word for a shell.
pub fn sh(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let all = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            let letter = LETTERS[(all >> (18 - 6 * i) & 63) as usize] as char;
            out.push(if i > three.len() { '=' } else { letter });
        }
    }
    out
}

/// Takes what the script says out of what it passes on.
struct Marked {
    mark: Vec<u8>,
    held: Vec<u8>,
    /// Since the first word of the script.
    open: bool,
}

enum Piece<'a> {
    Said(&'a str),
    Bytes(&'a [u8]),
}

impl Marked {
    fn push(&mut self, bytes: &[u8], mut on: impl FnMut(Piece)) {
        self.held.extend(bytes);
        loop {
            let at = self
                .held
                .windows(self.mark.len())
                .position(|w| w == self.mark);
            let end = at.unwrap_or_else(|| {
                // What may still become a mark waits for the rest of it.
                let most = self.held.len().min(self.mark.len() - 1);
                let start = (0..=most)
                    .rev()
                    .find(|n| self.held.ends_with(&self.mark[..*n]));
                self.held.len() - start.unwrap_or(0)
            });
            if self.open && end > 0 {
                on(Piece::Bytes(&self.held[..end]));
            }
            self.held.drain(..end);
            if at.is_none() {
                return;
            }
            let rest = &self.held[self.mark.len()..];
            let Some(line) = rest.iter().position(|b| *b == b'\n') else {
                return;
            };
            self.open = true;
            on(Piece::Said(&String::from_utf8_lossy(&rest[..line])));
            self.held.drain(..self.mark.len() + line + 1);
        }
    }
}

/// How one connection ended.
#[derive(Debug, PartialEq)]
enum Contact {
    /// The script said its last word.
    Said,
    /// `ssh` never got in, so nothing can have run there.
    Refused(State, String),
    /// It broke, or it never became clear what happened.
    Broke(String),
}

/// The last words before the remote shell had a say are `ssh`'s own.
fn refused(stderr: &str, host: &str) -> Option<State> {
    let line = stderr.lines().rfind(|l| !l.trim().is_empty())?.trim();
    let after_host = line.split_once(": ").filter(|(who, _)| who.ends_with(host));
    let denied = after_host.is_some_and(|(_, said)| said.starts_with("Permission denied ("));
    if denied || line == "Host key verification failed." {
        Some(State::LoginRequired)
    } else if line.starts_with("ssh: connect to host ")
        || line.starts_with("ssh: Could not resolve hostname ")
    {
        Some(State::Unreachable)
    } else {
        None
    }
}

pub struct Link<'a> {
    store: &'a Store,
    name: &'a str,
    machine: &'a Machine,
}

impl<'a> Link<'a> {
    pub fn new(store: &'a Store, name: &'a str, machine: &'a Machine) -> Self {
        Self {
            store,
            name,
            machine,
        }
    }

    /// Runs the script there. `said` gets its words, `bytes` what comes between.
    async fn contact(
        &self,
        vars: &[(&str, &str)],
        paths: &[String],
        said: &mut dyn FnMut(&str),
        bytes: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Contact> {
        let mark = format!("oms-v2-{:016x}", fresh());
        let mut text = format!("MARK={mark}\nROOT={}\n", sh(&self.machine.root));
        for (name, value) in vars {
            text += &format!("{name}={}\n", sh(value));
        }
        let paths: Vec<_> = paths.iter().map(|p| sh(p)).collect();
        text += &format!("PATHS=({})\n{SCRIPT}", paths.join(" "));
        // Any login shell reads this. The shell behind the pipe hands over at once,
        // so that nothing in the script can read the script as its input.
        let text = format!("exec bash -c {} </dev/null\n", sh(&text));
        let far = format!("echo {} | base64 -d | sh", base64(text.as_bytes()));
        let host = self.machine.host(self.name);
        let args = OPTIONS.iter().copied().chain(["--", host, &far]);
        let spec = Spec {
            program: "ssh".into(),
            args: args.map(OsString::from).collect(),
            env: process::helper_env(&[("LC_ALL", "C")]),
            merged: false,
            cwd: "/".into(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: LONGEST,
        };
        let (stop, cancel) = watch::channel(false);
        let last = Cell::new(false);
        let heard = Cell::new(false);
        let mut marked = Marked {
            mark: format!("\n{mark} ").into_bytes(),
            held: Vec::new(),
            open: false,
        };
        let run = process::stream(
            spec,
            None,
            cancel,
            |_| {},
            |chunk| {
                let mut go_on = true;
                marked.push(chunk, |piece| match piece {
                    Piece::Said(line) => {
                        heard.set(true);
                        last.set(!line.starts_with("at ") && line != "files");
                        said(line);
                    }
                    Piece::Bytes(b) => go_on &= bytes(b),
                });
                go_on
            },
        );
        let watchdog = async {
            tokio::time::sleep(ANSWER).await;
            if !heard.get() {
                let _ = stop.send(true);
            }
            std::future::pending().await
        };
        let exit = tokio::select! {
            exit = run => exit?,
            () = watchdog => unreachable!("it never ends"),
        };
        let words = scrub::redact(exit.stderr.trim()).into_owned();
        if last.get() {
            machines::met(self.store, self.name, State::Available, None);
            return Ok(Contact::Said);
        }
        if !heard.get()
            && let Some(state) = refused(&words, host)
        {
            let line = words.lines().last().unwrap_or_default().to_string();
            machines::met(self.store, self.name, state, Some(line.clone()));
            return Ok(Contact::Refused(state, line));
        }
        let why = match exit.end {
            End::Cancelled => "it connects but does not answer".into(),
            _ if words.is_empty() => "the connection ended".into(),
            _ => scrub::tail(&words, 300).to_string(),
        };
        machines::met(self.store, self.name, State::Unknown, Some(why.clone()));
        Ok(Contact::Broke(why))
    }

    /// Brings a commit over, straight from here: no hosting service sees it.
    async fn push(&self, code: &Sendable, repo: &str) -> Result<()> {
        let ssh = format!("ssh {}", OPTIONS.join(" "));
        let env = [
            ("GIT_SSH_COMMAND", ssh.as_str()),
            ("GIT_SSH_VARIANT", "ssh"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("LC_ALL", "C"),
        ];
        let to = format!("{}:{repo}", self.machine.host(self.name));
        let what = format!("{}:refs/oms/{}", code.commit, code.commit);
        let args = [
            "-c",
            "core.hooksPath=/dev/null",
            "push",
            "--quiet",
            &to,
            &what,
        ];
        let (status, _, err) = process::capture(Spec {
            program: "git".into(),
            args: args.map(Into::into).into(),
            env: process::helper_env(&env),
            merged: false,
            cwd: code.repo.clone(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: PUSH,
        })
        .await?;
        match status {
            0 => Ok(()),
            _ => Err(Failure::new(
                FailureKind::TransportError,
                format!("could not send the code: {}", scrub::redact(err.trim())),
            )),
        }
    }

    /// One short look: is it there, and what has it got. The user asked for it.
    pub async fn look(&self) -> Result<String> {
        let mut answer = None;
        let contact = self
            .contact(
                &[("DO", "look"), ("PROJECT", "-"), ("ID", "-")],
                &[],
                &mut |line| answer = Some(line.to_string()),
                &mut |_| true,
            )
            .await?;
        match (contact, answer) {
            (Contact::Said, Some(line)) => {
                let mut words = line.split(' ').skip(1);
                let computer = words.next().unwrap_or("?").to_string();
                let room = words.next().and_then(|r| r.parse::<u64>().ok());
                let room = room.map_or("nothing can be written".into(), |kb| {
                    format!("{} GB free", kb >> 20)
                });
                let tools: Vec<_> = words.filter(|w| !w.is_empty()).collect();
                Ok(format!("{computer}, {room}, has {}", tools.join(" ")))
            }
            (Contact::Refused(_, why) | Contact::Broke(why), _) => {
                Err(Failure::new(FailureKind::TransportError, why))
            }
            (Contact::Said, None) => Err(Failure::new(FailureKind::Unknown, "no answer")),
        }
    }
}

/// A number nobody else has: it is in names that must not meet.
fn fresh() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(std::process::id())
}

fn save(store: &Store, record: &Record) -> Result<()> {
    let text = serde_json::to_vec_pretty(record);
    let text = text.map_err(|e| Failure::invalid(e.to_string()))?;
    write_atomic(&store.remote().join(format!("{}.json", record.id)), &text)
}

pub fn load(store: &Store, id: &str) -> Result<Record> {
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
    let text = plain.then(|| std::fs::read(store.remote().join(format!("{id}.json"))));
    let text = text.and_then(|t| t.ok());
    let text = text.ok_or_else(|| Failure::invalid(format!("no command `{id}` was started")))?;
    serde_json::from_slice(&text).map_err(|e| Failure::invalid(format!("{id}: {e}")))
}

/// Newest first.
pub fn records(store: &Store) -> Vec<Record> {
    let files = std::fs::read_dir(store.remote()).into_iter().flatten();
    let names = files.filter_map(|f| f.ok()?.file_name().into_string().ok());
    let ids = names.filter_map(|n| n.strip_suffix(".json").map(String::from));
    let mut all: Vec<_> = ids.filter_map(|id| load(store, &id).ok()).collect();
    all.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    all
}

/// Ended ones make room; one that may still run is kept, whatever its age.
fn prune(store: &Store) {
    let over = |r: &Record| !matches!(r.progress, Progress::Running | Progress::Unknown);
    for old in records(store).into_iter().skip(MOST_RECORDS).filter(over) {
        let _ = std::fs::remove_file(store.remote().join(format!("{}.json", old.id)));
    }
}

/// Starts a command there and follows it to its end.
pub async fn start(
    store: &Store,
    cfg: &Config,
    asked: &Asked<'_>,
    on: &mut dyn FnMut(Event),
) -> Result<Record> {
    let barred = Project::load(asked.cwd)?.bars(asked.machine);
    let machine = machines::allowed(cfg, asked.machine, barred)?;
    let id = format!("m{:x}{:04x}", crate::now(), fresh() as u16);
    let code = match asked.within {
        Some(_) => None,
        None => {
            let index = store.remote().join(format!("{id}.index"));
            let code = workspace::sendable(asked.cwd, &index).await;
            let _ = std::fs::remove_file(&index);
            let code = code.map_err(|e| {
                let hint = "--in DIRECTORY runs a command there without sending code";
                Failure::new(e.kind, format!("{}; {hint}", e.message))
            })?;
            if !code.left_out.is_empty() {
                let names = code.left_out[..code.left_out.len().min(10)].join(", ");
                on(Event::Note(format!("stays here: {names}")));
            }
            Some(code)
        }
    };
    let (project, place) = match workspace::project(asked.cwd).await {
        Some((name, objects)) => (name.clone(), place(&name, &objects)),
        None => ("-".into(), "none".into()),
    };
    let mut record = Record {
        id,
        machine: asked.machine.into(),
        project,
        place,
        command: scrub::redact(scrub::head(asked.command, 500)).into_owned(),
        started_at: crate::now(),
        seen_at: crate::now(),
        progress: Progress::Unknown,
        head: code.as_ref().map(|c| c.head.clone()),
        changed: code.as_ref().map_or(0, |c| c.changed),
        commit: None,
        changed_there: 0,
        directory: None,
        computer: None,
    };
    let setup = machine.setup.as_deref().unwrap_or_default();
    let job = format!("{setup}\n{}", asked.command);
    let inside = code.as_ref().map(|c| c.inside.display().to_string());
    let vars = [
        ("COMMIT", code.as_ref().map_or("", |c| &c.commit)),
        ("IN", asked.within.unwrap_or_default()),
        ("SUB", inside.as_deref().unwrap_or_default()),
        ("JOB", &job),
        ("DATA", machine.data.as_deref().unwrap_or_default()),
        ("SCRATCH", machine.scratch.as_deref().unwrap_or_default()),
    ];
    save(store, &record)?;
    prune(store);
    let link = Link::new(store, asked.machine, machine);
    let done = follow(
        &link,
        &mut record,
        Some(First {
            code: code.as_ref(),
            vars: &vars,
        }),
        on,
    )
    .await;
    save(store, &record)?;
    done.map(|()| record)
}

/// Follows a command that was started before, from the first byte of its output.
pub async fn attach(
    store: &Store,
    cfg: &Config,
    id: &str,
    on: &mut dyn FnMut(Event),
) -> Result<Record> {
    let mut record = load(store, id)?;
    let name = record.machine.clone();
    let link = Link::new(store, &name, machines::known(cfg, &name)?);
    let done = follow(&link, &mut record, None, on).await;
    save(store, &record)?;
    done.map(|()| record)
}

/// Ends a command there. The user asked for it.
pub async fn stop(store: &Store, cfg: &Config, id: &str) -> Result<Record> {
    let mut record = load(store, id)?;
    let name = record.machine.clone();
    let link = Link::new(store, &name, machines::known(cfg, &name)?);
    let mut heard = None;
    let vars = [("DO", "stop"), ("PROJECT", &*record.place), ("ID", id)];
    let contact = link
        .contact(
            &vars,
            &[],
            &mut |line| heard = Some(word(line)),
            &mut |_| true,
        )
        .await?;
    let progress = settled(contact, heard)?;
    record.progress = progress;
    record.seen_at = crate::now();
    save(store, &record)?;
    Ok(record)
}

/// Brings files of a command's directory here, into a new directory of its own.
pub async fn fetch(store: &Store, cfg: &Config, id: &str, paths: &[String]) -> Result<PathBuf> {
    let record = load(store, id)?;
    let link = Link::new(
        store,
        &record.machine,
        machines::known(cfg, &record.machine)?,
    );
    let to = store.remote().join(format!("{id}-{:04x}", fresh() as u16));
    let pack = to.with_extension("tar");
    let mut file = std::fs::File::create_new(&pack)?;
    let (mut heard, mut room, mut failed) = (None, MOST_BYTES * 2, None);
    let most = MOST_BYTES.to_string();
    let vars = [
        ("DO", "get"),
        ("PROJECT", &*record.place),
        ("ID", id),
        ("MOST", &most),
    ];
    let contact = link
        .contact(
            &vars,
            paths,
            &mut |line| heard = Some(word(line)),
            &mut |bytes| {
                room = room.saturating_sub(bytes.len() as u64);
                failed = file.write_all(bytes).err();
                room > 0 && failed.is_none()
            },
        )
        .await;
    let outcome = async {
        let ended = settled(contact?, heard)?;
        if let Some(e) = failed {
            return Err(e.into());
        }
        if ended != Progress::Ended(0) {
            return Err(Failure::new(
                FailureKind::CommandFailed,
                "they could not all be read",
            ));
        }
        crate::store::private_dir(&to)?;
        let args: [&std::ffi::OsStr; 6] = [
            "-x".as_ref(),
            "-f".as_ref(),
            pack.as_ref(),
            "-C".as_ref(),
            to.as_ref(),
            "--no-same-permissions".as_ref(),
        ];
        let (code, _, err) = process::capture(Spec {
            program: "tar".into(),
            args: args.map(Into::into).into(),
            env: process::helper_env(&[]),
            merged: false,
            cwd: "/".into(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(600),
        })
        .await?;
        match code {
            0 => Ok(to.clone()),
            _ => Err(Failure::new(FailureKind::CommandFailed, err)),
        }
    }
    .await;
    let _ = std::fs::remove_file(&pack);
    outcome
}

/// What the script says besides the bytes it passes on.
enum Word {
    /// It knows the command: the commit, files that differ, the computer, the directory.
    At(String, usize, String, String),
    /// It lacks the commit; this is where it goes.
    Need(String),
    End(i32),
    Lost,
    Never,
    No(String),
    Other,
}

fn word(line: &str) -> Word {
    let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
    match what {
        "at" => {
            let mut parts = rest.splitn(4, ' ').map(String::from);
            let mut next = || parts.next().unwrap_or_default();
            let (commit, changed) = (next(), next());
            Word::At(commit, changed.trim().parse().unwrap_or(0), next(), next())
        }
        "need" => Word::Need(rest.into()),
        "end" => rest.trim().parse().map_or(Word::Lost, Word::End),
        "lost" => Word::Lost,
        "never" => Word::Never,
        "no" => Word::No(rest.into()),
        _ => Word::Other,
    }
}

/// The answer to a question that is asked once.
fn settled(contact: Contact, heard: Option<Word>) -> Result<Progress> {
    let trouble = |why: String| Err(Failure::new(FailureKind::TransportError, why));
    match (contact, heard) {
        (Contact::Said, Some(Word::End(code))) => Ok(Progress::Ended(code)),
        (Contact::Said, Some(Word::Never)) => Err(Failure::invalid("it never started there")),
        (Contact::Said, Some(Word::No(why))) => Err(Failure::invalid(why)),
        (Contact::Said, _) => trouble("no clear answer".into()),
        (Contact::Refused(_, why) | Contact::Broke(why), _) => trouble(why),
    }
}

/// What only a start needs.
#[derive(Clone, Copy)]
struct First<'a> {
    code: Option<&'a Sendable>,
    vars: &'a [(&'a str, &'a str)],
}

/// Looks at a command until it has ended. With `first`, starts it before.
async fn follow(
    link: &Link<'_>,
    record: &mut Record,
    first: Option<First<'_>>,
    on: &mut dyn FnMut(Event),
) -> Result<()> {
    let (id, place) = (record.id.clone(), record.place.clone());
    let (mut start, mut from, mut sent) = (first.is_some(), 0u64, false);
    let (mut pause, mut quiet) = (Duration::from_secs(2), None::<Instant>);
    loop {
        let at = from.to_string();
        let mut vars = vec![
            ("DO", if start { "run" } else { "follow" }),
            ("PROJECT", &*place),
            ("ID", &*id),
            ("FROM", &*at),
        ];
        if let Some(First { vars: more, .. }) = first.filter(|_| start) {
            vars.extend(more);
        }
        let (mut last, mut met) = (None, None);
        let events = std::cell::RefCell::new(&mut *on);
        let contact = link
            .contact(
                &vars,
                &[],
                &mut |line| match word(line) {
                    Word::At(commit, changed, computer, directory) => {
                        let mut known = record.clone();
                        known.progress = Progress::Running;
                        known.seen_at = crate::now();
                        known.commit = (commit != "-").then_some(commit);
                        known.changed_there = changed;
                        known.computer = Some(computer);
                        known.directory = Some(directory);
                        // Saved at once: this process may not live to the end.
                        let _ = save(link.store, &known);
                        (events.borrow_mut())(Event::About(&known));
                        met = Some(known);
                    }
                    other => last = Some(other),
                },
                &mut |bytes| {
                    from += bytes.len() as u64;
                    (events.borrow_mut())(Event::Output(bytes));
                    true
                },
            )
            .await?;
        if let Some(known) = met {
            *record = known;
            (start, quiet, pause) = (false, None, Duration::from_secs(2));
        }
        record.seen_at = crate::now();
        let no = |why: String| Err(Failure::new(FailureKind::CommandFailed, why));
        let why = match (contact, last) {
            (Contact::Said, Some(Word::Need(repo))) => {
                let code = first.and_then(|f| f.code).filter(|_| start && !sent);
                let Some(code) = code else {
                    record.progress = Progress::Never;
                    return no("the code was sent and is not there".into());
                };
                sent = true;
                if let Err(e) = link.push(code, &repo).await {
                    record.progress = Progress::Never;
                    return Err(e);
                }
                continue;
            }
            (Contact::Said, Some(Word::End(code))) => {
                record.progress = Progress::Ended(code);
                return Ok(());
            }
            (Contact::Said, Some(Word::Lost)) => {
                record.progress = Progress::Lost;
                return Ok(());
            }
            (Contact::Said, Some(Word::Never)) => {
                record.progress = Progress::Never;
                return no("it never started there".into());
            }
            (Contact::Said, Some(Word::No(why))) if start => {
                record.progress = Progress::Never;
                return no(why);
            }
            (Contact::Said, Some(Word::No(why))) => why,
            (Contact::Said, _) => "no clear answer".into(),
            (Contact::Refused(_, why), _) if start => {
                record.progress = Progress::Never;
                return Err(Failure::new(FailureKind::TransportError, why));
            }
            (Contact::Refused(_, why) | Contact::Broke(why), _) => why,
        };
        // It may run or not. From here on only look; the script settles which it is.
        start = false;
        save(link.store, record)?;
        let since = *quiet.get_or_insert_with(Instant::now);
        if since.elapsed() > PATIENCE {
            return Err(Failure::new(
                FailureKind::TransportError,
                format!("nobody can tell whether it runs: {why}"),
            ));
        }
        on(Event::Note(format!("{why}; looking again")));
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(60));
    }
}
