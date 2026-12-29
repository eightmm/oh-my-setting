//! SSH framing, connection outcomes and the wire protocol shared by remote commands.

use super::{Link, MOST_TEXT, Progress, fresh, recover::moved, sh};
use crate::{
    config::{Config, Machine, Paths},
    machines::{self, State},
    process::{self, End, Spec},
    scrub,
    store::Store,
    types::{Failure, FailureKind, Result},
    workspace::Sendable,
};
use std::{
    collections::HashMap,
    ffi::OsString,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::sync::watch;

const SCRIPT: &str = include_str!("../remote.sh");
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
/// The words that end a connection as it should.
const LAST: [&str; 7] = ["end", "need", "no", "never", "lost", "job", "refused"];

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

/// What the login shell there is told. A login file that reads its input would take the
/// start of the script, and the rest might still mean something: then nothing runs.
const SHELL: &str = "exec bash --norc -c 'read -r l; [ \"$l\" = oms ] && exec bash --norc -s; \
                     echo \"a login file there reads what is meant for OMS\" >&2'";
const EATEN: &str = "a login file there reads what is meant for OMS";

/// How one connection ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Contact {
    /// The script said its last word.
    Said,
    /// `ssh` never got in, so nothing can have run there.
    Refused(State, String),
    /// It broke, or it never became clear what happened. False when the script was
    /// never heard.
    Broke(String, bool),
}

/// The last words before the remote shell had a say are `ssh`'s own.
fn refused(stderr: &str) -> Option<State> {
    let line = stderr.lines().rfind(|l| !l.trim().is_empty())?.trim();
    // `user@host: Permission denied (publickey).`, with the name the server goes by.
    let after_host = line.split_once(": ").filter(|(who, _)| who.contains('@'));
    let denied = after_host.is_some_and(|(_, said)| said.starts_with("Permission denied ("));
    let denied = denied || line.ends_with("Too many authentication failures");
    if denied || line == "Host key verification failed." {
        Some(State::LoginRequired)
    } else if line.starts_with("ssh: connect to host ")
        || line.starts_with("ssh: Could not resolve hostname ")
        // Its jump host answers, and does not reach it. Older clients say more after it.
        || stderr.lines().any(|l| l.trim() == "stdio forwarding failed")
    {
        Some(State::Unreachable)
    } else if line == EATEN {
        Some(State::Unknown)
    } else {
        None
    }
}

impl<'a> Link<'a> {
    pub fn new(store: &'a Store, name: &'a str, machine: &'a Machine) -> Self {
        Self {
            store,
            name,
            machine,
            collection: None,
            by: super::By::User,
        }
    }

    pub(super) fn check_collection(&self) -> Result<()> {
        if let Some((project, rules)) = self.collection {
            let cfg = Config::for_machines(&Paths::from_env()?)?;
            if cfg.machines.get(self.name) != Some(self.machine) || cfg.results(project) != rules {
                return Err(Failure::invalid(
                    "automatic collection paused: machine or result settings changed",
                ));
            }
        }
        Ok(())
    }

    /// The device that the machine's `tailscale` means, once it was seen.
    pub(crate) fn device(&self) -> Option<String> {
        machines::device(self.store, self.name, self.machine.tailscale.as_ref()?)
    }

    /// Whether the machine is still the place that this ran on, as far as is known.
    pub(crate) fn holds(&self, record: &super::Record) -> bool {
        self.same_device(record) && moved(self, record).is_none()
    }

    pub(super) fn same_device(&self, record: &super::Record) -> bool {
        let Some(then) = record.device.as_ref() else {
            return true;
        };
        let Some(wanted) = self.machine.tailscale.as_ref() else {
            return false;
        };
        // One that was not seen yet is known only where the configuration has its id.
        self.device().as_ref().unwrap_or(wanted) == then
    }

    /// Refuses what is about a run on the device that had this machine's name before, or
    /// about one that lives where the name led then. One that has ended loses nothing by
    /// being asked for elsewhere.
    pub(super) fn held(&self, record: &super::Record) -> Result<()> {
        let (id, name) = (&record.id, self.name);
        if self.same_device(record) {
            let Some((host, root)) = moved(self, record).filter(|_| record.live()) else {
                return Ok(());
            };
            return Err(Failure::invalid(format!(
                "{id} was started on {host} (root {root}), and {name} means {} (root {}) now; \
                 restore that until it has ended, or `oms attach {id} --forget` drops its record",
                self.machine.host(name),
                self.machine.root
            )));
        }
        let then = record.device.as_deref().unwrap_or_default();
        if self.machine.tailscale.is_none() {
            return Err(Failure::invalid(format!(
                "{id} was started on Tailscale device {then}, and {name} no longer sets \
                 `tailscale`; restore tailscale = \"{then}\" if it is still that device, or \
                 `oms attach {id} --forget` to drop its record"
            )));
        }
        if self.device().is_none() {
            return Err(Failure::invalid(format!(
                "Tailscale cannot tell now whether {name} is still the device that {id} was \
                 started on; try again when it answers"
            )));
        }
        Err(Failure::invalid(format!(
            "{id} was started on the device that was {name} before ({then}); \
             `oms attach {id} --forget` drops its record"
        )))
    }

    /// Runs the script there. `said` gets its words, `bytes` what comes between.
    pub(crate) async fn contact(
        &self,
        vars: &[(&str, &str)],
        paths: &[String],
        said: &mut (dyn FnMut(&str) + Send),
        bytes: &mut (dyn FnMut(&[u8]) -> bool + Send),
    ) -> Result<Contact> {
        // What another device says would be taken for this machine's.
        machines::same_device(self.store, self.name, self.machine).await?;
        self.check_collection()?;
        let mark = format!("oms-v2-{:016x}", fresh());
        let root = sh(&self.machine.root);
        let setup = sh(self.machine.setup.as_deref().unwrap_or_default());
        let mut text = format!("MARK={mark}\nROOT={root}\nSETUP={setup}\n");
        for (name, value) in vars {
            text += &format!("{name}={}\n", sh(value));
        }
        let paths: Vec<_> = paths.iter().map(|p| sh(p)).collect();
        text += &format!("PATHS=({})\n", paths.join(" "));
        // Each connection sends all of it; its comments are only for whoever reads the file.
        let code = |line: &&str| !line.trim_start_matches('\t').starts_with("# ");
        if vars.contains(&("DO", "look")) {
            for part in [super::facts::HARDWARE_PROBE, super::facts::RESERVE] {
                text.extend(part.split_inclusive('\n').filter(code));
            }
        }
        text.extend(SCRIPT.split_inclusive('\n').filter(code));
        // Any login shell reads the one word of this. The script itself comes as input: on
        // a command line every user there could read it. It is a function so that nothing
        // of it runs before all of it has arrived, and nothing in it can read the rest.
        let text = format!("oms\nmain() {{\n{text}\n}}\nmain </dev/null\nexit\n");
        let host = self.machine.host(self.name);
        let args = OPTIONS.iter().copied();
        let args = args.chain(["--", host, SHELL]);
        let spec = Spec {
            program: "ssh".into(),
            args: args.map(OsString::from).collect(),
            env: process::helper_env(&[]),
            merged: false,
            cwd: "/".into(),
            stdin: text.into_bytes(),
            hold_stdin: false,
            timeout: LONGEST,
        };
        let (stop, cancel) = watch::channel(false);
        let last = AtomicBool::new(false);
        let heard = AtomicBool::new(false);
        let mut marked = Marked {
            mark: format!("\n{mark} ").into_bytes(),
            held: Vec::new(),
            open: false,
        };
        // The command there outlives a link that breaks; the link itself is a helper.
        let mut helper = None;
        let run = process::stream(
            spec,
            None,
            cancel,
            |id| helper = Some(process::Helper::new(&id)),
            |chunk| {
                let mut go_on = true;
                marked.push(chunk, |piece| match piece {
                    Piece::Said(line) => {
                        heard.store(true, Relaxed);
                        let word = line.split(' ').next().unwrap_or_default();
                        last.store(LAST.contains(&word), Relaxed);
                        said(line);
                    }
                    Piece::Bytes(b) => go_on &= bytes(b),
                });
                go_on
            },
        );
        let watchdog = async {
            tokio::time::sleep(ANSWER).await;
            if !heard.load(Relaxed) {
                let _ = stop.send(true);
            }
            std::future::pending().await
        };
        let exit = tokio::select! {
            exit = run => exit?,
            () = watchdog => unreachable!("it never ends"),
        };
        let words = scrub::redact(exit.stderr.trim()).into_owned();
        if last.load(Relaxed) {
            machines::met(self.store, self.name, State::Available, None);
            return Ok(Contact::Said);
        }
        let heard = heard.load(Relaxed);
        if !heard && let Some(state) = refused(&words) {
            let why = scrub::tail(&words, 300).to_string();
            machines::met(self.store, self.name, state, Some(why.clone()));
            return Ok(Contact::Refused(state, why));
        }
        let why = match exit.end {
            End::Cancelled => "it connects but does not answer".into(),
            _ if words.is_empty() => "the connection ended".into(),
            _ => scrub::tail(&words, 300).to_string(),
        };
        machines::met(self.store, self.name, State::Unknown, Some(why.clone()));
        Ok(Contact::Broke(why, heard))
    }

    /// Brings a commit over, straight from here: no hosting service sees it.
    pub(super) async fn push(&self, code: &Sendable, repo: &str) -> Result<()> {
        let ssh = format!("ssh {}", OPTIONS.join(" "));
        let env = [
            ("GIT_SSH_COMMAND", ssh.as_str()),
            ("GIT_SSH_VARIANT", "ssh"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ];
        let to = format!("{}:{repo}", self.machine.host(self.name));
        let what = format!("{}:refs/oms/{}", code.commit, code.commit);
        let args = [
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "push.pushOption=",
            "push",
            "--quiet",
            // The user may have set these for pushes to a hosting service. Submodules
            // would even go there.
            "--no-recurse-submodules",
            "--no-follow-tags",
            "--no-signed",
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
        let hint = match err.contains("bad line length character") {
            true => "; a login file there prints something, also without a terminal",
            false => "",
        };
        match status {
            0 => Ok(()),
            _ => Err(Failure::new(
                FailureKind::TransportError,
                format!(
                    "could not send the code: {}{}",
                    scrub::redact(err.trim()),
                    hint
                ),
            )),
        }
    }

    /// Runs the script for an answer in parts, each begun by the word in `names`.
    pub(crate) async fn parts(
        &self,
        vars: &[(&str, &str)],
        names: &[&'static str],
        limit: Duration,
        said: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(Contact, HashMap<&'static str, String>)> {
        let texts = Mutex::new(Vec::<(&'static str, Vec<u8>)>::new());
        let mut word = |line: &str| match names.iter().find(|n| **n == line) {
            Some(name) => texts.lock().unwrap().push((name, Vec::new())),
            None => said(line),
        };
        let mut bytes = |more: &[u8]| {
            let mut texts = texts.lock().unwrap();
            let Some((_, text)) = texts.last_mut() else {
                return true;
            };
            text.extend(more);
            text.len() < MOST_TEXT
        };
        let contact = self.contact(vars, &[], &mut word, &mut bytes);
        // What had come until then counts.
        let contact = match tokio::time::timeout(limit, contact).await {
            Ok(contact) => contact?,
            Err(_) => {
                let why = format!("no whole answer in {} s", limit.as_secs());
                machines::met(self.store, self.name, State::Unknown, Some(why.clone()));
                Contact::Broke(why, true)
            }
        };
        let texts = texts.into_inner().unwrap().into_iter();
        let read = |(name, text): (_, Vec<u8>)| (name, String::from_utf8_lossy(&text).into_owned());
        Ok((contact, texts.map(read).collect()))
    }
}

/// When something began and ended, by that machine's clock.
pub(super) type Span = (Option<i64>, Option<i64>);

/// What the script says besides the bytes it passes on.
pub(super) enum Word {
    /// It knows the command: the commit, files that differ, the computer, the directory.
    At(String, usize, String, String),
    /// Its dataset names the version that was asked for.
    Checked,
    /// It lacks the commit; this is where it goes.
    Need(String),
    End(i32),
    /// When the command began and ended; its `End` follows.
    Ran(Span),
    /// Gone without an exit code. Of a submission nobody heard back from, what the queue
    /// showed: `none`, `many`, `abroad`, or nothing when nobody could read it.
    Lost(String),
    Never,
    No(String),
    /// Slurm did not take the job.
    Not(String),
    /// For whoever waits.
    Note(String),
    /// The number Slurm gave.
    Job(String),
    /// How a command stands that nobody follows, its exit code, `lost`, `alive` or
    /// `never`, and when it began and ended.
    Run(String, String, Span),
    /// The machine's clock, in Unix seconds.
    Clock(i64),
    /// Bytes of a file follow: its size and time, how many of them were here, its name.
    File(u64, i64, u64, String),
    /// A file that came whole before: there it is still the same, or it is not.
    Same(String),
    Differs(String),
    /// A file that cannot be sent: why, and its name.
    Bad(String, String),
    /// A file over what may come by itself: its size and time, and its name.
    Stays(u64, i64, String),
    /// What Git calls the content of a file that was sent, `-` or `changed`, and its name.
    Sum(String, String),
    /// Runs that used the same copy since.
    Later(String),
    Other,
}

pub(super) fn word(line: &str) -> Word {
    let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
    let text = || scrub::visible(&scrub::redact(rest), false);
    // `-` for what left no trace.
    let span = |words: &str| {
        let mut times = words.split(' ').map(|w| w.trim().parse().ok());
        let mut next = || times.next().flatten();
        (next(), next())
    };
    match what {
        "at" => {
            let mut parts = rest.splitn(4, ' ').map(String::from);
            let mut next = || parts.next().unwrap_or_default();
            let (commit, changed) = (next(), next());
            Word::At(commit, changed.trim().parse().unwrap_or(0), next(), next())
        }
        "need" => Word::Need(rest.into()),
        "end" => (rest.trim().parse()).map_or_else(|_| Word::Lost(String::new()), Word::End),
        "lost" => Word::Lost(rest.trim().into()),
        "never" => Word::Never,
        "checked" => Word::Checked,
        "ran" => Word::Ran(span(rest)),
        "no" => Word::No(text()),
        "refused" => Word::Not(text()),
        "note" => Word::Note(text()),
        "job" => Word::Job(rest.trim().into()),
        "clock" => rest.trim().parse().map_or(Word::Other, Word::Clock),
        "run" => {
            let (id, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let (how, times) = rest.split_once(' ').unwrap_or((rest, ""));
            Word::Run(id.into(), how.trim().into(), span(times))
        }
        "file" => {
            let mut parts = rest.splitn(4, ' ');
            let mut next = || parts.next().unwrap_or_default();
            match (next().parse(), next().parse(), next().parse()) {
                (Ok(size), Ok(time), Ok(from)) => Word::File(size, time, from, next().into()),
                _ => Word::Other,
            }
        }
        "stays" => {
            let mut parts = rest.splitn(3, ' ');
            let mut next = || parts.next().unwrap_or_default();
            match (next().parse(), next().parse()) {
                (Ok(size), Ok(time)) => Word::Stays(size, time, next().into()),
                _ => Word::Other,
            }
        }
        "same" => Word::Same(rest.into()),
        "differs" => Word::Differs(rest.into()),
        "bad" | "sum" => {
            let (first, name) = rest.split_once(' ').unwrap_or((rest, ""));
            let of = if what == "bad" { Word::Bad } else { Word::Sum };
            of(first.into(), name.into())
        }
        "later" => Word::Later(rest.into()),
        _ => Word::Other,
    }
}

/// The answer to a question that is asked once.
pub(super) fn settled(contact: Contact, heard: Option<Word>) -> Result<Progress> {
    let trouble = |why: String| Err(Failure::new(FailureKind::TransportError, why));
    match (contact, heard) {
        (Contact::Said, Some(Word::End(code))) => Ok(Progress::Ended(code)),
        (Contact::Said, Some(Word::Lost(_))) => Ok(Progress::Lost),
        (Contact::Said, Some(Word::Never)) => Err(Failure::invalid("it never started there")),
        (Contact::Said, Some(Word::No(why))) => Err(Failure::invalid(why)),
        (Contact::Said, _) => trouble("no clear answer".into()),
        (Contact::Refused(_, why) | Contact::Broke(why, _), _) => trouble(why),
    }
}

/// The answer to whether `id` was ended. A connection that broke does not say that it was not.
pub(super) fn ended(id: &str, contact: Contact, heard: Option<Word>) -> Result<Progress> {
    let broke = matches!(contact, Contact::Broke(..));
    settled(contact, heard).map_err(|e| match broke {
        true => Failure::new(
            FailureKind::Interrupted,
            format!("{}; {id} may have been stopped all the same", e.message),
        ),
        false => e,
    })
}
