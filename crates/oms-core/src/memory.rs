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
use std::{collections::HashSet, path::Path, time::Duration};

/// Characters of one note; a longer text belongs in a file of the project.
const MOST_CHARS: usize = 500;
/// Notes kept in all; obsolete ones go first when there are more.
const MOST_ENTRIES: usize = 1000;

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
}

/// Where a request comes from.
pub struct Place {
    pub project: String,
    pub machine: String,
}

impl Place {
    pub async fn of(cwd: &Path) -> Self {
        let project = match workspace::project(cwd).await {
            Some((_, common)) => common,
            None => std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.into()),
        };
        let machine = rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .into_owned();
        Self {
            project: project.display().to_string(),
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub content: String,
    /// Scope, kind, source and key are needed for a new note; a correction keeps
    /// those of the note it replaces unless they are given.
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

fn load(store: &Store) -> Vec<Entry> {
    let text = std::fs::read_to_string(file(store)).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Reads, changes and writes the notes while no other process does.
fn change<T>(store: &Store, work: impl FnOnce(&mut Vec<Entry>) -> Result<T>) -> Result<T> {
    let mut turn = None;
    for _ in 0..100 {
        turn = store.lock("memory/lock")?;
        if turn.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _turn = turn.ok_or_else(|| Failure::invalid("another process is writing the notes"))?;
    let mut all = load(store);
    let done = work(&mut all)?;
    let lines: Vec<String> = all
        .iter()
        .filter_map(|e| serde_json::to_string(e).ok())
        .collect();
    write_atomic(&file(store), (lines.join("\n") + "\n").as_bytes())?;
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

/// Keeps a note, or says why not. `true` when it was already known.
pub fn save(store: &Store, place: &Place, s: Save) -> Result<(Entry, bool)> {
    let content = s.content.trim();
    if content.is_empty() || content.chars().count() > MOST_CHARS {
        return Err(Failure::invalid(format!(
            "a note has 1 to {MOST_CHARS} characters; keep longer text in a file of the project"
        )));
    }
    let clean = scrub::redact(content);
    if clean.matches(scrub::MARK).count() > content.matches(scrub::MARK).count() {
        return Err(Failure::invalid(
            "this looks like a credential, which OMS never stores; nothing was saved",
        ));
    }
    let now = crate::now();
    change(store, |all| {
        let old = match &s.replace {
            Some(id) => {
                let found = all.iter_mut().find(|e| &e.id == id && place.sees(e));
                let found =
                    found.ok_or_else(|| Failure::invalid(format!("no note `{id}` here")))?;
                found.status = Status::Obsolete;
                Some(found.clone())
            }
            None => None,
        };
        let (scope, kind, source) = match (s.scope, s.kind, s.source, &old) {
            (Some(scope), Some(kind), Some(source), _) => (scope, kind, source),
            (scope, kind, source, Some(old)) => (
                scope.unwrap_or(old.scope),
                kind.unwrap_or(old.kind),
                source.unwrap_or(old.source),
            ),
            _ => {
                return Err(Failure::invalid(
                    "a new note needs its scope, kind and source",
                ));
            }
        };
        let rule = matches!(
            kind,
            Kind::Preference | Kind::Constraint | Kind::Decision | Kind::Correction
        );
        if rule && source == Source::Inferred {
            return Err(Failure::invalid(
                "only the user makes a preference, constraint, decision or correction: propose it, and save it with source user_confirmed once they agree",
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
        if let Some(known) = all.iter_mut().find(|e| seen(e) && same(&e.content, &clean)) {
            known.last_verified = now;
            return Ok((known.clone(), true));
        }
        let rival = all
            .iter()
            .find(|e| seen(e) && key.is_some() && e.key == key);
        if let Some(rival) = rival {
            return Err(Failure::invalid(format!(
                "note {} says otherwise about `{}`: \"{}\". Ask the user which holds, then update {} or forget one",
                rival.id,
                rival.key.as_deref().unwrap_or_default(),
                rival.content,
                rival.id
            )));
        }
        while all.len() >= MOST_ENTRIES {
            let Some(at) = all.iter().position(|e| e.status == Status::Obsolete) else {
                return Err(Failure::invalid(format!(
                    "{MOST_ENTRIES} notes are kept already; forget some first"
                )));
            };
            all.remove(at);
        }
        let entry = Entry {
            id: new_id(all),
            scope,
            kind,
            key: key.clone(),
            content: clean.into_owned(),
            source,
            status: Status::Active,
            created_at: now,
            last_verified: now,
            project: matches!(scope, Scope::Project | Scope::Task | Scope::Experiment)
                .then(|| place.project.clone()),
            machine: (scope == Scope::Machine).then(|| place.machine.clone()),
            replaces: s.replace.clone(),
        };
        all.push(entry.clone());
        Ok((entry, false))
    })
}

/// The notes seen from here, the closest first: active ones, or all with `obsolete`.
/// With a query only those that share a word with it, the most matches first.
pub fn recall(store: &Store, place: &Place, query: Option<&str>, obsolete: bool) -> Vec<Entry> {
    let words: Vec<String> = query
        .unwrap_or_default()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 1)
        .map(str::to_lowercase)
        .collect();
    let hits = |e: &Entry| {
        let text = format!(
            "{} {} {:?}",
            e.content,
            e.key.as_deref().unwrap_or_default(),
            e.kind
        )
        .to_lowercase();
        words.iter().filter(|w| text.contains(w.as_str())).count()
    };
    let near = |e: &Entry| match e.scope {
        Scope::Task | Scope::Experiment => 0,
        Scope::Project => 1,
        Scope::Machine => 2,
        Scope::User => 3,
    };
    // Newest first among equals: a stable sort keeps this order.
    let mut found: Vec<(usize, Entry)> = load(store)
        .into_iter()
        .rev()
        .filter(|e| place.sees(e) && (obsolete || e.status == Status::Active))
        .map(|e| (hits(&e), e))
        .filter(|(n, _)| words.is_empty() || *n > 0)
        .collect();
    found.sort_by_key(|(n, e)| {
        (
            std::cmp::Reverse(*n),
            e.status == Status::Obsolete,
            near(e),
            -e.last_verified,
        )
    });
    found.into_iter().map(|(_, e)| e).collect()
}

/// Makes a note obsolete, or with `delete` removes it.
pub fn forget(store: &Store, place: &Place, id: &str, delete: bool) -> Result<Entry> {
    change(store, |all| {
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
pub fn lines(entries: &[Entry], most: usize, budget: usize) -> String {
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
        let key = e
            .key
            .as_deref()
            .map(|k| format!(" {k}:"))
            .unwrap_or_default();
        let line = format!(
            "- {} [{} {}, {source}{gone}]{key} {}",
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
                Source::Inferred,
            ),
        )
        .unwrap();
        assert_eq!(recall(&store, &here, None, false).len(), 3);
        let far: Vec<String> = recall(&store, &there, None, false)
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
        // A correction keeps what it does not say of the note it replaces.
        let fix = Save {
            content: "Use pip".into(),
            scope: None,
            kind: None,
            source: None,
            key: None,
            replace: Some(uv.id.clone()),
        };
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
        let all = recall(&store, &here, Some("pip"), true);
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
            !std::fs::read_to_string(file(&store))
                .unwrap()
                .contains("Z9Z9")
        );

        forget(&store, &here, &pip.id, false).unwrap();
        assert!(recall(&store, &here, Some("pip"), false).is_empty());
        let text = lines(&recall(&store, &here, Some("pip"), true), 9, 100);
        assert_eq!(
            text,
            format!(
                "- {} [project preference, user said, obsolete] package-manager: Use pip\n(1 more; recall with a query)",
                pip.id
            )
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
