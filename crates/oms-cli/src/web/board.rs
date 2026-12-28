//! Stand-in for the project registry of the core, which another branch brings: the same
//! names and signatures over `projects::overview`, with ids made of the path. Everything
//! that must hold for longer than a path does (moves, archives, pins) is not here.
use oms_core::{
    projects::{self, Project, Session},
    store::Store,
    types::{Failure, Instruction, Result, RunRecord},
};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    Here,
    Gone,
    Unknown,
}

pub struct Entry {
    pub id: String,
    pub root: PathBuf,
}

pub struct Registry(Vec<Entry>);

#[derive(Serialize)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub root: Option<String>,
    pub presence: Presence,
    pub replaced: bool,
    pub pinned: bool,
    pub archived: bool,
    pub first_at: i64,
    pub used_at: Option<i64>,
    pub last_possible_use: Option<i64>,
    pub linked: usize,
    pub waiting: u32,
    pub now: Option<Project>,
}

#[derive(Serialize)]
pub struct Waiting {
    pub project_id: String,
    pub project: String,
    pub kind: &'static str,
    pub run: Option<String>,
    pub next: String,
    pub at: i64,
    pub line: String,
}

fn id(root: &str) -> String {
    format!("p{}", &Instruction::digest(root)[..8])
}

pub fn load(store: &Store) -> Result<Registry> {
    discover(store, &[], oms_core::now())
}

pub fn discover(store: &Store, sessions: &[Session], now: i64) -> Result<Registry> {
    let all = projects::overview(store, "", sessions.to_vec(), now);
    let entry = |p: Project| Entry {
        id: id(&p.root),
        root: p.root.into(),
    };
    Ok(Registry(all.into_iter().map(entry).collect()))
}

pub fn board(store: &Store, _: &Registry, cwd: &str, sessions: Vec<Session>, now: i64) -> Vec<Row> {
    let row = |p: Project| {
        let root = PathBuf::from(&p.root);
        Row {
            id: id(&p.root),
            name: p.name.clone(),
            presence: match (root.is_absolute(), root.is_dir()) {
                (false, _) => Presence::Unknown,
                (_, true) => Presence::Here,
                (_, false) => Presence::Gone,
            },
            root: root.is_absolute().then(|| p.root.clone()),
            replaced: false,
            pinned: false,
            archived: false,
            first_at: now,
            used_at: None,
            last_possible_use: None,
            linked: 0,
            waiting: p.counts.patches + p.goals.paused,
            now: Some(p),
        }
    };
    let all = projects::overview(store, cwd, sessions, now);
    all.into_iter().map(row).collect()
}

pub fn inbox(store: &Store, _: &Registry, now: i64) -> (Vec<Waiting>, usize) {
    let mut all = Vec::new();
    for project in projects::overview(store, "", Vec::new(), now) {
        for action in project.actions {
            let kind = match action.next {
                "inspect failed verification" => "verification_failed",
                "review patch" => "patch_review",
                "check usage reset" => "usage_reset",
                _ if action.priority == 2 => "agent_failed",
                _ => continue,
            };
            all.push(Waiting {
                project_id: id(&project.root),
                project: project.name.clone(),
                kind,
                run: Some(action.id),
                next: action.next.into(),
                at: action.at,
                line: action.line,
            });
        }
    }
    let total = all.len();
    (all, total)
}

pub fn runs(
    store: &Store,
    registry: &Registry,
    id: &str,
    before: Option<(i64, String)>,
    limit: usize,
) -> Result<Vec<RunRecord>> {
    let entry = registry.0.iter().find(|e| e.id == id);
    let entry = entry.ok_or_else(|| Failure::invalid(format!("unknown project `{id}`")))?;
    let mut all = store.list()?;
    projects::keep(&entry.root.to_string_lossy(), &mut all);
    if let Some((at, id)) = before {
        all.retain(|r| (r.created_at, r.id.as_str()) < (at, id.as_str()));
    }
    all.truncate(limit);
    Ok(all)
}

/// The project of a run.
pub fn project(registry: &Registry, run: &RunRecord) -> Option<String> {
    let holds = |e: &&Entry| {
        let mut one = vec![run.clone()];
        projects::keep(&e.root.to_string_lossy(), &mut one);
        !one.is_empty()
    };
    registry.0.iter().find(holds).map(|e| e.id.clone())
}
