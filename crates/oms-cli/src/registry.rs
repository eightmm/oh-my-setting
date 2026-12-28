//! `oms projects list` and what the user says about a project.
use crate::{narrow, session};
use clap::{Args, Subcommand};
use oms_core::{
    projects::{
        DAY, ago,
        registry::{Change, Presence, Row, board, change, discover},
    },
    store::Store,
    types::Result,
};
use serde_json::json;
use std::path::PathBuf;

#[derive(Args)]
pub struct Which {
    /// Its id, its directory (starting with `/`, `.` or `~`) or its name.
    which: String,
}

#[derive(Subcommand)]
pub enum Verb {
    /// Every project OMS has worked in, also those that rested for more than a week.
    List {
        /// Also archived ones and those whose directory is gone.
        #[arg(long)]
        all: bool,
        /// Only those certainly not used for this many days, 30 without a number.
        #[arg(long, value_name = "DAYS", num_args = 0..=1, default_missing_value = "30",
              value_parser = clap::value_parser!(u16).range(1..))]
        unused: Option<u16>,
    },
    /// Give a project a name of your own; without NAME it goes by its directory again.
    Name {
        #[command(flatten)]
        project: Which,
        name: Option<String>,
    },
    /// List a project first.
    Pin(Which),
    /// List it by its use again.
    Unpin(Which),
    /// Leave a project out of the list. Nothing is deleted, and it goes on as before.
    Archive(Which),
    /// List it again.
    Unarchive(Which),
    /// Say where a project is after its directory moved. Its id and its runs stay with it.
    Relink {
        #[command(flatten)]
        project: Which,
        directory: PathBuf,
    },
}

pub fn run(store: &Store, verb: Verb, json: bool) -> Result<()> {
    let (cwd, now) = (std::env::current_dir()?, oms_core::now());
    let (which, what) = match verb {
        Verb::List { all, unused } => return list(store, &cwd, all, unused, json),
        Verb::Name { project, name } => (project, Change::Name(name)),
        Verb::Pin(which) => (which, Change::Pin(true)),
        Verb::Unpin(which) => (which, Change::Pin(false)),
        Verb::Archive(which) => (which, Change::Archive(true)),
        Verb::Unarchive(which) => (which, Change::Archive(false)),
        Verb::Relink { project, directory } => (project, Change::Move(directory)),
    };
    let (project, notes) = change(store, &session::sessions(), &which.which, &cwd, what, now)?;
    if json {
        say!("{}", json!({"project": project, "notes": notes}));
        return Ok(());
    }
    let mut line = format!("{}  {}", project.id, project.shown().escape_debug());
    for (yes, word) in [(project.pinned, "pinned"), (project.archived, "archived")] {
        line += if yes { "  " } else { "" };
        line += if yes { word } else { "" };
    }
    say!("{line}");
    if let Some(root) = &project.root {
        say!("    {}", root.to_string_lossy().escape_debug());
    }
    notes.iter().for_each(|n| say!("  {}", n.escape_debug()));
    Ok(())
}

fn list(
    store: &Store,
    cwd: &std::path::Path,
    all: bool,
    unused: Option<u16>,
    json: bool,
) -> Result<()> {
    let (sessions, now) = (session::sessions(), oms_core::now());
    let registry = discover(store, &sessions, now)?;
    let mut rows = board(store, &registry, &cwd.to_string_lossy(), sessions, now);
    // Old, by what is known; pruned records may have said otherwise.
    let mut unsure = 0;
    if let Some(days) = unused {
        let since = now - i64::from(days) * DAY;
        rows.retain(|r| {
            let old = r.waiting == 0 && r.used_at.is_some_and(|at| at <= since);
            let sure = r.last_possible_use <= Some(since);
            unsure += usize::from(old && !sure);
            old && sure
        });
    }
    let gone = |r: &Row| r.presence == Presence::Gone && r.waiting == 0;
    let (archived, waiting) = rows
        .iter()
        .filter(|r| r.archived)
        .fold((0, 0), |(n, w), r| (n + 1, w + usize::from(r.waiting > 0)));
    let lost = rows.iter().filter(|r| !r.archived && gone(r)).count();
    rows.retain(|r| all || !(r.archived || gone(r)));
    if json {
        say!("{}", json!(rows));
        return Ok(());
    }
    let small = narrow::width();
    for r in &rows {
        let head = format!("{}  {}  {}", r.id, r.name.escape_debug(), state(r, now));
        let root = r.root.as_ref().map(|p| p.to_string_lossy());
        let root = root.as_deref().unwrap_or("not seen here").escape_debug();
        match small {
            Some(width) => {
                say!("{}", narrow::cut(&head, width));
                let root = narrow::cut_start(&root.to_string(), width.saturating_sub(4));
                say!("    {root}");
            }
            None => say!("{head}\n    {root}"),
        }
    }
    if rows.is_empty() {
        say!("no project to list");
    }
    if !all && archived > 0 {
        let waits = match waiting {
            0 => String::new(),
            n => format!(", {n} of them with something that waits for you"),
        };
        say!("{archived} archived{waits} (--all shows them)");
    }
    if !all && lost > 0 {
        say!("{lost} whose directory is gone (--all shows them; relink one that moved)");
    }
    if unsure > 0 {
        say!("{unsure} more may have been used since: records of older runs were removed");
    }
    if registry.unanswered() > 0 {
        say!(
            "{} more could not be looked at: the disk gives no answer",
            registry.unanswered()
        );
    }
    if registry.left_out() > 0 {
        say!(
            "{} more found, and there is no room for them",
            registry.left_out()
        );
    }
    Ok(())
}

/// How a project stands, in one line.
fn state(r: &Row, now: i64) -> String {
    let mut parts = Vec::new();
    let mut say = |yes: bool, text: &str| parts.extend(yes.then(|| text.to_string()));
    say(r.pinned, "pinned");
    say(r.archived, "archived");
    match r.presence {
        Presence::Here => say(r.replaced, "another project is there now"),
        Presence::Gone => say(true, "gone"),
        Presence::Unreachable => say(true, "unreachable"),
        Presence::Unknown => say(r.root.is_some(), "not known whether it is there"),
    }
    let recent = r.now.as_ref();
    if r.waiting > recent.map_or(0, |p| p.counts.patches + p.goals.paused) {
        say(true, &format!("{} to decide", r.waiting));
    }
    if let Some(p) = recent.filter(|p| p.summary != "quiet") {
        say(true, &p.summary);
    }
    say(
        true,
        &match r.used_at {
            None => "use unknown".into(),
            Some(at) if r.last_possible_use > Some(at) && now - at > DAY => {
                format!("used {} ago or later", ago(now - at))
            }
            Some(at) => format!("used {} ago", ago(now - at)),
        },
    );
    parts.join(" · ")
}
