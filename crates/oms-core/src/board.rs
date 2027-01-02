//! Shared short-lived project board: untrusted notes, advisory file claims,
//! active shell participants, and live runs. One source of truth for Pi,
//! Claude Code, Codex, Antigravity, `oms mcp`, `oms board`, and `oms web`.
//! No model turns, queues, credentials, or automatic execution.
use crate::{
    cache, memory, process, scrub,
    store::{Store, write_atomic},
    types::{Failure, FailureKind, ProcessId, Result, RunStatus},
    workspace,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    hash::{Hash, Hasher},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const SCHEMA: u32 = 1;
pub const TTL_SECS: i64 = 1800;
pub const MAX_POSTS: usize = 40;
pub const MAX_POST_BYTES: usize = 256 * 1024;
pub const MAX_BOARD_BYTES: usize = 1024 * 1024;
pub const MAX_CLAIMS: usize = 64;
pub const MAX_CLAIMS_PER_OWNER: usize = 32;
pub const MAX_PATH_BYTES: usize = 256;
pub const MAX_PARTICIPANTS: usize = 32;
pub const MAX_BOARDS: usize = 128;
pub const MAX_OWNER_BYTES: usize = 128;
pub const MAX_LABEL_BYTES: usize = 120;
const MAX_LIVE_RUNS: usize = 32;
const GIST_BYTES: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: String,
    pub author: String,
    pub program: String,
    pub target: String,
    pub text: String,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub path: String,
    pub owner: String,
    pub program: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessId>,
    pub claimed_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub owner: String,
    pub program: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessId>,
    pub seen_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub path: String,
    pub owner: String,
    pub program: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRun {
    pub id: String,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    pub task: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub project: String,
    pub posts: Vec<Post>,
    pub claims: Vec<Claim>,
    pub conflicts: Vec<Conflict>,
    pub participants: Vec<Participant>,
    pub live_runs: Vec<ActiveRun>,
}

#[derive(Clone, Debug)]
pub struct PostInput {
    pub id: Option<String>,
    pub author: String,
    pub program: String,
    pub target: String,
    pub text: String,
    pub label: Option<String>,
    pub process: Option<ProcessId>,
    pub max_bytes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostResult {
    pub id: String,
    pub duplicate: bool,
    pub board: Snapshot,
}

#[derive(Clone, Debug)]
pub struct ParticipantInput {
    pub owner: String,
    pub program: String,
    pub label: Option<String>,
    pub process: Option<ProcessId>,
}

#[derive(Clone, Debug)]
pub struct ClaimInput {
    pub owner: String,
    pub program: String,
    pub files: Vec<String>,
    pub label: Option<String>,
    pub process: Option<ProcessId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClaimResult {
    pub claims: BTreeMap<String, i64>,
    pub conflicts: Vec<Conflict>,
    pub board: Snapshot,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BoardFile {
    schema: u32,
    project_root: String,
    #[serde(default)]
    posts: Vec<Post>,
    #[serde(default)]
    claims: Vec<Claim>,
    #[serde(default)]
    participants: Vec<Participant>,
}

fn board_path(store: &Store, project_root: &str) -> PathBuf {
    let key = cache::name("b", &[project_root]);
    store.board().join(format!("{key}.json"))
}

fn fresh_id() -> String {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let seq = SERIAL.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let mut h1 = std::hash::DefaultHasher::new();
    (nanos, pid, seq, "a").hash(&mut h1);
    let mut h2 = std::hash::DefaultHasher::new();
    (nanos, pid, seq, "b").hash(&mut h2);
    format!("{:016x}{:016x}", h1.finish(), h2.finish())
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn valid_program(program: &str) -> bool {
    matches!(
        program,
        "web" | "pi" | "claude" | "codex" | "agy" | "shell" | "cli"
    )
}

pub fn valid_target(target: &str) -> bool {
    matches!(target, "all" | "pi" | "claude" | "codex" | "agy") || crate::rpc::mail::address(target)
}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= MAX_OWNER_BYTES
        && !owner.chars().any(char::is_control)
        && scrub::redact(owner) == owner
}

fn clean_label(label: Option<String>) -> Result<Option<String>> {
    let Some(raw) = label else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_LABEL_BYTES
        || trimmed.chars().any(char::is_control)
        || scrub::redact(trimmed) != trimmed
    {
        return Err(Failure::invalid("invalid board label"));
    }
    Ok(Some(trimmed.to_owned()))
}

pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".." | ".git") && !workspace::is_private(part))
        && scrub::redact(path) == path
}

fn valid_text(text: &str, max_bytes: usize) -> Result<String> {
    let cap = max_bytes.min(MAX_POST_BYTES);
    let normalized = text.replace("\r\n", "\n");
    if normalized.trim().is_empty() || normalized.len() > cap {
        return Err(Failure::invalid(format!(
            "board text must be non-empty and at most {cap} bytes"
        )));
    }
    if normalized
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Failure::invalid("board text contains control characters"));
    }
    if scrub::redact(&normalized) != normalized {
        return Err(Failure::invalid(
            "board text appears to contain sensitive content",
        ));
    }
    Ok(normalized)
}

fn alive(proc_id: Option<&ProcessId>) -> bool {
    proc_id.is_none_or(process::is_alive)
}

fn prune(file: &mut BoardFile, now: i64) -> bool {
    let before = (file.posts.len(), file.claims.len(), file.participants.len());
    file.posts.retain(|p| p.at + TTL_SECS > now);
    file.claims
        .retain(|c| c.expires_at > now && alive(c.process.as_ref()));
    file.participants
        .retain(|p| p.expires_at > now && alive(p.process.as_ref()));
    before != (file.posts.len(), file.claims.len(), file.participants.len())
}

fn is_empty(file: &BoardFile) -> bool {
    file.posts.is_empty() && file.claims.is_empty() && file.participants.is_empty()
}

fn load_file(path: &Path, project_root: &str) -> BoardFile {
    let Ok(bytes) = fs::read(path) else {
        return BoardFile {
            schema: SCHEMA,
            project_root: project_root.to_owned(),
            ..Default::default()
        };
    };
    match serde_json::from_slice::<BoardFile>(&bytes) {
        Ok(file) if file.project_root == project_root => file,
        _ => BoardFile {
            schema: SCHEMA,
            project_root: project_root.to_owned(),
            ..Default::default()
        },
    }
}

fn prune_old_boards(dir: &Path, now: i64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, i64, bool)> = Vec::new();
    for entry in entries.flatten().take(512) {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let empty = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<BoardFile>(&b).ok())
            .is_some_and(|mut f| {
                prune(&mut f, now);
                is_empty(&f)
            });
        files.push((path, mtime, empty));
    }
    if files.len() < MAX_BOARDS {
        return;
    }
    // Remove expired/empty boards first, then oldest until under MAX_BOARDS.
    let mut remaining = files.len();
    for (path, _, empty) in &files {
        if *empty {
            let _ = fs::remove_file(path);
            remaining = remaining.saturating_sub(1);
        }
    }
    if remaining < MAX_BOARDS {
        return;
    }
    let mut live: Vec<_> = files.into_iter().filter(|(_, _, empty)| !*empty).collect();
    live.sort_by_key(|(_, mtime, _)| *mtime);
    for (path, _, _) in live {
        if remaining < MAX_BOARDS {
            break;
        }
        let _ = fs::remove_file(path);
        remaining = remaining.saturating_sub(1);
    }
}

fn save_file(store: &Store, path: &Path, file: &BoardFile, now: i64) -> Result<()> {
    if is_empty(file) {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        return Ok(());
    }
    if !path.exists() {
        prune_old_boards(&store.board(), now);
    }
    let bytes = serde_json::to_vec(file).map_err(std::io::Error::from)?;
    write_atomic(path, &bytes)
}

fn touch_participant(
    file: &mut BoardFile,
    owner: &str,
    program: &str,
    label: Option<String>,
    process: Option<ProcessId>,
    now: i64,
) {
    if let Some(p) = file.participants.iter_mut().find(|p| p.owner == owner) {
        p.program = program.to_owned();
        if label.is_some() {
            p.label = label;
        }
        if process.is_some() {
            p.process = process;
        }
        p.seen_at = now;
        p.expires_at = now + TTL_SECS;
        return;
    }
    if file.participants.len() >= MAX_PARTICIPANTS {
        file.participants.sort_by_key(|p| p.seen_at);
        file.participants.remove(0);
    }
    file.participants.push(Participant {
        owner: owner.to_owned(),
        program: program.to_owned(),
        label,
        process,
        seen_at: now,
        expires_at: now + TTL_SECS,
    });
}

fn conflicts_for(claims: &[Claim], owner: &str, paths: &[String]) -> Vec<Conflict> {
    let wanted: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    claims
        .iter()
        .filter(|c| c.owner != owner && wanted.contains(c.path.as_str()))
        .map(|c| Conflict {
            path: c.path.clone(),
            owner: c.owner.clone(),
            program: c.program.clone(),
            label: c.label.clone(),
        })
        .collect()
}

fn board_conflicts(claims: &[Claim]) -> Vec<Conflict> {
    let mut owners_by_path: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for c in claims {
        owners_by_path.entry(&c.path).or_default().insert(&c.owner);
    }
    claims
        .iter()
        .filter(|c| {
            owners_by_path
                .get(c.path.as_str())
                .is_some_and(|s| s.len() >= 2)
        })
        .map(|c| Conflict {
            path: c.path.clone(),
            owner: c.owner.clone(),
            program: c.program.clone(),
            label: c.label.clone(),
        })
        .collect()
}

async fn live_runs_for(store: &Store, project_root: &str) -> Vec<ActiveRun> {
    let store = store.clone();
    let Ok(runs) = crate::blocking(move || store.matching(|r| r.status.is_live())).await else {
        return Vec::new();
    };
    let mut resolved: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    for run in runs {
        if out.len() >= MAX_LIVE_RUNS {
            break;
        }
        let proj = if let Some(cached) = resolved.get(&run.cwd) {
            cached.clone()
        } else {
            let p = memory::project(Path::new(&run.cwd))
                .await
                .display()
                .to_string();
            resolved.insert(run.cwd.clone(), p.clone());
            p
        };
        if proj != project_root {
            continue;
        }
        let named = run.name.as_deref().unwrap_or(&run.task);
        let first_line = named
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        out.push(ActiveRun {
            id: run.id,
            status: run.status,
            provider: run.provider,
            model: run.served_model.or(run.model),
            session: run.session,
            activity: run
                .activity
                .as_deref()
                .map(|a| scrub::head(a, GIST_BYTES).to_owned()),
            task: scrub::head(first_line, GIST_BYTES).to_owned(),
        });
    }
    out
}

async fn snapshot(store: &Store, project_root: String, file: BoardFile) -> Snapshot {
    let conflicts = board_conflicts(&file.claims);
    let live_runs = live_runs_for(store, &project_root).await;
    Snapshot {
        project: project_root,
        posts: file.posts,
        claims: file.claims,
        conflicts,
        participants: file.participants,
        live_runs,
    }
}

fn mutate<T>(
    store: &Store,
    project_root: &str,
    work: impl FnOnce(&mut BoardFile, i64) -> Result<(T, bool)>,
) -> Result<(T, BoardFile)> {
    let _turn = store.hold("board/lock", "is updating the project board")?;
    let path = board_path(store, project_root);
    let now = crate::now();
    let mut file = load_file(&path, project_root);
    let pruned = prune(&mut file, now);
    let (out, dirty) = work(&mut file, now)?;
    if pruned || dirty {
        save_file(store, &path, &file, now)?;
    }
    Ok((out, file))
}

pub async fn read(store: &Store, cwd: &Path) -> Result<Snapshot> {
    let project_root = memory::project(cwd).await.display().to_string();
    let s = store.clone();
    let pr = project_root.clone();
    let (_, file) = crate::blocking(move || mutate(&s, &pr, |_, _| Ok(((), false)))).await?;
    Ok(snapshot(store, project_root, file).await)
}

pub async fn post(store: &Store, cwd: &Path, input: PostInput) -> Result<PostResult> {
    if !valid_program(&input.program) {
        return Err(Failure::invalid("invalid board program"));
    }
    if !valid_target(&input.target) {
        return Err(Failure::invalid("invalid board target"));
    }
    if !valid_owner(&input.author) {
        return Err(Failure::invalid("invalid board author"));
    }
    let label = clean_label(input.label)?;
    let text = valid_text(&input.text, input.max_bytes)?;
    let id = match input.id {
        Some(id) => {
            if !valid_id(&id) {
                return Err(Failure::invalid("invalid board post id"));
            }
            id
        }
        None => fresh_id(),
    };
    let project_root = memory::project(cwd).await.display().to_string();
    let s = store.clone();
    let pr = project_root.clone();
    let post_id = id.clone();
    let ((duplicate, saved_id), file) = crate::blocking(move || {
        mutate(&s, &pr, |file, now| {
            if let Some(old) = file.posts.iter().find(|p| p.id == post_id) {
                if old.author != input.author || old.target != input.target || old.text != text {
                    return Err(Failure::invalid("post id already used"));
                }
                return Ok(((true, post_id), false));
            }
            let total_bytes: usize = file.posts.iter().map(|p| p.text.len()).sum();
            if file.posts.len() >= MAX_POSTS || total_bytes + text.len() > MAX_BOARD_BYTES {
                return Err(Failure::new(
                    FailureKind::LimitReached,
                    "board full; notes expire after 30 minutes",
                ));
            }
            file.posts.push(Post {
                id: post_id.clone(),
                author: input.author.clone(),
                program: input.program.clone(),
                target: input.target,
                text,
                at: now,
            });
            if input.process.is_some() {
                touch_participant(
                    file,
                    &input.author,
                    &input.program,
                    label,
                    input.process,
                    now,
                );
            }
            Ok(((false, post_id), true))
        })
    })
    .await?;
    Ok(PostResult {
        id: saved_id,
        duplicate,
        board: snapshot(store, project_root, file).await,
    })
}

pub async fn join(store: &Store, cwd: &Path, input: ParticipantInput) -> Result<()> {
    if !valid_program(&input.program) {
        return Err(Failure::invalid("invalid board program"));
    }
    if !valid_owner(&input.owner) {
        return Err(Failure::invalid("invalid participant owner"));
    }
    let label = clean_label(input.label)?;
    let project_root = memory::project(cwd).await.display().to_string();
    let s = store.clone();
    let pr = project_root.clone();
    crate::blocking(move || {
        mutate(&s, &pr, |file, now| {
            touch_participant(
                file,
                &input.owner,
                &input.program,
                label,
                input.process,
                now,
            );
            Ok(((), true))
        })
    })
    .await?;
    Ok(())
}

pub async fn claim(store: &Store, cwd: &Path, input: ClaimInput) -> Result<ClaimResult> {
    if !valid_program(&input.program) {
        return Err(Failure::invalid("invalid board program"));
    }
    if !valid_owner(&input.owner) {
        return Err(Failure::invalid("invalid claim owner"));
    }
    if input.files.is_empty()
        || input.files.len() > MAX_CLAIMS_PER_OWNER
        || input.files.iter().any(|p| !valid_path(p))
    {
        return Err(Failure::invalid(
            "expected 1–32 non-private project-relative file names",
        ));
    }
    let label = clean_label(input.label)?;
    let project_root = memory::project(cwd).await.display().to_string();
    let s = store.clone();
    let pr = project_root.clone();
    let ((owner_claims, conflicts), file) = crate::blocking(move || {
        mutate(&s, &pr, |file, now| {
            let unique: BTreeSet<String> = input.files.iter().cloned().collect();
            let owned_paths: BTreeSet<&str> = file
                .claims
                .iter()
                .filter(|c| c.owner == input.owner)
                .map(|c| c.path.as_str())
                .collect();
            let new_count = unique
                .iter()
                .filter(|p| !owned_paths.contains(p.as_str()))
                .count();
            if owned_paths.len() + new_count > MAX_CLAIMS_PER_OWNER {
                return Err(Failure::invalid("release some of the 32 claims first"));
            }
            if file.claims.len() + new_count > MAX_CLAIMS {
                return Err(Failure::new(
                    FailureKind::LimitReached,
                    "too many active file claims on this board",
                ));
            }
            let expires_at = now + TTL_SECS;
            for path in unique {
                if let Some(existing) = file
                    .claims
                    .iter_mut()
                    .find(|c| c.owner == input.owner && c.path == path)
                {
                    existing.program = input.program.clone();
                    if label.is_some() {
                        existing.label = label.clone();
                    }
                    if input.process.is_some() {
                        existing.process = input.process.clone();
                    }
                    existing.claimed_at = now;
                    existing.expires_at = expires_at;
                } else {
                    file.claims.push(Claim {
                        path,
                        owner: input.owner.clone(),
                        program: input.program.clone(),
                        label: label.clone(),
                        process: input.process.clone(),
                        claimed_at: now,
                        expires_at,
                    });
                }
            }
            if input.process.is_some() {
                touch_participant(
                    file,
                    &input.owner,
                    &input.program,
                    label,
                    input.process,
                    now,
                );
            }
            let owner_claims: BTreeMap<String, i64> = file
                .claims
                .iter()
                .filter(|c| c.owner == input.owner)
                .map(|c| (c.path.clone(), c.expires_at))
                .collect();
            let conflicts = conflicts_for(&file.claims, &input.owner, &input.files);
            Ok(((owner_claims, conflicts), true))
        })
    })
    .await?;
    Ok(ClaimResult {
        claims: owner_claims,
        conflicts,
        board: snapshot(store, project_root, file).await,
    })
}

pub async fn release(
    store: &Store,
    cwd: &Path,
    owner: &str,
    files: Option<Vec<String>>,
) -> Result<Snapshot> {
    if !valid_owner(owner) {
        return Err(Failure::invalid("invalid claim owner"));
    }
    if let Some(ref list) = files
        && (list.is_empty()
            || list.len() > MAX_CLAIMS_PER_OWNER
            || list.iter().any(|p| !valid_path(p)))
    {
        return Err(Failure::invalid(
            "expected 1–32 non-private project-relative file names",
        ));
    }
    let project_root = memory::project(cwd).await.display().to_string();
    let s = store.clone();
    let pr = project_root.clone();
    let owner = owner.to_owned();
    let (_, file) = crate::blocking(move || {
        mutate(&s, &pr, |file, _now| {
            let before_claims = file.claims.len();
            let before_parts = file.participants.len();
            match files {
                Some(list) => {
                    let drop_set: BTreeSet<String> = list.into_iter().collect();
                    file.claims
                        .retain(|c| !(c.owner == owner && drop_set.contains(&c.path)));
                }
                None => {
                    file.claims.retain(|c| c.owner != owner);
                    file.participants.retain(|p| p.owner != owner);
                }
            }
            let dirty =
                before_claims != file.claims.len() || before_parts != file.participants.len();
            Ok(((), dirty))
        })
    })
    .await?;
    Ok(snapshot(store, project_root, file).await)
}

/// Lightweight change stamp for SSE polling. Combines inode XOR, max mtime sec,
/// and max mtime nsec across `<state>/board/*.json` so atomic renames within
/// the same millisecond still produce a new stamp.
pub fn changed_at(store: &Store) -> Option<(u64, i64, i64)> {
    let dir = fs::read_dir(store.board()).ok()?;
    let mut sig = 0u64;
    let mut count = 0u64;
    let mut max_sec = 0i64;
    let mut max_nsec = 0i64;
    for entry in dir.flatten().take(512) {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|n| n.ends_with(".json")) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        count += 1;
        sig ^= meta.ino();
        let (sec, nsec) = (meta.mtime(), meta.mtime_nsec());
        if (sec, nsec) > (max_sec, max_nsec) {
            max_sec = sec;
            max_nsec = nsec;
        }
    }
    Some((sig.rotate_left(16) ^ count, max_sec, max_nsec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn temp_store(name: &str) -> (PathBuf, Store) {
        let root = std::env::temp_dir().join(format!("oms-board-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo")).unwrap();
        let store = Store::open(&root.join("state")).unwrap();
        (root, store)
    }

    #[tokio::test]
    async fn post_idempotency_secrets_and_caps() {
        let (root, store) = temp_store("post");
        let repo = root.join("repo");
        let id = "a".repeat(32);
        let input = |id: Option<String>, text: &str, target: &str| PostInput {
            id,
            author: "claude-1".into(),
            program: "claude".into(),
            target: target.into(),
            text: text.into(),
            label: Some("main".into()),
            process: process::identify(std::process::id() as i32),
            max_bytes: MAX_POST_BYTES,
        };
        let first = post(&store, &repo, input(Some(id.clone()), "hello board", "all"))
            .await
            .unwrap();
        assert!(!first.duplicate);
        assert_eq!(first.board.posts.len(), 1);
        let stamp1 = changed_at(&store);

        // Idempotent retry
        let dup = post(&store, &repo, input(Some(id.clone()), "hello board", "all"))
            .await
            .unwrap();
        assert!(dup.duplicate);
        assert_eq!(dup.board.posts.len(), 1);

        // Mismatched reuse rejected
        assert!(
            post(&store, &repo, input(Some(id), "changed", "all"))
                .await
                .is_err()
        );

        // Secret rejected
        let secret = format!("sk-ant-api03-{}", "x".repeat(40));
        assert!(
            post(&store, &repo, input(None, &secret, "all"))
                .await
                .is_err()
        );

        // Cap at MAX_POSTS
        for i in 1..MAX_POSTS {
            post(&store, &repo, input(None, &format!("msg {i}"), "codex"))
                .await
                .unwrap();
        }
        let stamp2 = changed_at(&store);
        assert_ne!(stamp1, stamp2);
        let err = post(&store, &repo, input(None, "overflow", "all"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, FailureKind::LimitReached);

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn claims_conflicts_release_and_dead_pid_pruning() {
        let (root, store) = temp_store("claims");
        let repo = root.join("repo");
        let self_pid = process::identify(std::process::id() as i32);

        let a = claim(
            &store,
            &repo,
            ClaimInput {
                owner: "pi-a".into(),
                program: "pi".into(),
                files: vec!["src/a.rs".into(), "src/b.rs".into()],
                label: Some("alpha".into()),
                process: self_pid.clone(),
            },
        )
        .await
        .unwrap();
        assert!(a.conflicts.is_empty());
        assert_eq!(a.claims.len(), 2);
        let stamp1 = changed_at(&store);

        let b = claim(
            &store,
            &repo,
            ClaimInput {
                owner: "codex-b".into(),
                program: "codex".into(),
                files: vec!["src/a.rs".into()],
                label: Some("beta".into()),
                process: self_pid,
            },
        )
        .await
        .unwrap();
        assert_eq!(b.conflicts.len(), 1);
        assert_eq!(b.conflicts[0].owner, "pi-a");
        assert_eq!(b.conflicts[0].path, "src/a.rs");
        assert_eq!(b.board.conflicts.len(), 2);
        let stamp2 = changed_at(&store);
        assert_ne!(stamp1, stamp2);

        // Invalid paths refused
        for bad in ["../x.rs", "/abs/x.rs", ".git/config", ".env", "a//b"] {
            assert!(
                claim(
                    &store,
                    &repo,
                    ClaimInput {
                        owner: "pi-a".into(),
                        program: "pi".into(),
                        files: vec![bad.into()],
                        label: None,
                        process: None,
                    },
                )
                .await
                .is_err(),
                "expected reject for {bad}"
            );
        }

        // Release one file
        let after = release(&store, &repo, "pi-a", Some(vec!["src/a.rs".into()]))
            .await
            .unwrap();
        assert!(after.conflicts.is_empty());
        assert_eq!(after.claims.len(), 2);

        // Dead PID claim auto-prunes on read
        let mut dead = Command::new("true").spawn().unwrap();
        let dead_pid = dead.id() as i32;
        let _ = dead.wait().unwrap();
        let dead_proc = ProcessId {
            pid: dead_pid,
            started: "0".into(),
        };
        claim(
            &store,
            &repo,
            ClaimInput {
                owner: "dead-owner".into(),
                program: "agy".into(),
                files: vec!["src/dead.rs".into()],
                label: None,
                process: Some(dead_proc),
            },
        )
        .await
        .unwrap();
        let snap = read(&store, &repo).await.unwrap();
        assert!(snap.claims.iter().all(|c| c.owner != "dead-owner"));
        assert!(snap.participants.iter().all(|p| p.owner != "dead-owner"));

        // Release all for pi-a and codex-b removes the board file
        release(&store, &repo, "pi-a", None).await.unwrap();
        let empty = release(&store, &repo, "codex-b", None).await.unwrap();
        assert!(empty.claims.is_empty());
        assert!(empty.participants.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn join_updates_releases_and_prunes_dead_participants() {
        let (root, store) = temp_store("join");
        let repo = root.join("repo");
        let self_pid = process::identify(std::process::id() as i32);

        join(
            &store,
            &repo,
            ParticipantInput {
                owner: "web-pane-123".into(),
                program: "shell".into(),
                label: Some("Shell 1".into()),
                process: self_pid.clone(),
            },
        )
        .await
        .unwrap();
        let snap = read(&store, &repo).await.unwrap();
        assert_eq!(snap.participants.len(), 1);
        assert_eq!(snap.participants[0].owner, "web-pane-123");
        assert_eq!(snap.participants[0].program, "shell");
        assert_eq!(snap.participants[0].label.as_deref(), Some("Shell 1"));

        join(
            &store,
            &repo,
            ParticipantInput {
                owner: "web-pane-123".into(),
                program: "shell".into(),
                label: Some("Renamed shell".into()),
                process: self_pid,
            },
        )
        .await
        .unwrap();
        let snap = read(&store, &repo).await.unwrap();
        assert_eq!(snap.participants.len(), 1);
        assert_eq!(snap.participants[0].label.as_deref(), Some("Renamed shell"));

        let mut dead = Command::new("true").spawn().unwrap();
        let dead_pid = dead.id() as i32;
        let _ = dead.wait().unwrap();
        join(
            &store,
            &repo,
            ParticipantInput {
                owner: "web-pane-dead".into(),
                program: "codex".into(),
                label: None,
                process: Some(ProcessId {
                    pid: dead_pid,
                    started: "0".into(),
                }),
            },
        )
        .await
        .unwrap();
        let snap = read(&store, &repo).await.unwrap();
        assert_eq!(snap.participants.len(), 1);
        assert_eq!(snap.participants[0].owner, "web-pane-123");

        let snap = release(&store, &repo, "web-pane-123", None).await.unwrap();
        assert!(snap.participants.is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
