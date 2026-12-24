//! `oms on`, `attach` and `machines`: work on the user's other computers.
use crate::Command;
use oms_core::{
    config::{Config, Paths},
    machines::{self, Last, Net, State, View},
    remote::{self, Asked, Event, Progress, Record, facts},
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
            data,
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
                data: data.as_deref(),
            };
            let record = remote::start(&store, &cfg, &asked, &mut tell).await?;
            if let Some(slurm) = &record.slurm {
                let job = slurm.job.as_deref().unwrap_or("?");
                say!(
                    "submitted to {machine} as job {job}; `oms attach {}` waits for its end",
                    record.id
                );
                return Ok(ExitCode::SUCCESS);
            }
            record
        }
        Command::Attach { id, get, .. } if !get.is_empty() => {
            let got = remote::fetch(&store, &cfg, &id, &get, &mut tell).await?;
            if json {
                let mut all = serde_json::json!(got.manifest);
                all["path"] = serde_json::json!(got.directory);
                say!("{all:#}");
            } else {
                say!("{}", got.directory.display());
            }
            return Ok(match got.missing {
                None => ExitCode::SUCCESS,
                Some(missing) => {
                    eprintln!("[{missing}]");
                    ExitCode::FAILURE
                }
            });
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
        Command::Machines {
            name: Some(name),
            refresh,
            ..
        } => return look(&store, &cfg, &name, refresh, json).await,
        Command::Machines { discover: true, .. } => return discover(&store, &cfg, json).await,
        other => {
            if matches!(other, Command::Machines { refresh: true, .. }) {
                refresh_all(&store, &cfg).await;
            }
            let project = workspace::project(&cwd).await.map(|(name, _)| name);
            list(&store, &cfg, project.as_deref(), json).await;
            return Ok(ExitCode::SUCCESS);
        }
    };
    let Record { id, machine, .. } = &record;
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
            let after = record.secs();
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
    let stayed = match record.left_out {
        0 => String::new(),
        1 => " (1 file or submodule stayed here)".into(),
        n => format!(" ({n} files or submodules stayed here)"),
    };
    let again = record.again_of.as_ref();
    let again = again.map_or(String::new(), |id| format!(", again of {id}"));
    let data = record.dataset.as_ref();
    let data = data.map_or(String::new(), |d| format!(", with {d}"));
    format!(
        "{id} on {machine} ({}): {code}{stayed}{data}{again}, in {}",
        computer.as_deref().unwrap_or("?"),
        directory.as_deref().unwrap_or("?")
    )
}

/// One machine as it is, or as it was when it last answered.
async fn look(
    store: &Store,
    cfg: &Config,
    name: &str,
    refresh: bool,
    json: bool,
) -> Result<ExitCode> {
    let machine = machines::allowed(cfg, name, false)?;
    // Someone waits for it: a failure a moment ago does not keep it from trying.
    let failed = facts::kept(store, name, machine).is_some_and(|k| k.error.is_some());
    let reading = facts::probe(store, name, machine, refresh || failed).await?;
    let Some(facts) = reading.value else {
        return Err(reading
            .error
            .unwrap_or_else(|| Failure::invalid("no answer")));
    };
    let age = (oms_core::now() - reading.observed_at).max(0);
    let lines = facts.lines(age, machine.scheduler.is_some());
    if json {
        say!(
            "{:#}",
            serde_json::json!({
                "name": name,
                "host": machine.host(name),
                "source": "ssh",
                "observed_at": reading.observed_at,
                "fresh": facts::fresh(age),
                "error": reading.error,
                "facts": facts,
                "description": lines,
            })
        );
    } else {
        if let Some(e) = &reading.error {
            say!("{name} does not answer now: {}", e.message);
        }
        say!("{name}, {}: {}", facts::ago(age), lines.join("\n  "));
    }
    Ok(match reading.error {
        None => ExitCode::SUCCESS,
        Some(_) => ExitCode::FAILURE,
    })
}

/// Asks every machine that may be used, at once: one that does not answer holds up
/// no other, and its trouble is shown in the list.
async fn refresh_all(store: &Store, cfg: &Config) {
    let _ = machines::network(store, true).await;
    let usable = |(name, _): &(&String, _)| machines::allowed(cfg, name, false).is_ok();
    let looks = cfg.machines.iter().filter(usable);
    let looks = looks.map(async |(name, machine)| {
        let look = facts::probe(store, name, machine, true).await;
        if let Some(e) = look.map_or_else(Some, |r| r.error) {
            eprintln!("[{name}: {}]", e.message);
        }
    });
    oms_core::runs::together(looks).await;
}

async fn discover(store: &Store, cfg: &Config, json: bool) -> Result<ExitCode> {
    let heard = machines::network(store, true).await?;
    let net = heard.net.unwrap_or_default();
    let devices = machines::discovered(store, cfg, &net).await;
    if json {
        say!(
            "{:#}",
            serde_json::json!({
                "source": "tailscale status --json",
                "observed_at": heard.at,
                "error": heard.error,
                "backend": net.backend,
                "devices": devices,
                "others": net.others,
            })
        );
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(e) = &heard.error {
        say!("Tailscale does not answer: {e}");
        if let Some(at) = heard.at {
            say!("what it said {}:", facts::ago(oms_core::now() - at));
        }
    } else if net.backend != "Running" {
        say!("Tailscale is not connected: {}", net.backend);
    }
    let wide = devices
        .iter()
        .map(|d| d.name.chars().count())
        .max()
        .unwrap_or(0);
    for found in &devices {
        let d = found.device;
        let mut out = vec![match (d.local, d.online, &d.last_seen) {
            (true, ..) => "this computer".into(),
            (_, Some(true), _) => "online".into(),
            (_, Some(false), Some(since)) => format!("last seen {since}"),
            (_, Some(false), None) => "offline".into(),
            _ => "unknown".into(),
        }];
        out.push(d.os.clone().unwrap_or("system unknown".into()));
        out.extend(d.foreign.then(|| "shared by someone else".into()));
        out.push(match (found.machine, found.looks_like) {
            (Some(name), _) => format!("machine {name}"),
            (None, Some(name)) => {
                format!("has the ssh address of machine {name}, whose tailscale is not set")
            }
            _ => "not registered".into(),
        });
        out.extend(d.id.as_ref().map(|id| format!("id {id}")));
        say!("{:<wide$}  {}", found.name, out.join("; "));
    }
    if net.others > 0 {
        say!(
            "{} more belong to people you share a device with",
            net.others
        );
    }
    if devices.iter().any(|d| d.machine.is_none()) {
        say!(
            "To use one, let `ssh` reach it, then add [machines.NAME] with tailscale = \"ID\" to the configuration."
        );
    }
    Ok(ExitCode::SUCCESS)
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
        Net::Replaced { id } => Some(format!(
            "its Tailscale name belongs to another device now ({id}); set tailscale to that if you mean it"
        )),
        Net::Unavailable => Some("Tailscale does not answer or is not connected".into()),
        Net::Unknown => Some("unknown to Tailscale".into()),
        Net::NotConfigured => None,
    });
    if m.scheduler.is_some() {
        out.push("Slurm".into());
    }
    if !m.uses.is_empty() {
        out.push(format!("for {}", m.uses.join(", ")));
    }
    if let (Some(what), Some(at)) = (&m.hardware, m.looked_at) {
        out.push(format!("{what} ({})", facts::ago(oms_core::now() - at)));
    }
    out.extend(m.notes.clone());
    out.join("; ")
}
