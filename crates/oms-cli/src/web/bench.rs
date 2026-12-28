//! The benchmarks of a project, as the core keeps and compares them.
use super::{
    Server,
    api::{Query, reading},
    http::{Out, Refusal, Reply},
};
use hyper::{
    Response,
    header::{self, HeaderValue},
};
use oms_core::{
    bench::{self, Record},
    cluster::Timing,
    projects::registry::Entry,
    remote, scrub,
    store::Store,
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

async fn project(server: &Server, id: &str) -> Result<Entry, Refusal> {
    let now = server.board.get().await?;
    let found = now.registry.entries().find(|e| e.id == id).cloned();
    found.ok_or_else(|| Refusal::missing(format!("unknown project `{id}`")))
}

fn records(store: &Store, project: &Entry) -> Result<(Vec<Record>, usize), Refusal> {
    let read = project.key.as_deref().map(|key| bench::read(store, key));
    Ok(read.transpose()?.unwrap_or_default())
}

pub async fn list(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&[])?;
    let project = project(server, id).await?;
    reading(server, move |server| {
        let store = &server.manager.store;
        let (all, damaged) = records(store, &project)?;
        let mut runs = HashMap::new();
        let mut row = |r: &Record| {
            let mut row = json!(r);
            if let Some(row) = row.as_object_mut() {
                // Paths of this computer, which are nothing to a browser.
                row.remove("source");
                row.remove("manifest");
            }
            row["command"] = scrub::redact(&r.command).into();
            // With the attempt it always names one reading.
            row["key"] = json!(r.id().map(|id| match r.attempt {
                Some(at) => format!("{id}@{at}"),
                None => id.into(),
            }));
            let run = r.from.as_ref().and_then(|id| {
                let read = || remote::load(store, id).ok();
                let read = || read().map(|run| (run.attempt(), Timing::of(store, &run)));
                runs.entry(id.clone()).or_insert_with(read).as_ref()
            });
            // The run may have begun again since: then these are times of something else.
            let run = run.filter(|(attempt, _)| *attempt == r.attempt);
            row["timing"] = json!(run.map(|(_, timing)| timing));
            row
        };
        Ok(json!({
            "records": all.iter().map(&mut row).collect::<Vec<_>>(),
            "damaged_lines": damaged,
            "earlier": earlier(store, &project),
        }))
    })
    .await
}

/// What shows the numbers from before the project moved, which are kept under another key.
fn earlier(store: &Store, project: &Entry) -> Vec<String> {
    let there = project.former.iter().filter_map(|f| {
        let (root, key) = (f.root.as_deref()?, f.key.as_deref()?);
        // As that command will look for it.
        let same = remote::place(root.file_name()?.to_str()?, &root.join(".git")) == key;
        let shown = format!("oms bench --history-from {}", remote::sh(root.to_str()?));
        let has =
            same && project.key.as_deref() != Some(key) && !bench::load(store, key).is_empty();
        has.then_some(shown)
    });
    let mut there: Vec<_> = there.collect();
    there.dedup();
    there
}

/// As `oms bench --csv` prints it.
pub async fn csv(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Reply, Refusal> {
    query.only(&[])?;
    let project = project(server, id).await?;
    let text = reading(server, move |server| {
        let (all, _) = records(&server.manager.store, &project)?;
        let rows = all.iter().map(|r| bench::csv(r) + "\n");
        Ok(format!("{}\n", bench::CSV) + &rows.collect::<String>())
    });
    let mut reply = Response::new(Out::Text(text.await?.into()));
    for (name, value) in [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
        (
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"benchmarks.csv\"",
        ),
    ] {
        reply
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    Ok(reply)
}

/// As `oms bench NAME --baseline … --candidate …` does it, without a tolerance or a target.
pub async fn compare(server: &Arc<Server>, id: &str, query: &Query<'_>) -> Result<Value, Refusal> {
    query.only(&["name", "base", "candidate", "min_seeds"])?;
    let name = query.need("name")?.to_string();
    let side = |name| {
        let ids = query.need(name)?.split(',').map(String::from);
        Ok::<Vec<_>, Refusal>(ids.collect())
    };
    let (base, candidate) = (side("base")?, side("candidate")?);
    let seeds: Option<u8> = query.number("min_seeds")?;
    let project = project(server, id).await?;
    reading(server, move |server| {
        let (mut rows, _) = records(&server.manager.store, &project)?;
        rows.retain(|r| r.name == name);
        let verdict = match (seeds, &base[..], &candidate[..]) {
            (Some(n), ..) => bench::assess_seeds(&rows, &base, &candidate, &[], n)?,
            (None, [base], [candidate]) => bench::assess(&rows, base, candidate, &[])?,
            _ => return Err(Refusal::bad("repeated measurements need min_seeds")),
        };
        Ok(json!(verdict))
    })
    .await
}
