//! What the page of a project shows besides its runs. Nothing here changes anything.
use super::{
    Server,
    act::refused,
    api::{PATCH_READ, Query, patch_page, reading},
    http::Refusal,
    snapshot::Snapshot,
};
use hyper::StatusCode;
use oms_core::{
    goal::{self, Goal},
    history::Entry as Change,
    past::{self, Past},
    projects::registry::{Entry, Presence},
    scrub, workspace,
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::runtime::Handle;

/// Of one project; the older ones have long ended.
const GOALS: usize = 20;

pub async fn project(server: &Server, id: &str) -> Result<Entry, Refusal> {
    let now = server.board.get().await?;
    let found = now.registry.entries().find(|e| e.id == id).cloned();
    found.ok_or_else(|| Refusal::missing(format!("unknown project `{id}`")))
}

/// The goals that were set in a project, as OMS keeps them: nothing is checked anew.
pub async fn goals(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&[])?;
    let project = project(server, id).await?;
    let now = server.board.get().await?;
    reading(server, move |server| {
        let mut all = goal::all(&server.manager.store);
        all.retain(|(goal, at)| {
            let owner = now.registry.owner_of_goal(Path::new(&goal.cwd), *at);
            owner.is_some_and(|e| e.id == project.id)
        });
        let shown: Vec<_> = all.iter().take(GOALS).map(aim).collect();
        Ok(json!({"goals": shown, "total": all.len()}))
    })
    .await
}

/// The branch and state of its directory, as Git tells without writing even its index; null
/// where the directory is not there, or holds another repository now.
pub async fn checkout(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&[])?;
    let project = project(server, id).await?;
    let now = server.board.get().await?;
    reading(server, move |_| {
        let Some(root) = place(&now, &project) else {
            return Ok(json!({"checkout": null}));
        };
        let seen = Handle::current().block_on(workspace::overview(&root));
        let seen = seen.map_err(refused)?;
        Ok(json!({"checkout": seen, "bare": seen.bare}))
    })
    .await
}

/// Of the changes of one project, the newest.
const CHANGES: usize = 50;

/// Where its files are, for Git to read. None where they are gone or another's.
fn place(now: &Snapshot, project: &Entry) -> Option<PathBuf> {
    let ours = now.registry.presence(project) == (Presence::Here, false);
    let root = project.root.clone();
    root.filter(|root| ours && root.is_dir())
}

/// What turns and patches changed in it, also in its linked worktrees.
fn past(server: &Server, now: &Snapshot, project: &Entry) -> Vec<Past> {
    let mut all = past::all(&server.manager.store);
    for past in &mut all {
        let owner = |e: &Change| now.registry.owner(&past.root, e.at);
        past.entries
            .retain(|e| owner(e).is_some_and(|o| o.id == project.id));
    }
    all
}

/// Those that OMS still has, the newest first.
pub async fn changes(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&[])?;
    let project = project(server, id).await?;
    let now = server.board.get().await?;
    reading(server, move |server| {
        let mut all = past(server, &now, &project);
        let of = all.iter_mut().flat_map(|p| {
            let (key, root) = (&p.key, &p.root);
            p.entries.iter_mut().map(move |e| (key, root, e))
        });
        let mut of: Vec<_> = of.collect();
        of.sort_by_key(|(.., e)| Reverse(e.at));
        let total = of.len();
        of.truncate(CHANGES);
        let here = place(&now, &project);
        if let Some(root) = &here {
            let mut entries: Vec<_> = of.iter_mut().map(|(.., e)| &mut **e).collect();
            Handle::current()
                .block_on(past::look_up(root, &mut entries))
                .map_err(refused)?;
        }
        let rows = of.iter().map(|(key, root, e)| {
            let mut row = change_row(e);
            row["id"] = format!("{key}-{}", e.id).into();
            row["directory"] = json!(root);
            // Unknown where nobody can look.
            row["gone"] = json!(here.is_some().then_some(e.gone));
            row
        });
        Ok(json!({"changes": rows.collect::<Vec<_>>(), "total": total}))
    })
    .await
}

fn change_row(e: &Change) -> Value {
    let added: Option<u64> = e.files.iter().map(|f| f.added).sum();
    let deleted: Option<u64> = e.files.iter().map(|f| f.deleted).sum();
    let complete = e.total == e.files.len();
    json!({
        "session": e.session,
        "reply": e.reply,
        "added": added.filter(|_| complete),
        "deleted": deleted.filter(|_| complete),
        "at": e.at,
        "label": e.label,
        "kind": e.kind,
        "of": e.of,
        "files": e.files.iter().take(3).map(|f| &f.path).collect::<Vec<_>>(),
        "total": e.total,
        "left_out": e.left_out,
        "kept_until": e.kept_until,
    })
}

/// Only a complete, single-page text diff can be reviewed for browser undo.
pub(super) fn reviewable(entry: &Change, page: &Value) -> bool {
    entry.total > 0
        && entry.total == entry.files.len()
        && entry.left_out.is_empty()
        && entry
            .files
            .iter()
            .all(|f| f.added.is_some() && f.deleted.is_some())
        && page["files"]
            .as_array()
            .is_some_and(|files| files.len() == entry.total)
        && page["cut"] == 0
        && page["redacted"] == false
        && page["withheld"]["total"] == 0
}

/// What one of them did to the files, a page at a time.
pub async fn change(
    server: &Arc<Server>,
    id: &str,
    name: &str,
    query: &Query<'_>,
) -> Result<Value, Refusal> {
    query.only(&["offset"])?;
    let offset = query.number("offset")?.unwrap_or(0);
    let project = project(server, id).await?;
    let now = server.board.get().await?;
    let name = name.to_string();
    reading(server, move |server| {
        let all = past(server, &now, &project);
        let found = name.split_once('-').and_then(|(key, id)| {
            let past = all.iter().find(|p| p.key == key)?;
            past.entries.iter().find(|e| e.id == id)
        });
        let found = found.ok_or_else(|| Refusal::missing(format!("unknown change `{name}`")))?;
        let gone = |why: &str| Refusal::new(StatusCode::CONFLICT, "refused", why);
        let root = place(&now, &project);
        let root = root.ok_or_else(|| gone("the directory of this project is not there now"))?;
        let mut one = found.clone();
        Handle::current()
            .block_on(past::look_up(&root, &mut [&mut one]))
            .map_err(refused)?;
        if one.gone {
            return Err(gone(
                "Git has cleaned up the files of this change; it keeps them for about two weeks",
            ));
        }
        let diff = past::diff(&root, &one, PATCH_READ);
        let mut said = patch_page(Handle::current().block_on(diff).map_err(refused)?, offset)?;
        if offset == 0 {
            said["change"] = change_row(&one);
            if all
                .iter()
                .any(|p| p.root == root && name.starts_with(&format!("{}-", p.key)))
                && reviewable(&one, &said)
            {
                said["before"] = json!(one.before);
            }
        }
        Ok(said)
    })
    .await
}

fn aim((goal, touched): &(Goal, i64)) -> Value {
    let clean = |text: &str| scrub::redact(text).into_owned();
    let some = |text: &Option<String>| text.as_deref().map(clean);
    let items = goal.items.iter().map(|i| {
        json!({
            "text": clean(&i.text),
            "command": some(&i.command),
            "done": i.done,
            "verified": i.verified,
            "why": i.verification.reason(),
            "evidence": some(&i.evidence),
            "run": i.run,
        })
    });
    let last = goal
        .checks
        .last()
        .map(|c| json!({"at": c.at, "said": clean(&c.said), "passed": c.passed, "run": c.run}));
    json!({
        "id": goal.id,
        "objective": clean(&goal.objective),
        "state": goal.state,
        "reason": some(&goal.reason),
        "until": goal.until,
        "check": some(&goal.check),
        "ci": goal.ci,
        "criteria": items.collect::<Vec<_>>(),
        "last": last,
        "stop_when": some(&goal.stop_when),
        "progress": some(&goal.progress),
        "turns": goal.turns,
        "max_turns": goal.max_turns,
        "deadline": goal.deadline,
        "directory": goal.cwd,
        "started_at": goal.started_at,
        "touched_at": touched,
    })
}
