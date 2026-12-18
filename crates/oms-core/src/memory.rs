//! Short notes the user asked to keep across sessions: one file of entries,
//! rewritten under a lock. The model decides what to keep; this module refuses
//! what may not be kept and keeps each note to its project or machine.
use crate::{
    scrub,
    store::{Store, write_atomic},
    types::{Failure, Result},
    workspace,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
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
    pub last_verified: i64,
    /// The Git common directory, so that every worktree shares the notes, or the
    /// directory itself outside Git. Set for project, task and experiment notes.
    pub project: Option<String>,
    /// The host name, for machine notes: a home directory may be shared.
    pub machine: Option<String>,
    /// The note this one took the place of.
    pub replaces: Option<String>,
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
        let machine = rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .into_owned();
        Self {
            project: project(cwd).await.display().to_string(),
            machine,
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
    let ask = |what: &'static str| async move {
        let args = ["rev-parse", "--path-format=absolute", what];
        let out = workspace::git(cwd, &args, &[]).await.ok()?;
        real(Path::new(out.trim_end()))
    };
    let top = ask("--show-toplevel").await;
    let fallback = || {
        top.clone()
            .or_else(|| real(cwd))
            .unwrap_or_else(|| cwd.into())
    };
    let (Some(common), Some(dir), Some(top)) = (
        workspace::project(cwd).await.and_then(|(_, c)| real(&c)),
        ask("--git-dir").await,
        top.clone(),
    ) else {
        return fallback();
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
    if vouched { common } else { fallback() }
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
fn change<T>(store: &Store, work: impl FnOnce(&mut Vec<Entry>, usize) -> Result<T>) -> Result<T> {
    let mut turn = None;
    for _ in 0..100 {
        turn = store.lock("memory/lock")?;
        if turn.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _turn = turn.ok_or_else(|| Failure::invalid("another process is writing the notes"))?;
    let (mut all, other) = load(store)?;
    let done = work(&mut all, other.len())?;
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
pub fn save(store: &Store, place: &Place, s: Save) -> Result<(Entry, bool)> {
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
        let old = match &s.replace {
            Some(id) => {
                let found = all.iter().find(|e| &e.id == id && place.sees(e));
                Some(
                    found
                        .ok_or_else(|| Failure::invalid(format!("no note `{id}` here")))?
                        .clone(),
                )
            }
            None => None,
        };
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
        // A note that is known already changes nothing else; a yes makes it the user's.
        let known = all.iter_mut().find(|e| {
            seen(e) && e.kind == kind && (key.is_none() || e.key == key) && same(&e.content, &clean)
        });
        if let Some(known) = known {
            known.last_verified = now;
            if known.source == Source::Inferred {
                known.source = source;
            }
            return Ok((known.clone(), true));
        }
        let replaced = old.as_ref().map(|o| o.id.as_str());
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
        if let Some(old) = all.iter_mut().find(|e| Some(e.id.as_str()) == replaced) {
            old.status = Status::Obsolete;
        }
        let entry = Entry {
            id: new_id(all),
            scope,
            kind,
            key,
            content: clean.into_owned(),
            source,
            status: Status::Active,
            created_at: now,
            last_verified: now,
            project: matches!(scope, Scope::Project | Scope::Task | Scope::Experiment)
                .then(|| place.project.clone()),
            machine: (scope == Scope::Machine).then(|| place.machine.clone()),
            replaces: s.replace.clone(),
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
            all.remove(at);
        }
        while all.len() + other >= MOST_LINES {
            let Some(at) = all.iter().position(|e| e.status == Status::Obsolete) else {
                return Err(Failure::invalid(format!(
                    "{MOST_LINES} notes are kept already; forget some first"
                )));
            };
            all.remove(at);
        }
        all.push(entry.clone());
        Ok((entry, false))
    })
}

/// Words of at least `least` letters or digits, lower case, each once, sorted.
fn words(text: &str, least: usize) -> Vec<String> {
    let mut all: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= least)
        .map(str::to_lowercase)
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The notes seen from here, the closest first: active ones, or all with `obsolete`.
/// With a query only those that share a word with it, the most shared words first, and
/// with `fill` the rest after them. Words match whole; `fill` is for a prompt, whose words
/// of one or two letters (in, is, to) would match most notes, so they do not count.
/// A secret in the query is redacted before it is matched.
pub fn recall(
    store: &Store,
    place: &Place,
    query: Option<&str>,
    obsolete: bool,
    fill: bool,
) -> Result<Vec<Entry>> {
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
    // Newest first among equals: a stable sort keeps this order.
    let mut found: Vec<(usize, Entry)> = load(store)?
        .0
        .into_iter()
        .rev()
        .filter(|e| place.sees(e) && (obsolete || e.status == Status::Active))
        .map(|e| (hits(&e), e))
        .filter(|(n, _)| words.is_empty() || fill || *n > 0)
        .collect();
    found.sort_by_key(|(n, e)| {
        (
            std::cmp::Reverse(*n),
            e.status == Status::Obsolete,
            near(e),
            -e.last_verified,
        )
    });
    Ok(found.into_iter().map(|(_, e)| e).collect())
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
            return Ok(all.remove(at));
        }
        all[at].status = Status::Obsolete;
        Ok(all[at].clone())
    })
}

/// One line each, at most `most` within `budget` characters; the rest are counted.
/// A note not confirmed for over a month says how long ago that was.
pub fn lines(entries: &[Entry], most: usize, budget: usize) -> String {
    let mut out = Vec::new();
    let mut used = 0;
    let now = crate::now();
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
        let age = match (now - e.last_verified) / 86_400 {
            ..=30 => String::new(),
            days @ ..=59 => format!(", {days} days"),
            days @ ..=729 => format!(", {} months", days / 30),
            days => format!(", {} years", days / 365),
        };
        let key = e
            .key
            .as_deref()
            .map(|k| format!(" {k}:"))
            .unwrap_or_default();
        let line = format!(
            "- {} [{} {}, {source}{gone}{age}]{key} {}",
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
                last_verified: n as i64,
                project: Some("/a/.git".into()),
                machine: None,
                replaces: None,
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
        // A correction to the same words changes nothing; a yes makes the note the user's.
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
