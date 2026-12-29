//! What the page of a project shows besides its runs. Nothing here changes anything.
use super::{
    Server,
    act::refused,
    api::{Query, reading},
    http::Refusal,
};
use oms_core::{
    goal::{self, Goal},
    projects::registry::{Entry, Presence},
    scrub, workspace,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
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
            let owner = now.registry.owner(Path::new(&goal.cwd), *at);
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
        let ours = now.registry.presence(&project) == (Presence::Here, false);
        let Some(root) = project.root.filter(|root| ours && root.is_dir()) else {
            return Ok(json!({"checkout": null}));
        };
        let seen = Handle::current().block_on(workspace::overview(&root));
        Ok(json!({"checkout": seen.map_err(refused)?}))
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
