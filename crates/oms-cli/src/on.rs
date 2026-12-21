//! `oms-v2 on`, `attach` and `machines`: work on the user's other computers.
use crate::Command;
use oms_core::{
    config::{Config, Paths},
    machines::{self, Last, Net, State, View},
    remote::{self, Asked, Event, Link, Progress, Record},
    scrub,
    store::Store,
    types::{Failure, Result},
    workspace,
};
use std::{collections::BTreeSet, io::Write, process::ExitCode};

pub async fn run(command: Command, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let cfg = Config::load(&paths)?;
    let store = Store::open(&paths.state)?;
    let cwd = std::env::current_dir()?;
    let mut shown = String::new();
    let mut tell = |event: Event| match event {
        Event::About(record) => {
            let text = whereabouts(record);
            if text != shown {
                eprintln!("[{text}]");
                shown = text;
            }
        }
        // A reader that has gone away, as with `| head`, ends nothing there.
        Event::Output(bytes) => {
            let mut out = std::io::stdout();
            let _ = out.write_all(bytes).and_then(|()| out.flush());
        }
        Event::Note(text) => eprintln!("[{text}]"),
    };
    let record = match command {
        Command::On {
            machine,
            within,
            submit,
            again,
            command,
        } => {
            let line = match &command[..] {
                // `sbatch` gets words, never a line that could hold another command.
                [line] if !submit => line.clone(),
                words => words
                    .iter()
                    .map(|w| remote::sh(w))
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let asked = Asked {
                cwd: &cwd,
                machine: &machine,
                command: &line,
                within: within.as_deref(),
                submit,
                again,
            };
            let record = remote::start(&store, &cfg, &asked, &mut tell).await?;
            if let Some(slurm) = &record.slurm {
                let job = slurm.job.as_deref().unwrap_or("?");
                say!(
                    "submitted to {machine} as job {job}; `oms-v2 attach {}` waits for its end",
                    record.id
                );
                return Ok(ExitCode::SUCCESS);
            }
            record
        }
        Command::Attach { id, get, .. } if !get.is_empty() => {
            let to = remote::fetch(&store, &cfg, &id, &get).await?;
            say!("{}", to.display());
            return Ok(ExitCode::SUCCESS);
        }
        Command::Attach {
            id, forget: true, ..
        } => {
            remote::forget(&store, &id)?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Attach { id, stop: true, .. } => remote::stop(&store, &cfg, &id).await?,
        Command::Attach { id, every, .. } => {
            remote::attach(&store, &cfg, &id, every.max(1), &mut tell).await?
        }
        Command::Machines { name: Some(name) } => {
            let machine = machines::allowed(&cfg, &name, false)?;
            let lines = Link::new(&store, &name, machine).describe().await?;
            if json {
                say!(
                    "{:#}",
                    serde_json::json!({"name": name, "description": lines})
                );
            } else {
                say!("{name}: {}", lines.join("\n  "));
            }
            return Ok(ExitCode::SUCCESS);
        }
        _ => {
            let project = workspace::project(&cwd).await.map(|(name, _)| name);
            list(&store, &cfg, project.as_deref(), json).await;
            return Ok(ExitCode::SUCCESS);
        }
    };
    let Record { id, machine, .. } = &record;
    let after = oms_core::now() - record.started_at;
    if let Some(slurm) = &record.slurm {
        let job = slurm.job.as_deref().unwrap_or("?");
        say!("[{id}: job {job} on {machine}: {}]", slurm.state);
        return Ok(match record.progress {
            Progress::Ended(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            Progress::Running => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        });
    }
    match record.progress {
        Progress::Ended(code) => {
            eprintln!("[{id} on {machine} ended after {after}s with exit code {code}]");
            Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
        }
        _ => Err(Failure::invalid(format!(
            "{id} on {machine} is gone and left no exit code; that machine may have started anew"
        ))),
    }
}

/// Which code runs where, so that nobody takes a result for that of another state.
fn whereabouts(record: &Record) -> String {
    let Record {
        id,
        machine,
        directory,
        computer,
        ..
    } = record;
    let short = |commit: &str| scrub::head(commit, 10).to_string();
    let files = |n: usize| format!("{n} changed file{}", if n == 1 { "" } else { "s" });
    let code = match (&record.commit, &record.head) {
        (None, _) => "no git repository there".into(),
        (Some(there), None) => match record.changed_there {
            0 => format!("commit {} as it is there", short(there)),
            n => format!("commit {} with {} there", short(there), files(n)),
        },
        (Some(_), Some(head)) => match record.changed {
            0 => format!("commit {}", short(head)),
            n => format!("commit {} with your {}", short(head), files(n)),
        },
    };
    format!(
        "{id} on {machine} ({}): {code}, in {}",
        computer.as_deref().unwrap_or("?"),
        directory.as_deref().unwrap_or("?")
    )
}

async fn list(store: &Store, cfg: &Config, project: Option<&str>, json: bool) {
    let records = remote::records(store);
    let started: BTreeSet<_> = records.iter().map(|r| r.machine.clone()).collect();
    let all = machines::list(store, cfg, project, &started).await;
    let live: Vec<_> = records.iter().filter(|r| r.live()).collect();
    if json {
        say!(
            "{:#}",
            serde_json::json!({"machines": all, "running": live})
        );
        return;
    }
    if all.is_empty() {
        say!("no machines; add [machines.NAME] to the configuration");
    }
    let wide = all.iter().map(|m| m.name.len()).max().unwrap_or(0);
    for m in &all {
        say!("{:<wide$}  {}", m.name, line(m));
    }
    for r in live {
        let ago = (oms_core::now() - r.seen_at) / 60;
        let state = r.slurm.as_ref().map_or("ran", |s| &s.state);
        say!(
            "{} on {}: {state} {ago} min ago: {}",
            r.id,
            r.machine,
            scrub::head(r.command.lines().next().unwrap_or_default(), 80)
        );
    }
}

fn line(m: &View) -> String {
    let mut out = vec![match (&m.state, &m.last) {
        (State::Available, Some(Last { at, .. })) => {
            format!("worked {} min ago", (oms_core::now() - at) / 60)
        }
        (State::Registered, _) => "not tried yet".into(),
        (State::Disabled, _) => "switched off".into(),
        (State::Expired, _) => format!("over since {}", m.until.as_deref().unwrap_or("?")),
        (State::Archived, _) => "no longer in the configuration".into(),
        (State::LoginRequired, _) => "login needed".into(),
        (State::Offline, _) => "offline".into(),
        (State::Unreachable, _) => "not reachable".into(),
        (State::Available | State::Unknown, _) => "unknown".into(),
    }];
    let trouble = !matches!(m.state, State::Available | State::Disabled | State::Expired);
    if let Some(why) = m
        .last
        .as_ref()
        .and_then(|l| l.detail.as_ref())
        .filter(|_| trouble)
    {
        out[0] += &format!(" ({why})");
    }
    out.extend(match &m.network {
        Net::Local => Some("this computer".into()),
        Net::Online => Some("online in Tailscale".into()),
        Net::Offline { since } => Some(format!("last in Tailscale {since}")),
        Net::Unavailable => Some("Tailscale does not answer".into()),
        Net::Unknown => Some("unknown to Tailscale".into()),
        Net::NotConfigured => None,
    });
    if m.scheduler.is_some() {
        out.push("Slurm".into());
    }
    if !m.uses.is_empty() {
        out.push(format!("for {}", m.uses.join(", ")));
    }
    out.extend(m.notes.clone());
    out.join("; ")
}
