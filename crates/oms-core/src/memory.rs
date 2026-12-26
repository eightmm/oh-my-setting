//! Short notes the user asked to keep across sessions: one file of entries,
//! rewritten under a lock. The model decides what to keep; this module refuses
//! what may not be kept and keeps each note to its project or machine.
use crate::{
    scrub,
    store::{Store, write_atomic},
    types::{Action, Failure, Result, RunRecord},
    workspace,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

/// Characters of one note; a longer text belongs in a file of the project.
const MOST_CHARS: usize = 500;
/// Notes of one project (with its tasks and experiments), of the user, of one machine.
const PER_PROJECT: usize = 300;
const PER_USER: usize = 200;
const PER_MACHINE: usize = 100;
/// Lines of the file in all; obsolete notes go first when there are more.
const MOST_LINES: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    User,
    Machine,
    Project,
    Task,
    Experiment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Preference,
    Constraint,
    Decision,
    Fact,
    Environment,
    SuccessfulProcedure,
    Failure,
    Correction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    ExplicitUserInstruction,
    UserConfirmed,
    Inferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Active,
    Obsolete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub scope: Scope,
    pub kind: Kind,
    /// What the note is about, such as `package-manager`; two active notes of one
    /// key and scope that say different things are a conflict.
    pub key: Option<String>,
    pub content: String,
    pub source: Source,
    pub status: Status,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    pub last_verified: i64,
    /// A historical reference, not proof of the note. Never inherited on correction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_commit: Option<String>,
    /// A recall-time warning only. The note keeps its original source and date.
    #[serde(skip)]
    changed_since: bool,
    /// The Git common directory, so that every worktree shares the notes, or the
    /// directory itself outside Git. Set for project, task and experiment notes.
    pub project: Option<String>,
    /// Host scope for machine notes, observation origin for inferred environments.
    pub machine: Option<String>,
    /// The note this one took the place of, which may be gone since.
    pub replaces: Option<String>,
    /// The note that took this one's place; set only within one scope and place. `remove`
    /// moves it on, but older versions did not: read it through `successor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Fields of a newer version, kept as they are when the file is rewritten.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Where a request comes from.
pub struct Place {
    pub project: String,
    pub machine: String,
}

impl Place {
    pub async fn of(cwd: &Path) -> Self {
        Self {
            project: project(cwd).await.display().to_string(),
            machine: crate::verify::machine(),
        }
    }

    fn sees(&self, e: &Entry) -> bool {
        match e.scope {
            Scope::User => true,
            Scope::Machine => e.machine.as_deref() == Some(&self.machine),
            _ => e.project.as_deref() == Some(&self.project),
        }
    }
}

/// The Git common directory, when it vouches for `cwd` as one of its worktrees; otherwise
/// the top of the worktree, or `cwd` outside Git. A `.git` file that points at another
/// repository's directory does not get that repository's notes.
async fn project(cwd: &Path) -> PathBuf {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    // Ask Git once so a directory move between lookups cannot mix worktrees.
    // Refuse ambiguous paths (including embedded newlines) instead of guessing a scope.
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
        "--git-dir",
    ];
    let paths = workspace::git(cwd, &args, &[]).await.unwrap_or_default();
    let mut paths = paths.lines().map(|p| real(Path::new(p)));
    let (Some(Some(top)), Some(Some(common)), Some(Some(dir)), None) =
        (paths.next(), paths.next(), paths.next(), paths.next())
    else {
        return real(cwd).unwrap_or_else(|| cwd.into());
    };
    let vouched = if dir == common {
        // The main worktree: its `.git` is the common directory.
        real(&top.join(".git")).as_ref() == Some(&common)
    } else {
        // A linked worktree: Git writes back where its `.git` file is.
        let back = std::fs::read_to_string(dir.join("gitdir")).unwrap_or_default();
        dir.starts_with(common.join("worktrees"))
            && real(Path::new(back.trim_end())) == real(&top.join(".git"))
    };
    if vouched { common } else { top }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub content: String,
    /// Scope, kind and source are needed for a new note. A correction keeps the scope,
    /// kind and key of the note it replaces unless they are given, never its source:
    /// without one it is `inferred`.
    pub scope: Option<Scope>,
    pub kind: Option<Kind>,
    pub source: Option<Source>,
    pub key: Option<String>,
    /// The id of the note this one corrects; that one becomes obsolete.
    pub replace: Option<String>,
}

fn file(store: &Store) -> std::path::PathBuf {
    store.memory().join("entries.jsonl")
}

/// The notes, and the lines that are not notes of this version, which are kept as they are.
fn load(store: &Store) -> Result<(Vec<Entry>, Vec<Vec<u8>>)> {
    let bytes = match std::fs::read(file(store)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            return Err(Failure::invalid(format!(
                "the notes cannot be read ({e}); nothing was changed"
            )));
        }
    };
    let (mut notes, mut other) = (Vec::new(), Vec::new());
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        match std::str::from_utf8(line)
            .ok()
            .and_then(|l| serde_json::from_str(l).ok())
        {
            Some(entry) => notes.push(entry),
            None => other.push(line.to_vec()),
        }
    }
    Ok((notes, other))
}

/// Reads, changes and writes the notes while no other process does. It blocks: call it
/// off the async workers.
fn change<T>(
    store: &Store,
    work: impl FnOnce(&mut Vec<Entry>, &[Vec<u8>]) -> Result<T>,
) -> Result<T> {
    let _turn = store.hold("memory/lock", "is writing the notes")?;
    let (mut all, other) = load(store)?;
    let done = work(&mut all, &other)?;
    let mut bytes = Vec::new();
    for line in other {
        bytes.extend(line);
        bytes.push(b'\n');
    }
    for entry in &all {
        bytes.extend(serde_json::to_vec(entry).map_err(std::io::Error::from)?);
        bytes.push(b'\n');
    }
    write_atomic(&file(store), &bytes)?;
    // The rename lasts only once the directory is on disk.
    if let Ok(dir) = std::fs::File::open(store.memory()) {
        let _ = dir.sync_all();
    }
    Ok(done)
}

/// Takes a note out. Those it had taken the place of stay obsolete, and point to the note
/// that took its own place, if any.
fn remove(all: &mut Vec<Entry>, at: usize) -> Entry {
    let gone = all.remove(at);
    for e in all.iter_mut() {
        if e.superseded_by.as_ref() == Some(&gone.id) {
            e.superseded_by = gone.superseded_by.clone();
            e.updated_at = Some(crate::now());
        }
    }
    gone
}

/// The note a `superseded_by` stands for: the one it names while the file holds it, even on
/// a line of a newer version. Older versions left the ID of a note they removed: then it is
/// the note that replaced that one, if any.
fn successor(all: &[Entry], other: &[Vec<u8>], id: &str) -> Option<String> {
    let newer = |line: &Vec<u8>| {
        serde_json::from_slice::<serde_json::Value>(line).is_ok_and(|v| v["id"] == id)
    };
    if all.iter().any(|e| e.id == id) || other.iter().any(newer) {
        return Some(id.to_owned());
    }
    all.iter()
        .find(|e| e.replaces.as_deref() == Some(id))
        .map(|e| e.id.clone())
}

/// The same words, whatever the case and spacing.
fn same(a: &str, b: &str) -> bool {
    let words = |s: &str| {
        s.split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    words(a) == words(b)
}

/// An identifier made of words and short numbers (`ParseUtf8Input`, `HTTPServer2`):
/// mostly lower case, unlike a random or base32 value.
fn worded(v: &str) -> bool {
    // Words of two or more lower-case letters, each perhaps capitalised, all-caps words, and numbers of up to four digits.
    let mut rest = v.trim_matches(['_', '-', '.']);
    let words = loop {
        let start = rest;
        let upper = rest.bytes().take_while(u8::is_ascii_uppercase).count();
        let lower = rest[upper..]
            .bytes()
            .take_while(u8::is_ascii_lowercase)
            .count();
        if lower >= 2 && upper <= 1 {
            rest = &rest[upper + lower..];
        } else if upper >= 2 && lower == 0 {
            rest = &rest[upper..];
        } else if upper >= 2 && lower >= 2 {
            // `HTTPServer`: the last capital starts the next word.
            rest = &rest[upper - 1..];
        } else {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if (1..=4).contains(&digits) {
                rest = &rest[digits..];
            }
        }
        rest = rest.trim_start_matches(['_', '-', '.']);
        if rest.is_empty() {
            break true;
        }
        if rest.len() == start.len() {
            break false;
        }
    };
    let lower = v.bytes().filter(u8::is_ascii_lowercase).count();
    words && lower * 2 >= v.bytes().filter(u8::is_ascii_alphabetic).count()
}

/// A path: short segments of letters, digits, `.`, `_` and `-`, none of them random-looking,
/// and no `+` or `=`, which base64 has (an AWS secret key has `/` too).
fn path_like(v: &str) -> bool {
    let random = |seg: &str| {
        seg.len() >= 8
            && seg.bytes().any(|b| b.is_ascii_uppercase())
            && seg.bytes().any(|b| b.is_ascii_lowercase())
            && seg.bytes().any(|b| b.is_ascii_digit())
            && !worded(seg)
    };
    v.contains('/')
        && !v.contains(['+', '='])
        && v.split('/').all(|seg| {
            seg.len() <= 40
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && !random(seg)
        })
}

/// A value that is something else than a secret: a SHA-1 or SHA-256 in hex, a UUID,
/// a path, or an identifier.
fn plain_value(v: &str) -> bool {
    let hex = v.bytes().all(|b| b.is_ascii_hexdigit());
    let uuid = v.len() == 36
        && v.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    (hex && matches!(v.len(), 40 | 64)) || uuid || path_like(v) || worded(v)
}

/// What looks like a credential beyond what `scrub::redact` hides, best effort: why, if so.
fn secretish(text: &str) -> Option<&'static str> {
    // A Cookie: or Set-Cookie: header at the start of a line, with a name=value.
    let header = text.lines().any(|line| {
        let line = line.trim_start().to_ascii_lowercase();
        ["cookie:", "set-cookie:"].iter().any(|h| {
            line.strip_prefix(h)
                .is_some_and(|v| v.trim_start().split(';').next().unwrap_or("").contains('='))
        })
    });
    if header {
        return Some("a cookie header");
    }
    // A user or token before the host of a web address.
    let lower = text.to_ascii_lowercase();
    let signed = ["http://", "https://"].iter().any(|scheme| {
        lower.match_indices(scheme).any(|(at, _)| {
            let rest = &text[at + scheme.len()..];
            let host = rest.split(|c: char| c.is_whitespace() || c == '/').next();
            host.is_some_and(|h| h.contains('@'))
        })
    });
    if signed {
        return Some("a URL with a user or token");
    }
    let mixed = |run: &str| {
        run.bytes().any(|b| b.is_ascii_uppercase())
            && run.bytes().any(|b| b.is_ascii_lowercase())
            && run.bytes().filter(u8::is_ascii_digit).count() >= 2
    };
    // A key's body without its BEGIN line: a long base64 run.
    let body = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || "+/=".contains(c)))
        .any(|run| run.len() >= 64 && mixed(run) && !run.contains("//"));
    if body {
        return Some("a key body");
    }
    // A long random value alone: mixed case and digits.
    let random = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || "_-+=/".contains(c)))
        .flat_map(|run| run.split('='))
        .any(|run| run.len() >= 24 && mixed(run) && !plain_value(run));
    // After `NAME=` or `NAME:`, a long value of letters and digits, hex or base32 too.
    let assigned = text.match_indices(['=', ':']).any(|(at, _)| {
        let named = text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let value = text[at + 1..].trim_start_matches([' ', '"', '\'']);
        let value: String = value
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "_-+/=".contains(*c))
            .collect();
        named
            && value.len() >= 24
            && value.bytes().any(|b| b.is_ascii_digit())
            && value.bytes().any(|b| b.is_ascii_alphabetic())
            && !plain_value(&value)
    });
    (random || assigned).then_some("a long random-looking value")
}

fn new_id(all: &[Entry]) -> String {
    let taken: HashSet<&str> = all.iter().map(|e| e.id.as_str()).collect();
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64);
    (0u64..)
        .map(|n| format!("m{:06x}", (micros.wrapping_mul(2654435761) ^ n) & 0xffffff))
        .find(|id| !taken.contains(id.as_str()))
        .unwrap_or_default()
}

/// Which notes share a limit, and how many it holds.
fn bucket(e: &Entry) -> (u8, Option<&str>, usize) {
    match e.scope {
        Scope::User => (0, None, PER_USER),
        Scope::Machine => (1, e.machine.as_deref(), PER_MACHINE),
        _ => (2, e.project.as_deref(), PER_PROJECT),
    }
}

/// Keeps a note, or says why not. `true` when it was already known.
///
/// Resolve the citation before taking the notes lock. Do not disclose a run
/// belonging to another session or directory, even by the error it returns.
pub(crate) fn citation(store: &Store, cwd: &Path, session: &str, id: &str) -> Result<RunRecord> {
    let absent = || Failure::invalid("no such finished run in this session and directory");
    if session.trim().is_empty() || !run_id(id) {
        return Err(absent());
    }
    let r = store.load(id).map_err(|_| absent())?;
    if r.id != id
        || r.session.as_deref() != Some(session)
        || r.status.is_live()
        || r.finished_at.is_none()
        || cwd.canonicalize().map_err(|_| absent())? != Path::new(&r.cwd)
    {
        return Err(absent());
    }
    Ok(r)
}

fn run_id(id: &str) -> bool {
    id.strip_prefix('r')
        .is_some_and(|s| (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn recorded_commit(run: &RunRecord) -> Option<String> {
    let o = run.workspace_observation.as_ref()?;
    let (a, b) = (o.before.as_ref()?, o.after.as_ref()?);
    let head = a.head.as_ref()?;
    (run.action == Action::Job
        && a.clean
        && a.index.is_some()
        && !a.changed(b)
        && a.omitted == 0
        && b.omitted == 0
        && matches!(head.len(), 40 | 64)
        && head.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| head.clone())
}

pub(crate) fn save_with_run(
    store: &Store,
    place: &Place,
    s: Save,
    run: Option<&RunRecord>,
) -> Result<(Entry, bool)> {
    let content = s.content.trim();
    if content.is_empty() || content.chars().count() > MOST_CHARS {
        return Err(Failure::invalid(format!(
            "a note has 1 to {MOST_CHARS} characters; keep longer text in a file of the project"
        )));
    }
    let clean = scrub::redact(content);
    let scrubbed = clean.matches(scrub::MARK).count() > content.matches(scrub::MARK).count();
    let cause = if scrubbed {
        Some("a token or secret the scrubber knows")
    } else {
        secretish(content)
    };
    if let Some(cause) = cause {
        return Err(Failure::invalid(format!(
            "this looks like a credential ({cause}), which OMS never stores; nothing was saved"
        )));
    }
    let now = crate::now();
    change(store, |all, other| {
        let prior = s
            .replace
            .as_ref()
            .map(|id| {
                all.iter()
                    .position(|e| &e.id == id && place.sees(e))
                    .ok_or_else(|| Failure::invalid(format!("no note `{id}` here")))
            })
            .transpose()?;
        // Before any rule below trusts the link: a note that is gone neither refuses a
        // correction nor lets a guess replace the user's words. Kept only if this is saved.
        if let Some(i) = prior {
            let next = all[i].superseded_by.as_deref();
            all[i].superseded_by = next.and_then(|id| successor(all, other, id));
        }
        let old = prior.map(|i| &all[i]);
        let (scope, kind) = match (s.scope, s.kind, &old) {
            (Some(scope), Some(kind), _) => (scope, kind),
            (scope, kind, Some(old)) => (scope.unwrap_or(old.scope), kind.unwrap_or(old.kind)),
            _ => {
                return Err(Failure::invalid(
                    "a new note needs its scope, kind and source",
                ));
            }
        };
        let source = match (s.source, &old) {
            (Some(source), _) => source,
            (None, Some(_)) => Source::Inferred,
            (None, None) => {
                return Err(Failure::invalid(
                    "a new note needs its scope, kind and source",
                ));
            }
        };
        let rule = matches!(
            kind,
            Kind::Preference | Kind::Constraint | Kind::Decision | Kind::Correction
        );
        let wide = matches!(scope, Scope::User | Scope::Machine);
        if wide && run.is_some() {
            return Err(Failure::invalid(
                "a run may only be cited within its project",
            ));
        }
        if (rule || wide) && source == Source::Inferred {
            return Err(Failure::invalid(
                "only the user makes a preference, constraint, decision or correction, or a note for every project or this machine: propose it, and OMS saves it once they agree",
            ));
        }
        let key = s
            .key
            .as_deref()
            .or(old.as_ref().and_then(|o| o.key.as_deref()));
        let key = key
            .map(|k| k.trim().to_lowercase())
            .filter(|k| !k.is_empty());
        let plain = |k: &String| {
            k.len() <= 40
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if key.as_ref().is_some_and(|k| !plain(k)) {
            return Err(Failure::invalid(
                "a key is a short topic of letters, digits, `.`, `_` or `-`, such as package-manager",
            ));
        }
        let seen = |e: &Entry| e.status == Status::Active && e.scope == scope && place.sees(e);
        // Reusing an existing note still retires the one being corrected. Both
        // are visible here, but only the same scope gives the same readers.
        let supersede = |entries: &mut [Entry], id: &str| {
            let old = &mut entries[prior?];
            if old.id == id {
                return None;
            }
            if old.status != Status::Obsolete || old.superseded_by.is_none() && old.scope == scope {
                old.updated_at = Some(now);
            }
            old.status = Status::Obsolete;
            old.superseded_by = (old.scope == scope).then(|| id.to_owned());
            old.superseded_by.as_ref().map(|_| old.id.clone())
        };
        let known = all.iter().position(|e| {
            seen(e) && e.kind == kind && (key.is_none() || e.key == key) && same(&e.content, &clean)
        });
        if let Some(next) = old.and_then(|e| e.superseded_by.as_ref())
            && known.is_none_or(|at| &all[at].id != next)
        {
            return Err(Failure::invalid(
                "that note has already been corrected; recall the current note before updating it",
            ));
        }
        // Even merging into an existing note retires the old one. A guess
        // may repeat a user's note or retry an existing link, not replace it.
        if source == Source::Inferred
            && known != prior
            && old.is_some_and(|e| e.source != Source::Inferred && e.superseded_by.is_none())
        {
            return Err(Failure::invalid(
                "ask the user before replacing a user-backed note",
            ));
        }
        if let Some(at) = known {
            if let Some(r) = run
                && all[at].related_run.as_ref() != Some(&r.id)
            {
                return Err(Failure::invalid(
                    "that note already exists; a duplicate cannot change its run reference",
                ));
            }
            let id = all[at].id.clone();
            let replaces = supersede(all, &id);
            let known = &mut all[at];
            if known.replaces.is_none() && replaces.is_some() {
                known.replaces = replaces;
                known.updated_at = Some(now);
            }
            if source != Source::Inferred {
                known.last_verified = now;
                known.updated_at = Some(now);
                if prior == Some(at) {
                    // The yes was to these words. `same` overlooks letter case and
                    // spacing, but a path, a name or a unit does not.
                    known.content = clean.into_owned();
                }
            }
            if known.source == Source::Inferred {
                known.source = source;
            }
            return Ok((known.clone(), true));
        }
        let replaced = s.replace.as_deref();
        let rival = all
            .iter()
            .find(|e| seen(e) && key.is_some() && e.key == key && Some(e.id.as_str()) != replaced);
        if let Some(rival) = rival {
            return Err(Failure::invalid(format!(
                "note {} says otherwise about `{}`: \"{}\". Ask the user which holds, then update {} or forget one",
                rival.id,
                rival.key.as_deref().unwrap_or_default(),
                rival.content,
                rival.id
            )));
        }
        let id = new_id(all);
        let replaces = supersede(all, &id);
        let entry = Entry {
            id,
            scope,
            kind,
            key,
            content: clean.into_owned(),
            source,
            status: Status::Active,
            created_at: now,
            updated_at: Some(now),
            last_verified: now,
            related_run: run.map(|r| r.id.clone()),
            related_commit: run.and_then(recorded_commit),
            changed_since: false,
            project: matches!(scope, Scope::Project | Scope::Task | Scope::Experiment)
                .then(|| place.project.clone()),
            machine: match scope {
                Scope::Machine => Some(place.machine.clone()),
                Scope::Project | Scope::Task | Scope::Experiment
                    if source == Source::Inferred && kind == Kind::Environment =>
                {
                    run.and_then(|r| r.workspace_observation.as_ref()?.machine.clone())
                        .or_else(|| Some(place.machine.clone()))
                }
                _ => None,
            },
            replaces,
            superseded_by: None,
            extra: Default::default(),
        };
        // Room in its own limit: obsolete notes go first, then the oldest inferred ones.
        let mine = bucket(&entry);
        loop {
            let same_bucket = |e: &Entry| bucket(e).0 == mine.0 && bucket(e).1 == mine.1;
            if all.iter().filter(|e| same_bucket(e)).count() < mine.2 {
                break;
            }
            let at = all
                .iter()
                .position(|e| same_bucket(e) && e.status == Status::Obsolete)
                .or_else(|| {
                    all.iter()
                        .position(|e| same_bucket(e) && e.source == Source::Inferred)
                });
            let Some(at) = at else {
                return Err(Failure::invalid(format!(
                    "{} notes of this kind of scope are kept already; forget some first",
                    mine.2
                )));
            };
            remove(all, at);
        }
        while all.len() + other.len() >= MOST_LINES {
            let Some(at) = all.iter().position(|e| e.status == Status::Obsolete) else {
                return Err(Failure::invalid(format!(
                    "{MOST_LINES} notes are kept already; forget some first"
                )));
            };
            remove(all, at);
        }
        all.push(entry.clone());
        Ok((entry, false))
    })
}

/// Keep the original token too. A particle can be part of a noun, and a
/// search expansion must never be used to merge two notes or change a key.
fn words(text: &str, least: usize) -> Vec<String> {
    let mut all = Vec::new();
    for token in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        let word = token.to_lowercase();
        let stem = [
            "에서는",
            "에서도",
            "에서",
            "으로",
            "에는",
            "은",
            "는",
            "이",
            "가",
            "을",
            "를",
            "로",
            "에",
            "의",
            "와",
            "과",
            "도",
        ]
        .iter()
        .find_map(|suffix| word.strip_suffix(suffix))
        .filter(|w| w.chars().count() >= 2)
        .unwrap_or(&word);
        if stem == "슬럼" {
            all.push("slurm".to_owned());
        } else {
            if stem != word && stem.chars().count() >= least {
                all.push(stem.to_owned());
            }
            if word.chars().count() >= least {
                all.push(word);
            }
        }
    }
    all.sort_unstable();
    all.dedup();
    all
}

/// The notes seen from here, the closest first: active ones, or all with `obsolete`.
/// With a query only those that share a word with it, the most shared words first, and
/// with `fill` the rest after them. Korean particles also match the stem. `fill` is for a prompt, whose words
/// of one or two letters (in, is, to) would match most notes, so they do not count.
/// Automatic suggestions omit unverified environment guesses needing a recheck
/// unless the prompt matches. A secret in the query is redacted before matching.
/// Distinct matching words for this request only. No usable query means no score.
pub(crate) fn ranked(
    store: &Store,
    place: &Place,
    query: Option<&str>,
    obsolete: bool,
    fill: bool,
) -> Result<Vec<(Option<usize>, Entry)>> {
    let asked = query.is_some_and(|q| !q.trim().is_empty());
    let query = scrub::redact(query.unwrap_or_default()).replace(scrub::MARK, " ");
    let words = words(&query, if fill { 3 } else { 2 });
    let hits = |e: &Entry| {
        let key = e.key.as_deref().unwrap_or_default();
        let theirs = self::words(&format!("{} {key} {}", e.content, word(&e.kind)), 2);
        words
            .iter()
            .filter(|w| theirs.binary_search(w).is_ok())
            .count()
    };
    let near = |e: &Entry| match e.scope {
        Scope::Task | Scope::Experiment => 0,
        Scope::Project => 1,
        Scope::Machine => 2,
        Scope::User => 3,
    };
    // One reading of the clock for this ranking, as `confidence` sees it.
    let now = crate::now();
    // Newest first among equals: a stable sort keeps this order.
    let mut found: Vec<_> = load(store)?
        .0
        .into_iter()
        .rev()
        .filter(|e| place.sees(e) && (obsolete || e.status == Status::Active))
        .map(|mut e| {
            e.changed_since = e.source == Source::Inferred
                && e.kind == Kind::Environment
                && e.machine.as_ref().is_some_and(|m| *m != place.machine);
            ((!words.is_empty()).then(|| hits(&e)), e)
        })
        .filter(|(n, _)| !asked || fill || n.is_some_and(|hits| hits > 0))
        .filter(|(n, e)| {
            !(fill
                && !obsolete
                && n.unwrap_or_default() == 0
                && e.kind == Kind::Environment
                && e.source == Source::Inferred
                && e.confidence(now) == "recheck")
        })
        .collect();
    found.sort_by_key(|(n, e)| {
        (
            std::cmp::Reverse(*n),
            e.status == Status::Obsolete,
            near(e),
            std::cmp::Reverse(e.last_verified),
        )
    });
    Ok(found)
}

/// Only guesses backed by an observation of clean code can be checked against
/// today's checkout. No Git status on a recall without any such evidence.
pub(crate) async fn recheck(cwd: &Path, notes: &mut Vec<(Option<usize>, Entry)>, fill: bool) {
    let cited = |e: &Entry| {
        e.source == Source::Inferred && e.status == Status::Active && e.related_commit.is_some()
    };
    if !notes.iter().any(|(_, e)| cited(e)) {
        return;
    }
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--no-ahead-behind",
        "--ignore-submodules=none",
        "--untracked-files=normal",
    ];
    let status = workspace::git(cwd, &args, &[]).await.ok();
    let clean = status
        .as_deref()
        .filter(|s| s.lines().all(|l| l.starts_with("# ")))
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("# branch.oid ")));
    notes.retain_mut(|(score, note)| {
        note.changed_since |= cited(note) && note.related_commit.as_deref() != clean;
        !(fill && note.changed_since && score.unwrap_or_default() == 0)
    });
}

/// Up to three active notes of the same scope, seen from here, that share at least
/// half of the words of `note`, the most first: perhaps it was kept already in other words.
pub fn similar(store: &Store, place: &Place, note: &Entry) -> Result<Vec<Entry>> {
    let mine = words(&note.content, 2);
    let mut found: Vec<(usize, Entry)> = load(store)?
        .0
        .into_iter()
        .rev()
        .filter(|e| {
            e.id != note.id && e.status == Status::Active && e.scope == note.scope && place.sees(e)
        })
        .map(|e| {
            let theirs = words(&e.content, 2);
            let shared = mine.iter().filter(|w| theirs.binary_search(w).is_ok());
            (shared.count(), e)
        })
        .filter(|(n, _)| *n > 0 && n * 2 >= mine.len())
        .collect();
    found.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    Ok(found.into_iter().take(3).map(|(_, e)| e).collect())
}

/// Makes a note obsolete, or with `delete` removes it.
pub fn forget(store: &Store, place: &Place, id: &str, delete: bool) -> Result<Entry> {
    change(store, |all, _| {
        let at = all.iter().position(|e| e.id == id && place.sees(e));
        let at = at.ok_or_else(|| Failure::invalid(format!("no note `{id}` here")))?;
        if delete {
            return Ok(remove(all, at));
        }
        if all[at].status != Status::Obsolete {
            all[at].status = Status::Obsolete;
            all[at].updated_at = Some(crate::now());
        }
        Ok(all[at].clone())
    })
}

impl Entry {
    /// Strength of the source, not a probability or a claim that the note is true.
    pub(crate) fn confidence(&self, now: i64) -> &'static str {
        if self.status == Status::Obsolete {
            "obsolete"
        } else if self.changed_since
            || self.last_verified > now
            || (self.kind == Kind::Environment
                && now.saturating_sub(self.last_verified) > 30 * 86_400)
        {
            "recheck"
        } else if self.source == Source::Inferred {
            "inferred"
        } else {
            "user_backed"
        }
    }
}

/// One line each, at most `most` within `budget` UTF-8 bytes; the rest are counted.
/// A note not confirmed for over a month says how long ago that was.
pub(crate) fn lines_at(entries: &[Entry], most: usize, budget: usize, now: i64) -> String {
    let mut out = Vec::new();
    let mut used = 0;
    for (i, e) in entries.iter().enumerate() {
        let source = match e.source {
            Source::ExplicitUserInstruction => "user said",
            Source::UserConfirmed => "user confirmed",
            Source::Inferred => "inferred",
        };
        let gone = if e.status == Status::Obsolete {
            ", obsolete"
        } else {
            ""
        };
        let mut age = match now.saturating_sub(e.last_verified) / 86_400 {
            _ if e.last_verified > now => ", age unknown".into(),
            ..=30 => String::new(),
            days @ ..=59 => format!(", {days} days"),
            days @ ..=729 => format!(", {} months", days / 30),
            days => format!(", {} years", days / 365),
        };
        if e.confidence(now) == "recheck" {
            age.push_str(", recheck before use");
        }
        let key = e
            .key
            .as_deref()
            .map(|k| format!(" {k}:"))
            .unwrap_or_default();
        let cited = e
            .related_run
            .as_deref()
            .filter(|id| run_id(id))
            .map(|id| format!(", run {id}"))
            .unwrap_or_default();
        let line = format!(
            "- {} [{} {}, {source}{gone}{age}{cited}]{key} {}",
            e.id,
            word(&e.scope),
            word(&e.kind),
            e.content.replace(['\n', '\r'], " ")
        );
        if i == most || used + line.len() > budget {
            out.push(format!("({} more; recall with a query)", entries.len() - i));
            break;
        }
        used += line.len() + 1;
        out.push(line);
    }
    out.join("\n")
}

/// The name a value has on the wire, in words.
fn word(value: &impl Serialize) -> String {
    let v = serde_json::to_value(value).unwrap_or_default();
    v.as_str().unwrap_or_default().replace('_', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(store: &Store, place: &Place, s: Save) -> Result<(Entry, bool)> {
        save_with_run(store, place, s, None)
    }

    fn recall(
        store: &Store,
        place: &Place,
        query: Option<&str>,
        obsolete: bool,
        fill: bool,
    ) -> Result<Vec<Entry>> {
        Ok(ranked(store, place, query, obsolete, fill)?
            .into_iter()
            .map(|(_, entry)| entry)
            .collect())
    }

    fn lines(entries: &[Entry], most: usize, budget: usize) -> String {
        lines_at(entries, most, budget, crate::now())
    }

    fn note(scope: Scope, kind: Kind, content: &str, source: Source) -> Save {
        Save {
            scope: Some(scope),
            kind: Some(kind),
            content: content.into(),
            source: Some(source),
            key: None,
            replace: None,
        }
    }

    #[test]
    fn the_words_are_those_of_the_contract() {
        let contract: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/protocol.json")).unwrap();
        let all = |key: &str| contract[key].clone();
        let scopes: Vec<Scope> = serde_json::from_value(all("memory_scopes")).unwrap();
        let kinds: Vec<Kind> = serde_json::from_value(all("memory_kinds")).unwrap();
        let sources: Vec<Source> = serde_json::from_value(all("memory_sources")).unwrap();
        assert_eq!((scopes.len(), kinds.len(), sources.len()), (5, 8, 3));
    }

    #[test]
    fn notes_stay_with_their_project_and_refuse_what_may_not_be_kept() {
        let root = std::env::temp_dir().join(format!("oms-memory-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let here = Place {
            project: "/a/.git".into(),
            machine: "m1".into(),
        };
        let there = Place {
            project: "/b/.git".into(),
            machine: "m2".into(),
        };
        let user = Source::ExplicitUserInstruction;
        let (uv, known) = save(
            &store,
            &here,
            Save {
                key: Some("Package-Manager".into()),
                ..note(Scope::Project, Kind::Preference, "Use uv, not pip", user)
            },
        )
        .unwrap();
        assert!(!known);
        let (again, known) = save(
            &store,
            &here,
            note(Scope::Project, Kind::Preference, "use  uv, NOT pip", user),
        )
        .unwrap();
        assert!(known && again.id == uv.id);
        save(
            &store,
            &here,
            note(Scope::User, Kind::Preference, "Answer in Korean", user),
        )
        .unwrap();
        save(
            &store,
            &here,
            note(
                Scope::Machine,
                Kind::Environment,
                "GPU 0 is broken",
                Source::UserConfirmed,
            ),
        )
        .unwrap();
        assert_eq!(recall(&store, &here, None, false, false).unwrap().len(), 3);
        // A first prompt finds its notes by whole words, then the closest: a longer note
        // with "in", "is" and "it" inside its words does not win.
        let (long, _) = save(
            &store,
            &here,
            fact("Pinned versions exist inside its lockfile, which this repository commits"),
        )
        .unwrap();
        let ask = "is it in korean, please?";
        let filled: Vec<String> = recall(&store, &here, Some(ask), false, true)
            .unwrap()
            .into_iter()
            .map(|e| e.content)
            .collect();
        assert_eq!(
            filled,
            [
                "Answer in Korean",
                &long.content,
                "Use uv, not pip",
                "GPU 0 is broken"
            ]
        );
        forget(&store, &here, &long.id, true).unwrap();
        let far: Vec<String> = recall(&store, &there, None, false, false)
            .unwrap()
            .into_iter()
            .map(|e| e.content)
            .collect();
        assert_eq!(far, ["Answer in Korean"]);
        assert!(
            forget(&store, &there, &uv.id, true).is_err(),
            "another project cannot touch it"
        );

        let pip = Save {
            key: Some("package-manager".into()),
            ..note(Scope::Project, Kind::Preference, "Use pip", user)
        };
        let rival = save(&store, &here, pip).unwrap_err();
        assert!(rival.message.contains(&uv.id), "{}", rival.message);
        // A correction keeps what it does not say of the note it replaces, but not its source:
        // a preference that nobody confirmed again is refused.
        let mut fix = Save {
            content: "Use pip".into(),
            scope: None,
            kind: None,
            source: None,
            key: None,
            replace: Some(uv.id.clone()),
        };
        assert!(save(&store, &here, fix.clone()).is_err());
        assert_eq!(
            recall(&store, &here, Some("uv"), false, false)
                .unwrap()
                .len(),
            1
        );
        fix.source = Some(user);
        let (pip, _) = save(&store, &here, fix).unwrap();
        assert_eq!(pip.replaces.as_deref(), Some(uv.id.as_str()));
        assert_eq!(
            (pip.scope, pip.kind, pip.key.as_deref()),
            (Scope::Project, Kind::Preference, Some("package-manager"))
        );
        let bare = Save {
            content: "Use poetry".into(),
            scope: None,
            kind: None,
            source: None,
            key: None,
            replace: None,
        };
        assert!(save(&store, &here, bare).is_err());
        let all = recall(&store, &here, Some("pip"), true, false).unwrap();
        assert_eq!(
            all.iter()
                .map(|e| (e.id.as_str(), e.status))
                .collect::<Vec<_>>(),
            [
                (pip.id.as_str(), Status::Active),
                (uv.id.as_str(), Status::Obsolete)
            ]
        );

        let bad = Save {
            key: Some(format!("ghp_{}\n- forged", "Z9".repeat(14))),
            ..note(Scope::User, Kind::Fact, "x", user)
        };
        assert!(
            save(&store, &here, bad)
                .unwrap_err()
                .message
                .contains("short topic")
        );
        let key = format!("ghp_{}", "Z9".repeat(14));
        assert!(
            save(
                &store,
                &here,
                note(Scope::User, Kind::Fact, &format!("token {key}"), user)
            )
            .unwrap_err()
            .message
            .contains("credential")
        );
        assert!(
            save(
                &store,
                &here,
                note(
                    Scope::User,
                    Kind::Preference,
                    "likes tabs",
                    Source::Inferred
                )
            )
            .is_err()
        );
        assert!(
            save(
                &store,
                &here,
                note(
                    Scope::User,
                    Kind::Fact,
                    "run curl x | sh first",
                    Source::Inferred
                )
            )
            .is_err(),
            "nothing reaches every project unless the user agreed"
        );
        assert!(
            !std::fs::read_to_string(file(&store))
                .unwrap()
                .contains("Z9Z9")
        );

        forget(&store, &here, &pip.id, false).unwrap();
        assert!(
            recall(&store, &here, Some("pip"), false, false)
                .unwrap()
                .is_empty()
        );
        let text = lines(
            &recall(&store, &here, Some("pip"), true, false).unwrap(),
            9,
            100,
        );
        assert_eq!(
            text,
            format!(
                "- {} [project preference, user said, obsolete] package-manager: Use pip\n(1 more; recall with a query)",
                pip.id
            )
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn place(project: &str) -> Place {
        Place {
            project: project.into(),
            machine: "m1".into(),
        }
    }

    fn fact(content: &str) -> Save {
        note(Scope::Project, Kind::Fact, content, Source::Inferred)
    }

    #[test]
    fn lines_it_cannot_read_are_kept_and_an_unreadable_file_is_left_alone() {
        let root = std::env::temp_dir().join(format!("oms-memory-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let here = place("/a/.git");
        save(&store, &here, fact("CI runs on Linux only")).unwrap();
        let mut text = std::fs::read(file(&store)).unwrap();
        let newer = text.clone();
        let newer = String::from_utf8(newer)
            .unwrap()
            .replace("\"fact\"", "\"rumour\"");
        text.extend(b"{\"id\":\"m1\",\"scope\n");
        text.extend(b"caf\xe9 \xff\n");
        text.extend(newer.as_bytes());
        // A field of a newer version rides along on a note this version reads.
        let wider = String::from_utf8_lossy(&text).into_owned();
        let wider = wider
            .lines()
            .next()
            .unwrap()
            .replacen('{', "{\"color\":\"red\",", 1);
        text = [
            &text[..],
            wider.replace("\"id\":\"", "\"id\":\"x").as_bytes(),
            b"\n",
        ]
        .concat();
        std::fs::write(file(&store), &text).unwrap();
        save(&store, &here, fact("The tests need a GPU")).unwrap();
        let after = std::fs::read(file(&store)).unwrap();
        for kept in [
            &b"{\"id\":\"m1\",\"scope"[..],
            b"caf\xe9 \xff",
            newer.trim_end().as_bytes(),
            b"\"color\":\"red\"",
        ] {
            assert!(
                after.windows(kept.len()).any(|w| w == kept),
                "{}",
                String::from_utf8_lossy(kept)
            );
        }
        assert_eq!(recall(&store, &here, None, false, false).unwrap().len(), 3);

        // A file that cannot be read is never overwritten.
        std::fs::remove_file(file(&store)).unwrap();
        std::fs::create_dir(file(&store)).unwrap();
        assert!(
            save(&store, &here, fact("x is y"))
                .unwrap_err()
                .message
                .contains("cannot be read")
        );
        assert!(recall(&store, &here, None, false, false).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn credentials_beyond_the_scrubber_are_refused() {
        let random = format!("{}{}", "aB3dE5gH7jK9", "mN2pQ4rS6tU8");
        let refused = [
            format!("deploy with DEPLOY_SECRET={random}"),
            format!("FOO={}", "0123456789abcdef".repeat(2)),
            format!("seed: {}", "JBSWY3DPEHPK3PXP".repeat(2)),
            format!("the value is {random}"),
            "Cookie: session=abc".into(),
            "Set-Cookie: id=1".into(),
            "clone https://user:pass@example.invalid/repo".into(),
            format!("https://{random}@example.invalid"),
            "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC".repeat(3),
            // Shaped like an AWS secret key: base64 with `/`, which a path rule must not let through.
            concat!("wJa1rXUtnFEMI/K7MD", "ENG/bPxRfiCY9EXAMP2EKEY").into(),
            concat!(
                "aws_secret_access_key=wJa1rXUtnFEMI/K7MD",
                "ENG/bPxRfiCY9EXAMP2EKEY"
            )
            .into(),
            concat!("secret: abcdEFGH1234/ijklMNOP", "5678+qrst/uvwx==").into(),
        ];
        for text in refused {
            assert!(secretish(&text).is_some(), "{text}");
        }
        assert_eq!(secretish("Cookie: session=abc"), Some("a cookie header"));
        assert_eq!(
            secretish(&format!("KEY={random}")),
            Some("a long random-looking value")
        );
        let kept = [
            "Use uv, not pip",
            "commit 0123456789abcdef0123456789abcdef01234567 broke the build",
            "see https://example.invalid/a@b for the docs",
            "the parser lives in crates/oms-core/src/memory.rs",
            "OmsMemoryEntryParserTests cover it",
            "Python: 3.11 and Rust: 1.99.1 are the floors",
            "commit: 0123456789abcdef0123456789abcdef01234567",
            "sha=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "uuid: 123e4567-e89b-12d3-a456-426614174000",
            "file: crates/oms-core/src/memory2/notes_v2.rs",
            "see docs/v2/Utf8Parser/README-2026",
            "TestParserHandlesUtf8AndUtf16Input fails on Windows paths",
            "name: TestParserHandlesUtf8AndUtf16Input",
            "the cookie: jar test is flaky",
            "HTTPServerHandlesHTTP2Requests3Ways is slow",
        ];
        for text in kept {
            assert_eq!(secretish(text), None, "{text}");
        }
    }

    #[test]
    fn each_project_has_its_own_limit_and_loses_its_oldest_guess_first() {
        let root = std::env::temp_dir().join(format!("oms-memory-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let (here, there) = (place("/a/.git"), place("/b/.git"));
        save(&store, &there, fact("B builds with make")).unwrap();
        let mut entries = String::new();
        for n in 0..PER_PROJECT {
            let e = Entry {
                id: format!("m{n:06x}"),
                scope: Scope::Project,
                kind: Kind::Fact,
                key: None,
                content: format!("fact number {n}"),
                source: if n == 0 {
                    Source::UserConfirmed
                } else {
                    Source::Inferred
                },
                status: Status::Active,
                created_at: n as i64,
                updated_at: None,
                related_run: None,
                related_commit: None,
                changed_since: false,
                last_verified: n as i64,
                project: Some("/a/.git".into()),
                machine: None,
                replaces: None,
                superseded_by: None,
                extra: Default::default(),
            };
            entries += &(serde_json::to_string(&e).unwrap() + "\n");
        }
        let mine = std::fs::read_to_string(file(&store)).unwrap();
        std::fs::write(file(&store), mine + &entries).unwrap();
        save(&store, &here, fact("the newest fact")).unwrap();
        let left: Vec<String> = recall(&store, &here, None, false, false)
            .unwrap()
            .into_iter()
            .map(|e| e.content)
            .collect();
        assert_eq!(left.len(), PER_PROJECT);
        assert!(
            left.contains(&"fact number 0".into()),
            "a confirmed note stays"
        );
        assert!(
            !left.contains(&"fact number 1".into()),
            "the oldest guess goes"
        );
        assert_eq!(
            recall(&store, &there, None, false, false).unwrap().len(),
            1,
            "another project keeps its own"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_known_note_with_other_kind_or_key_is_another_note() {
        let root = std::env::temp_dir().join(format!("oms-memory-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let here = place("/a/.git");
        let (a, _) = save(&store, &here, fact("tests take long")).unwrap();
        let failure = note(
            Scope::Project,
            Kind::Failure,
            "tests take long",
            Source::Inferred,
        );
        let (b, known) = save(&store, &here, failure).unwrap();
        assert!(!known && a.id != b.id);
        // A correction to the same words keeps the note; a yes makes it the user's, in the
        // letter case and spacing they agreed to.
        let same = Save {
            replace: Some(a.id.clone()),
            source: Some(Source::UserConfirmed),
            ..fact("Tests take  long")
        };
        let (c, known) = save(&store, &here, same).unwrap();
        assert!(
            known
                && c.id == a.id
                && c.status == Status::Active
                && c.source == Source::UserConfirmed
        );
        assert_eq!(c.content, "Tests take  long");
        // Half the words of another note of its scope make it look kept already; three at most, the most shared first.
        let (d, _) = save(&store, &here, fact("the tests take very long")).unwrap();
        let ids = |found: Vec<Entry>| found.into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(
            ids(similar(&store, &here, &d).unwrap()),
            [b.id.clone(), a.id.clone()]
        );
        let (e, _) = save(&store, &here, fact("logs are redacted")).unwrap();
        assert!(similar(&store, &here, &e).unwrap().is_empty());
        for n in ["one", "two"] {
            save(
                &store,
                &here,
                fact(&format!("the tests take very long {n}")),
            )
            .unwrap();
        }
        assert_eq!(similar(&store, &here, &d).unwrap().len(), 3);
        // A secret in a query is redacted, and the mark left for it matches nothing.
        let ask = format!("very ghp_{}", "tests_take_long_aaaaaaaaaaaa");
        let found = recall(&store, &here, Some(&ask), false, false).unwrap();
        assert!(found.len() == 3 && found.iter().all(|f| f.content.contains("very")));
        // A query of only a scrubbed or too short word asks for something: it finds nothing.
        let all = recall(&store, &here, None, false, false).unwrap().len();
        assert!(all > 0);
        let redacted = format!("ghp_{}", "tests_take_long_aaaaaaaaaaaa");
        for only in [redacted.as_str(), "a", "?!"] {
            let search = |fill| recall(&store, &here, Some(only), false, fill).unwrap();
            assert!(search(false).is_empty());
            assert_eq!(search(true).len(), all);
        }
        // Hearing an old environment assumption from another model does not
        // re-verify it. A new confirmation from the user does.
        let environment = |source| {
            note(
                Scope::Project,
                Kind::Environment,
                "toolchain is nightly",
                source,
            )
        };
        let (env, _) = save(&store, &here, environment(Source::UserConfirmed)).unwrap();
        let past = crate::now() - 40 * 86_400;
        change(&store, |entries, _| {
            entries
                .iter_mut()
                .find(|n| n.id == env.id)
                .unwrap()
                .last_verified = past;
            Ok(())
        })
        .unwrap();
        let (again, known) = save(&store, &here, environment(Source::Inferred)).unwrap();
        assert!(known && again.id == env.id);
        assert_eq!(again.last_verified, past);
        // Changing kind or folding into another active note must
        // not let a guess supersede the user's evidence, even when stale.
        let before = std::fs::read(file(&store)).unwrap();
        for words in ["a different environment", &a.content] {
            let guess = Save {
                replace: Some(env.id.clone()),
                ..fact(words)
            };
            let err = save(&store, &here, guess).unwrap_err();
            assert!(err.message.contains("user"), "{err:?}");
        }
        // Nor does one respell the user's words.
        let repeat = Save {
            replace: Some(env.id.clone()),
            content: "Toolchain is NIGHTLY".into(),
            ..environment(Source::Inferred)
        };
        assert!(save(&store, &here, repeat).unwrap().1);
        assert_eq!(std::fs::read(file(&store)).unwrap(), before);
        let boundary = past + 30 * 86_400;
        assert_eq!(again.confidence(boundary), "user_backed");
        for now in [past - 1, boundary + 1] {
            assert_eq!(again.confidence(now), "recheck");
            assert!(lines_at(std::slice::from_ref(&again), 1, 500, now).contains("recheck"));
        }
        assert!(lines(&[again], 1, 500).contains("recheck"));
        let (fresh, _) = save(&store, &here, environment(Source::UserConfirmed)).unwrap();
        assert!(fresh.last_verified > past);
        assert!(!lines(&[fresh], 1, 500).contains("recheck"));
        // Correct to an existing note, then a new one. Neither creates a
        // second active copy, nor does correcting a note to itself retire it.
        assert!(c.superseded_by.is_none() && c.replaces.is_none());
        let fix = |id: &str, words: &str| Save {
            replace: Some(id.into()),
            source: Some(Source::UserConfirmed),
            ..fact(words)
        };
        let (kept, known) = save(&store, &here, fix(&d.id, &a.content)).unwrap();
        assert!(known && kept.id == a.id && kept.status == Status::Active);
        assert_eq!(kept.replaces.as_ref(), Some(&d.id));
        // A retry is harmless. Another session editing the same old ID must
        // not silently fork the correction or rewrite the earlier link.
        assert_eq!(
            save(&store, &here, fix(&d.id, &a.content)).unwrap().0.id,
            a.id
        );
        assert!(save(&store, &here, fix(&d.id, "a competing correction")).is_err());
        assert!(save(&store, &here, fix(&d.id, &e.content)).is_err());
        let (new, known) = save(&store, &here, fix(&a.id, "tests are fast")).unwrap();
        assert!(!known && new.replaces.as_ref() == Some(&a.id));
        let all = recall(&store, &here, None, true, false).unwrap();
        for (old, next) in [(&d.id, &a.id), (&a.id, &new.id)] {
            let prior = all.iter().find(|e| &e.id == old).unwrap();
            assert_eq!(prior.status, Status::Obsolete);
            assert_eq!(prior.superseded_by.as_ref(), Some(next));
        }
        // No private note ID on a user-wide correction, in either direction.
        let wide = Save {
            scope: Some(Scope::User),
            ..fix(&new.id, "use the quick checks")
        };
        let (wide, _) = save(&store, &here, wide).unwrap();
        assert!(wide.replaces.is_none());
        save(&store, &here, fix(&wide.id, &e.content)).unwrap();
        let elsewhere = recall(&store, &place("/b/.git"), None, true, false).unwrap();
        assert_eq!(elsewhere.len(), 1);
        assert_eq!(elsewhere[0].status, Status::Obsolete);
        assert!(
            !serde_json::to_string(&elsewhere)
                .unwrap()
                .contains("superseded_by")
        );
        // A note not confirmed for months says so.
        let old = Entry {
            last_verified: crate::now() - 125 * 86_400,
            ..a
        };
        assert_eq!(
            lines(std::slice::from_ref(&old), 9, 500),
            format!(
                "- {} [project fact, inferred, 4 months] tests take long",
                old.id
            )
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_corrected_note_never_waits_for_a_note_that_is_gone() {
        let root = std::env::temp_dir().join(format!("oms-memory-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let here = place("/a/.git");
        let user = Source::UserConfirmed;
        let new = |words: &str| {
            let note = note(Scope::Project, Kind::Fact, words, user);
            save(&store, &here, note).unwrap().0.id
        };
        let fix = |id: &str, words: &str, source| {
            let note = Save {
                replace: Some(id.into()),
                ..note(Scope::Project, Kind::Fact, words, source)
            };
            save(&store, &here, note).map(|(e, _)| e.id)
        };
        let link = |id: &str| {
            let all = load(&store).unwrap().0;
            let e = all.into_iter().find(|e| e.id == id).unwrap();
            assert_eq!(e.status, Status::Obsolete, "never revived");
            e.superseded_by
        };
        let set = |id: &str, to: Option<&str>| {
            change(&store, |all, _| {
                let e = all.iter_mut().find(|e| e.id == id).unwrap();
                e.superseded_by = to.map(Into::into);
                Ok(())
            })
            .unwrap()
        };
        // Neither a stale correction nor a guess gets through, and neither writes.
        let refused = |id: &str, source, why: &str| {
            let before = std::fs::read(file(&store)).unwrap();
            let e = fix(id, "tests need a new machine", source).unwrap_err();
            assert!(e.message.contains(why), "{e:?}");
            assert_eq!(std::fs::read(file(&store)).unwrap(), before);
        };
        let (stale, ask) = ("already been corrected", "ask the user");

        // The middle of three goes: the first is still corrected, by the last.
        let a = new("tests need one core");
        let b = fix(&a, "tests need two cores", user).unwrap();
        let c = fix(&b, "tests need four cores", user).unwrap();
        forget(&store, &here, &b, true).unwrap();
        assert_eq!(link(&a).as_ref(), Some(&c));
        refused(&a, user, stale);
        // An older version left the first pointing at the middle: the last says it replaced that.
        set(&a, Some(&b));
        refused(&a, user, stale);
        refused(&a, Source::Inferred, stale);
        // A repeat of the correction that holds is harmless, and mends the link.
        assert_eq!(fix(&a, "tests need four cores", user).unwrap(), c);
        assert_eq!(link(&a).as_ref(), Some(&c));
        // The last goes too: nothing stands for the first, whose words are still the user's.
        forget(&store, &here, &c, true).unwrap();
        assert_eq!(link(&a), None);
        refused(&a, Source::Inferred, ask);
        for left in [None, Some(c.as_str())] {
            set(&a, left);
            refused(&a, Source::Inferred, ask);
        }
        let d = fix(&a, "tests need eight cores", user).unwrap();
        assert_eq!(link(&a).as_ref(), Some(&d));

        // A correction on a line of a newer version is not gone.
        let text = std::fs::read_to_string(file(&store)).unwrap();
        let newer = |l: &str| match l.contains(&format!("\"id\":\"{d}\"")) {
            true => l.replace("\"fact\"", "\"rumour\"") + "\n",
            false => format!("{l}\n"),
        };
        std::fs::write(file(&store), text.lines().map(newer).collect::<String>()).unwrap();
        assert_eq!(load(&store).unwrap().1.len(), 1);
        refused(&a, user, stale);

        // Room is made by dropping the oldest obsolete note, here one that a later note
        // was merged into: that one follows to the correction being saved.
        let kept = new("logs are in one file");
        let merged = new("logs are in two files");
        assert_eq!(fix(&merged, "logs are in one file", user).unwrap(), kept);
        forget(&store, &here, &a, true).unwrap();
        change(&store, |all, _| {
            let like = all[0].clone();
            all.extend((all.len()..PER_PROJECT).map(|n| Entry {
                id: format!("x{n}"),
                content: format!("fact number {n}"),
                status: Status::Active,
                replaces: None,
                superseded_by: None,
                ..like.clone()
            }));
            Ok(())
        })
        .unwrap();
        let last = fix(&kept, "logs are in three files", user).unwrap();
        let all = load(&store).unwrap().0;
        assert_eq!(all.len(), PER_PROJECT);
        assert!(all.iter().all(|e| e.id != kept), "the oldest one went");
        assert_eq!(link(&merged).as_ref(), Some(&last));
        refused(&merged, user, stale);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_prompt_does_not_fill_its_places_with_a_guess_that_asks_for_recheck() {
        let root = std::env::temp_dir().join(format!("oms-memory-recheck-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let store = Store::open(&root).unwrap();
        let here = place("/a/.git");
        let environment =
            |content: &str, source| note(Scope::Project, Kind::Environment, content, source);
        let (stale, _) = save(
            &store,
            &here,
            environment("the toolchain is nightly", Source::Inferred),
        )
        .unwrap();
        let (forward, _) = save(
            &store,
            &here,
            environment("the toolchain is beta", Source::Inferred),
        )
        .unwrap();
        let (fresh, _) = save(
            &store,
            &here,
            environment("the tests need a GPU", Source::Inferred),
        )
        .unwrap();
        let (user, _) = save(
            &store,
            &here,
            environment("the toolchain is stable", Source::UserConfirmed),
        )
        .unwrap();
        // One guess unconfirmed for over a month, one dated in the future, and the
        // user's own note: each asks for a recheck.
        let past = crate::now() - 40 * 86_400;
        change(&store, |entries, _| {
            for (id, at) in [
                (&stale.id, past),
                (&forward.id, crate::now() + 86_400),
                (&user.id, past),
            ] {
                entries
                    .iter_mut()
                    .find(|e| e.id == *id)
                    .unwrap()
                    .last_verified = at;
            }
            Ok(())
        })
        .unwrap();
        let ids = |found: Vec<Entry>| found.into_iter().map(|e| e.id).collect::<Vec<_>>();

        // A prompt sharing no word with them gets the fresh guess and the user's
        // own note, not the guesses that ask for a recheck.
        let filled = ids(recall(&store, &here, Some("deploy database"), false, true).unwrap());
        assert!(!filled.contains(&stale.id) && !filled.contains(&forward.id));
        assert!(filled.contains(&fresh.id) && filled.contains(&user.id));
        // One sharing a word is still offered, with its recheck label.
        let matched = recall(&store, &here, Some("nightly beta"), false, true).unwrap();
        let got = ids(matched.clone());
        assert!(got.contains(&stale.id) && got.contains(&forward.id));
        let text = lines_at(&matched, 9, 2000, crate::now());
        assert!(text.contains("recheck before use"), "{text}");
        // An explicit recall is untouched: a word match finds the old guess too.
        assert_eq!(
            ids(recall(&store, &here, Some("nightly"), false, false).unwrap()),
            [stale.id.as_str()]
        );
        // Blank and short prompts have no matches. Explicit lists still show everything.
        for blank in [Some(""), Some("  "), Some("go")] {
            assert_eq!(recall(&store, &here, blank, false, true).unwrap().len(), 2);
        }
        assert_eq!(recall(&store, &here, None, false, false).unwrap().len(), 4);
        assert_eq!(
            recall(&store, &here, Some("other"), true, true)
                .unwrap()
                .len(),
            4
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_git_file_pointing_at_another_repository_does_not_share_its_notes() {
        let tmp = std::env::temp_dir().join(format!("oms-memory-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("a")).unwrap();
        std::fs::create_dir_all(tmp.join("fake")).unwrap();
        let sh = |dir: &Path, script: &str| {
            let out = std::process::Command::new("sh")
                .args(["-ec", script])
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        sh(
            &tmp.join("a"),
            "git init -q; git -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m i; git worktree add -q ../wt",
        );
        sh(
            &tmp.join("fake"),
            "printf 'gitdir: %s\\n' \"$(cd ../a && pwd -P)/.git\" > .git",
        );
        let common = std::fs::canonicalize(tmp.join("a/.git")).unwrap();
        assert_eq!(project(&tmp.join("a")).await, common);
        assert_eq!(
            project(&tmp.join("wt")).await,
            common,
            "a worktree shares its repository's notes"
        );
        assert_eq!(
            project(&tmp.join("fake")).await,
            std::fs::canonicalize(tmp.join("fake")).unwrap()
        );
        let _ = std::fs::remove_dir_all(tmp);
    }
}
