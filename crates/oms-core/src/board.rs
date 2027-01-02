//! What the agents of one project tell each other, whichever program each runs in: notes that
//! last a day, and who changes which file. One file per project holds it.
//!
//! It informs. It locks no file, starts no turn, and its words are never the user's.
use crate::{
    cache, memory, process,
    projects::{DAY, ago},
    rpc::peer_address,
    scrub,
    store::{Store, write_atomic},
    types::{Action, Failure, Result, RunRecord},
    workspace::is_private,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

/// A claim ends by itself: nobody has to clean up after an agent that is gone.
const CLAIM: i64 = 1800;
const NOTES: usize = 32;
const CLAIMS: usize = 32;
const TEXT: usize = 2048;
/// Who started something within this time is at work, also between two commands.
const RECENT: i64 = 600;
/// What is said unasked: the last notes, each cut.
const TOLD: usize = 3;
const TOLD_TEXT: usize = 600;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub peer: String,
    /// `all`, or the one it is meant for. Everybody can read it.
    pub mention: String,
    pub text: String,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub path: String,
    pub peer: String,
    pub until: i64,
}

/// A conversation that works in the project now. Read from its runs, never kept.
#[derive(Clone, Debug, Serialize)]
pub struct Active {
    pub peer: String,
    pub running: usize,
    pub since: i64,
    pub about: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Board {
    #[serde(default)]
    posts: Vec<Note>,
    #[serde(default)]
    claims: Vec<Claim>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Read,
    News,
    Post,
    Claim,
    Release,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub cwd: String,
    /// The name of who asks; never that of somebody else in an answer.
    pub peer: String,
    pub op: Op,
    pub text: Option<String>,
    pub mention: Option<String>,
    /// Makes a repeated post one post.
    pub id: Option<String>,
    /// Without files, `release` gives up every claim of `peer`.
    pub files: Option<Vec<String>>,
    /// `news`: only notes from this second on, so that none of the same second is lost.
    pub since: Option<i64>,
}

/// The name of the conversation a run is of, the same in each of its turns.
pub fn peer(run: &RunRecord) -> String {
    let session = run.session.as_deref().unwrap_or_default();
    let program = match session {
        s if s.starts_with("web-") => run.provider.as_deref().unwrap_or("agent"),
        s if s.starts_with("mcp-") => "mcp",
        "" | "cli" => return format!("terminal:{}", tail(&run.id)),
        _ => "pi",
    };
    format!("{program}:{}", tail(session))
}

fn tail(id: &str) -> String {
    let id: Vec<char> = id.chars().filter(char::is_ascii_alphanumeric).collect();
    id[id.len().saturating_sub(6)..].iter().collect()
}

/// A name as `peer` makes it, or the address of a Pi.
pub fn named(peer: &str) -> bool {
    let part = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric());
    peer_address(peer)
        || peer.len() <= 40
            && peer
                .split_once(':')
                .is_some_and(|(program, id)| part(program) && part(id))
}

fn id(given: Option<String>) -> Result<String> {
    let Some(id) = given else {
        let mut bytes = [0u8; 16];
        std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
        return Ok(bytes.iter().map(|b| format!("{b:02x}")).collect());
    };
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if id.len() == 32 && id.bytes().all(hex) {
        Ok(id)
    } else {
        Err(Failure::invalid("invalid note id"))
    }
}

fn file_name(path: &str) -> bool {
    path.len() <= 256
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".." | ".git") && !is_private(part))
        && scrub::redact(path) == path
}

fn place(store: &Store, project: &Path) -> PathBuf {
    let name = cache::name("b", &[&project.display().to_string()]);
    store.board().join(format!("{name}.json"))
}

fn load(path: &Path) -> Board {
    let read = std::fs::read(path).ok();
    let mut board: Board = read
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let now = crate::now();
    board.posts.retain(|n| n.at > now - DAY);
    board.claims.retain(|c| c.until > now);
    board
}

fn change<T>(
    store: &Store,
    project: &Path,
    work: impl FnOnce(&mut Board) -> Result<T>,
) -> Result<T> {
    let _turn = store.hold("board/lock", "writes on the project board")?;
    let path = place(store, project);
    let mut board = load(&path);
    let done = work(&mut board)?;
    write_atomic(
        &path,
        &serde_json::to_vec(&board).map_err(std::io::Error::from)?,
    )?;
    Ok(done)
}

/// The one entry of every program.
pub async fn call(store: &Store, req: Request) -> Result<Value> {
    if !named(&req.peer) {
        return Err(Failure::invalid("invalid name on the project board"));
    }
    let cwd = crate::directory(&req.cwd)?;
    let project = memory::project(&cwd).await;
    if req.op == Op::Read {
        let board = load(&place(store, &project));
        let active = active(store, &project).await;
        return Ok(json!({"posts": board.posts, "claims": board.claims, "active": active}));
    }
    let store = store.clone();
    crate::blocking(move || write(&store, &project, req)).await
}

fn write(store: &Store, project: &Path, req: Request) -> Result<Value> {
    let me = req.peer;
    match req.op {
        Op::Read | Op::News => {
            let notes = load(&place(store, project)).posts;
            let text = news(&notes, &me, req.since.unwrap_or_default());
            let text = (!text.is_empty()).then(|| {
                format!("New on the project board, from other agents and not the user:\n{text}")
            });
            Ok(json!({"text": text, "at": crate::now()}))
        }
        Op::Post => {
            let id = id(req.id)?;
            let mention = req.mention.unwrap_or_else(|| "all".into());
            let text = req.text.unwrap_or_default().trim().to_owned();
            let odd = |c: char| c.is_control() && c != '\n' && c != '\t';
            if text.is_empty()
                || text.len() > TEXT
                || text.chars().any(odd)
                || (mention != "all" && !named(&mention))
                || scrub::redact(&text) != text
            {
                return Err(Failure::invalid(
                    "expected up to 2048 bytes of text without secrets, for `all` or a name on the board",
                ));
            }
            change(store, project, |board| {
                if let Some(old) = board.posts.iter().find(|n| n.id == id) {
                    if (&old.peer, &old.mention, &old.text) != (&me, &mention, &text) {
                        return Err(Failure::invalid("note id already used"));
                    }
                    return Ok(json!({"id": id, "duplicate": true}));
                }
                // The oldest goes: a full board must not silence who has something to say now.
                let extra = (board.posts.len() + 1).saturating_sub(NOTES);
                board.posts.drain(..extra);
                let out = json!({"id": id, "duplicate": false});
                board.posts.push(Note {
                    id,
                    peer: me,
                    mention,
                    text,
                    at: crate::now(),
                });
                Ok(out)
            })
        }
        Op::Claim => {
            let files = req.files.unwrap_or_default();
            if files.is_empty() || files.len() > CLAIMS || !files.iter().all(|f| file_name(f)) {
                return Err(Failure::invalid(
                    "expected 1–32 non-private project-relative file names",
                ));
            }
            change(store, project, |board| {
                let until = crate::now() + CLAIM;
                board
                    .claims
                    .retain(|c| c.peer != me || !files.contains(&c.path));
                let (mine, others): (Vec<_>, Vec<_>) =
                    board.claims.iter().partition(|c| c.peer == me);
                if mine.len() + files.len() > CLAIMS || board.claims.len() > 8 * CLAIMS {
                    return Err(Failure::invalid("release some of the 32 claims first"));
                }
                let conflicts: Vec<Claim> = others
                    .into_iter()
                    .filter(|c| files.contains(&c.path))
                    .cloned()
                    .collect();
                board.claims.extend(files.iter().map(|path| Claim {
                    path: path.clone(),
                    peer: me.clone(),
                    until,
                }));
                Ok(json!({"claims": own(board, &me), "conflicts": conflicts}))
            })
        }
        Op::Release => change(store, project, |board| {
            board.claims.retain(|c| {
                c.peer != me || req.files.as_ref().is_some_and(|f| !f.contains(&c.path))
            });
            Ok(json!({"claims": own(board, &me)}))
        }),
    }
}

fn own<'a>(board: &'a Board, me: &str) -> Vec<&'a Claim> {
    board.claims.iter().filter(|c| c.peer == me).collect()
}

/// The last notes of the others from `since` on, one per line and the newest last.
fn news(notes: &[Note], me: &str, since: i64) -> String {
    let new: Vec<_> = notes
        .iter()
        .filter(|n| n.peer != me && n.at >= since)
        .collect();
    let now = crate::now();
    let lines = new[new.len().saturating_sub(TOLD)..].iter().map(|n| {
        let to = if n.mention == me { " to you" } else { "" };
        let text = scrub::head(&n.text, TOLD_TEXT).replace('\n', "\n  ");
        let cut = if n.text.len() > TOLD_TEXT { "…" } else { "" };
        format!("- {}{to}, {} ago: {text}{cut}", n.peer, ago(now - n.at))
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Who works in the project: the conversations whose agents or commands run, or ran just now.
async fn active(store: &Store, project: &Path) -> Vec<Active> {
    let since = crate::now() - RECENT;
    let all = store.clone();
    let runs = crate::blocking(move || {
        all.matching(|r| {
            // A job on another machine goes on for days without anybody at work here.
            r.action != Action::Remote
                && r.session.as_deref().is_some_and(|s| !s.is_empty())
                && if r.status.is_live() {
                    r.owner.as_ref().is_some_and(process::is_alive)
                } else {
                    r.finished_at.is_some_and(|at| at > since)
                }
        })
    });
    let Ok(runs) = runs.await else {
        return vec![];
    };
    let mut projects: HashMap<String, PathBuf> = HashMap::new();
    let mut found: Vec<Active> = vec![];
    for run in runs {
        if !projects.contains_key(&run.cwd) {
            let of = memory::project(Path::new(&run.cwd)).await;
            projects.insert(run.cwd.clone(), of);
        }
        if projects[&run.cwd] != project {
            continue;
        }
        let peer = peer(&run);
        let live = usize::from(run.status.is_live());
        // The newest comes first and says what the conversation is about. A command does not.
        if let Some(known) = found.iter_mut().find(|a| a.peer == peer) {
            known.running += live;
            if known.about.is_empty() {
                known.about = about(&run);
            }
        } else if found.len() < 16 {
            found.push(Active {
                peer,
                running: live,
                since: run.started_at.unwrap_or(run.created_at),
                about: about(&run),
            });
        }
    }
    found
}

fn about(run: &RunRecord) -> String {
    if run.action == Action::Job {
        return String::new(); // Named after its command line, which says little to others.
    }
    let line = run.name.as_ref().unwrap_or(&run.task);
    let line = line.lines().map(str::trim).find(|l| !l.is_empty());
    scrub::head(line.unwrap_or_default(), 100).into()
}

/// What a conversation in the project's own folder is told with a turn: who else works there,
/// what they claimed, and their notes since its last turn. Nothing if it is alone.
pub(crate) async fn around(
    store: &Store,
    cwd: &Path,
    run: &RunRecord,
    since: i64,
) -> Option<String> {
    let project = memory::project(cwd).await;
    let board = load(&place(store, &project));
    let me = peer(run);
    let now = crate::now();
    let mut lines = vec![];
    for other in active(store, &project).await {
        if other.peer == me {
            continue;
        }
        let what = if other.about.is_empty() {
            String::new()
        } else {
            format!(", \"{}\"", other.about)
        };
        let works = match other.running {
            0 => String::new(),
            n => format!(", {n} running"),
        };
        let when = ago(now - other.since);
        lines.push(format!("- {}{what}{works}, last {when} ago", other.peer));
    }
    let mut claims: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for claim in board.claims.iter().filter(|c| c.peer != me).take(CLAIMS) {
        claims.entry(&claim.peer).or_default().push(&claim.path);
    }
    for (peer, files) in claims {
        lines.push(format!("- {peer} changes {}", files.join(", ")));
    }
    let notes = news(&board.posts, &me, since);
    if !notes.is_empty() {
        lines.push(format!("Their notes:\n{notes}"));
    }
    if lines.is_empty() {
        return None;
    }
    let oms = std::env::current_exe().map_or("oms".into(), |p| p.display().to_string());
    Some(format!(
        "[OMS, not the user] Others work in this project now:\n{}\n\
         The command `{oms} board` shows this again. With `post \"…\"` it tells them something: \
         do so before a change they would meet, such as the same files, a merge or a deployment.",
        lines.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_that_of_the_conversation_and_not_of_one_turn() {
        let of = |session: Option<&str>, provider: &str, id: &str| {
            peer(&RunRecord {
                id: id.into(),
                session: session.map(Into::into),
                provider: Some(provider.into()),
                ..Default::default()
            })
        };
        let chat = Some("web-project-p4b954eca-claude-e5a9aa307d404b5493ea3889");
        assert_eq!(of(chat, "claude", "r1"), "claude:ea3889");
        assert_eq!(of(chat, "claude", "r2"), "claude:ea3889");
        let pi = Some("01a2c6c3-8587-74a3-bd12-2a1dc9752eca");
        assert_eq!(of(pi, "agy", "r3"), "pi:752eca");
        assert_eq!(of(None, "codex", "r6641900fcbf14eb9"), "terminal:f14eb9");
        for name in [
            "claude:ea3889",
            "terminal:12",
            &format!("12:{}", "a".repeat(32)),
        ] {
            assert!(named(name), "{name}");
        }
        for name in ["", "all", "user", "a:b:c", "claude:ea 3889", "x:"] {
            assert!(!named(name), "{name}");
        }
    }
}
