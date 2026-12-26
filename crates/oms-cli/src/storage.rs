//! `oms storage` and `oms cleanup`: the copies of projects on the user's machines.
use oms_core::{
    config::{Config, Paths},
    projects::ago,
    remote::{
        self, Collected,
        storage::{self, Asked, Copy, Place, Stage},
    },
    scrub,
    store::Store,
    types::Result,
};
use std::process::ExitCode;

pub async fn run(asked: Asked<'_>, plan: bool, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let cfg = Config::load(&paths)?;
    let store = Store::open(&paths.state)?;
    let places = storage::survey(&store, &cfg, &asked, &mut |text| eprintln!("[{text}]")).await?;
    let fetched = remote::kept(&store);
    if json {
        say!(
            "{:#}",
            serde_json::json!({ "machines": places, "fetched": fetched })
        );
        return Ok(ExitCode::SUCCESS);
    }
    if places.is_empty() {
        say!("no machines; add [machines.NAME] to the configuration");
    }
    let now = oms_core::now();
    let (mut free, mut gone, mut sized, mut unsized_) = (0, 0u64, 0u64, 0);
    for place in &places {
        let Place {
            machine, problem, ..
        } = place;
        match problem {
            Some(why) if place.copies.is_empty() => {
                say!("{machine}: not reached, so nothing there is known ({why})");
                continue;
            }
            Some(why) => say!("{machine}: the connection broke ({why}); what it said before:"),
            None => say!("{machine}: {}", count(place.copies.len(), "copy", "copies")),
        }
        for copy in &place.copies {
            if !plan {
                shown(copy, now);
                continue;
            }
            let size = copy
                .size_kb
                .map_or(String::new(), |kb| format!(", {}", mb(kb)));
            let what = format!("{}  {}{size}", copy.project, copy.path);
            match (&copy.keep, copy.removed) {
                (_, true) => say!("  removed  {what}"),
                (Some(why), _) => say!("  keeps    {what}: {why}"),
                (None, _) => say!("  may go   {what}"),
            }
            if copy.removed || copy.keep.is_none() {
                free += 1;
                match copy.size_kb {
                    Some(kb) => sized += kb,
                    None => unsized_ += 1,
                }
            }
            gone += u64::from(copy.removed);
        }
    }
    if plan {
        let size = match (sized, unsized_) {
            (0, 0) => String::new(),
            (0, _) if unsized_ > 0 && asked.remove => String::new(),
            (0, _) if unsized_ > 0 => "; --size measures them".into(),
            (kb, 0) => format!(", {}", mb(kb)),
            (kb, n) => format!(", {} and {n} not measured", mb(kb)),
        };
        if asked.remove {
            say!("removed {}{size}", count(gone as usize, "copy", "copies"));
        } else if free > 0 {
            say!(
                "{} may go{size}; `oms cleanup --yes` removes them",
                count(free, "copy", "copies")
            );
        } else {
            say!("nothing may go");
        }
    } else if fetched.files > 0 {
        let files = count(fetched.files, "fetched file", "fetched files");
        say!("here: {files}, {}", mb(fetched.bytes / 1024));
        for (project, space) in fetched.projects {
            say!(
                "  {project}: {} used, {} left for automatic collection",
                mb(space.bytes / 1024),
                mb(space.remaining / 1024)
            );
            if space.largest_bytes > 0 {
                say!(
                    "    largest directory: {} ({})",
                    space.largest.display(),
                    mb(space.largest_bytes / 1024)
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn shown(copy: &Copy, now: i64) {
    say!("  {}  {}", copy.project, copy.path);
    if !copy.made_by_oms {
        say!("    not made by OMS");
        return;
    }
    let mut facts = vec![match &copy.commit {
        Some(c) => format!("commit {}", scrub::head(c, 10)),
        None => "no commit".into(),
    }];
    facts.extend(copy.created.map(|t| format!("made {} ago", ago(now - t))));
    facts.extend(
        copy.last_used
            .map(|t| format!("last used {} ago", ago(now - t))),
    );
    facts.push(match copy.differs {
        None => "nobody could tell whether files differ".into(),
        Some(0) => "files as in the commit".into(),
        Some(n) => format!("{} or new", count(n, "file differs", "files differ")),
    });
    facts.extend(copy.ignored.filter(|n| *n > 0).map(|n| {
        let what = count(
            n,
            "ignored file or directory",
            "ignored files or directories",
        );
        format!("{what} (caches or results)")
    }));
    facts.extend(copy.size_kb.map(mb));
    say!("    {}", facts.join(", "));
    for run in &copy.runs {
        let stage = match run.stage {
            Stage::Running => "running",
            Stage::Pending => "pending",
            Stage::Read => "ended, output read",
            // Of named results it only says that not all is here.
            Stage::Unread if run.results.is_some() => "ended",
            Stage::Unread => "ended, output not read yet",
            Stage::Unknown => "unknown",
        };
        let ended = matches!(run.stage, Stage::Read | Stage::Unread);
        let results = match run.results.filter(|_| ended) {
            None => "",
            Some(Collected::None) => ", results not fetched yet",
            Some(Collected::Partial) => ", results fetched in part",
            Some(Collected::Complete) => ", results fetched",
        };
        let command = run.command.as_deref().unwrap_or("not started from here");
        let command = scrub::head(command.lines().next().unwrap_or_default(), 60);
        say!("    {}: {stage}{results}: {command}", run.id);
    }
}

fn mb(kb: u64) -> String {
    format!("{:.1} MB", kb as f64 / 1024.0)
}

fn count(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}
