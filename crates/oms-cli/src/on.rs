//! `oms on`, `attach` and `machines`: work on the user's other computers.
use crate::Command;
use oms_core::{
    config::{Config, Paths, Project, Tailscale},
    machines,
    remote::{self, Asked, Event, Progress, Record, facts},
    scrub,
    store::Store,
    types::{Failure, FailureKind, Result},
    workspace,
};
use std::{collections::BTreeSet, io::Write, path::Path, process::ExitCode};

pub async fn run(command: Command, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let cfg = Config::load(&paths)?;
    let store = Store::open(&paths.state)?;
    let cwd = std::env::current_dir()?;
    let json_submit = json && matches!(command, Command::On { submit: true, .. });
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
            request_id,
            within,
            submit,
            optional_step,
            after,
            retry_failed,
            resume_from,
            require,
            again,
            data,
            command,
        } => {
            let line = match &command[..] {
                // `sbatch` gets words, never a line that could hold another command.
                [word] if submit => remote::sh(word),
                words => remote::line(words),
            };
            let asked = Asked {
                request_id: request_id.as_deref(),
                cwd: &cwd,
                machine: &machine,
                command: &line,
                within: within.as_deref(),
                submit,
                optional_steps: &optional_step,
                after: after.as_deref(),
                retry_failed: retry_failed.as_deref(),
                resume_from: resume_from.as_deref(),
                requirements: &require,
                again,
                data: data.as_deref(),
            };
            let record = remote::start(&store, &cfg, &asked, &mut tell).await?;
            if let Some(slurm) = &record.slurm
                && record.progress == Progress::Running
                && !slurm.held
            {
                let job = slurm
                    .job
                    .as_deref()
                    .ok_or_else(|| Failure::invalid("submission not confirmed"))?;
                if !json_submit {
                    let status = if request_id.is_some() {
                        format!("job {job} on {machine}")
                    } else {
                        format!("submitted to {machine} as job {job}")
                    };
                    let id = &record.id;
                    if remote::tells(&store, id) {
                        say!(
                            "{status}; this Pi session is told of its end while it is open, or \
                             once it is opened again; `oms attach {id}` shows its output"
                        );
                    } else {
                        say!("{status}; `oms attach {id}` waits for its end");
                    }
                    return Ok(ExitCode::SUCCESS);
                }
            } else if record.live() {
                return Err(Failure::invalid(format!(
                    "{} has no confirmed outcome yet; use oms attach {}",
                    record.id, record.id
                )));
            }
            record
        }
        Command::Attach { id, get, .. } if !get.is_empty() => {
            let got = remote::fetch(&store, &cfg, &id, &get, &mut tell).await?;
            if json {
                let mut all = serde_json::json!(got.manifest);
                all["path"] = serde_json::json!(got.directory);
                // Kept for later: how often OMS tried by itself, and what the run's record says.
                if let Some(all) = all.as_object_mut() {
                    all.remove("tries");
                    all.remove("provenance");
                }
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
            remote::attach(&store, &cfg, &id, every, &mut tell).await?
        }
        Command::Machines {
            name: Some(name),
            refresh,
            ..
        } => return look(&store, &cfg, &cwd, &name, refresh, json).await,
        Command::Machines {
            ping: Some(device), ..
        } => return ping(&cfg.network.tailscale, &device, json).await,
        Command::Machines { discover: true, .. } => return discover(&store, &cfg, json).await,
        Command::Machines {
            inventory: true, ..
        } => return inventory(&store, &cfg, json).await,
        other => {
            if matches!(other, Command::Machines { refresh: true, .. }) {
                refresh_all(&store, &cfg).await;
            }
            list(&store, &cfg, &cwd, json).await;
            return Ok(ExitCode::SUCCESS);
        }
    };
    let Record { id, machine, .. } = &record;
    let why = record.why.as_ref().map(|why| format!(": {why}"));
    let never = format!("{id} on {machine} never started{}", why.unwrap_or_default());
    if let Some(slurm) = &record.slurm {
        if json_submit {
            // A replay may already be terminal. The receipt has the same shape either way.
            say!(
                "{}",
                serde_json::json!({
                    "id": id, "machine": machine, "job": slurm.job, "state": slurm.state,
                    "commit": record.commit, "tree": record.tree,
                    // Whether this session hears of the end by itself, so that nobody waits for it.
                    "told": remote::tells(&store, id),
                })
            );
        } else if record.progress == Progress::Never {
            say!("[{never}]");
        } else {
            let job = slurm.job.as_deref().unwrap_or("?");
            say!("[{id}: job {job} on {machine}: {}]", slurm.state);
        }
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
        Progress::Never => Err(Failure::new(FailureKind::CommandFailed, never)),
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
    cwd: &Path,
    name: &str,
    refresh: bool,
    json: bool,
) -> Result<ExitCode> {
    let machine = machines::allowed(cfg, name, Project::load(cwd)?.bars(name))?;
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
    let _ = machines::network(store, &cfg.network.tailscale, true).await;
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

async fn ping(tailscale: &Tailscale, device: &str, json: bool) -> Result<ExitCode> {
    let seen = machines::ping(tailscale, device).await?;
    if json {
        let mut all = serde_json::json!(seen);
        all["source"] = "tailscale ping".into();
        say!("{all:#}");
    } else {
        let told = match seen.result {
            machines::Reply::Pong => {
                let path = match seen.path {
                    machines::Route::Direct => "directly",
                    machines::Route::Derp => "over a DERP relay",
                    machines::Route::Unknown => "over an unknown path",
                };
                let ms = seen.latency_ms.map(|ms| format!(" in {ms} ms"));
                format!("answers {path}{}", ms.unwrap_or_default())
            }
            machines::Reply::Timeout => "did not answer in time".into(),
            machines::Reply::Error => "could not be pinged: `tailscale ping` failed".into(),
        };
        let online = match seen.online {
            Some(true) => "online",
            Some(false) => "offline",
            None => "unknown",
        };
        say!("{} {told} (Tailscale lists it as {online})", seen.device);
    }
    Ok(match seen.result {
        machines::Reply::Pong => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    })
}

async fn discover(store: &Store, cfg: &Config, json: bool) -> Result<ExitCode> {
    let heard = machines::network(store, &cfg.network.tailscale, true).await?;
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
                "health": net.health,
            })
        );
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(e) = &heard.error {
        say!("{}", machines::silent(e));
        if let Some(at) = heard.at {
            say!("what it said {}:", facts::ago(oms_core::now() - at));
        }
    } else if let Err(why) = net.connected() {
        say!("{why}");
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
    if devices
        .iter()
        .any(|d| !d.device.local && !d.device.foreign && d.machine.is_none())
    {
        say!(
            "`oms machines --inventory` previews disabled entries for eligible devices of your own."
        );
    }
    Ok(ExitCode::SUCCESS)
}

async fn inventory(store: &Store, cfg: &Config, json: bool) -> Result<ExitCode> {
    let toml = machines::inventory(store, cfg).await?;
    if json {
        say!("{:#}", serde_json::json!({ "toml": toml }));
    } else {
        say!("{toml}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Earlier runs that a list shows.
const EARLIER: usize = 10;

async fn list(store: &Store, cfg: &Config, cwd: &Path, json: bool) {
    let here = workspace::project_roots(cwd).await;
    let place = here
        .as_ref()
        .map(|(name, objects, _)| remote::place(name, objects));
    let project = here.as_ref().map(|(name, _, _)| name.as_str());
    let records = remote::records(store);
    let started: BTreeSet<_> = records.iter().map(|r| r.machine.clone()).collect();
    let all = machines::list(store, cfg, project, &started, cwd).await;
    let own = |r: &Record| Some(&r.place) == place.as_ref();
    let (live, ended): (Vec<_>, Vec<_>) = records.iter().partition(|r| r.live());
    let ended: Vec<_> = ended.into_iter().filter(|r| own(r)).collect();
    let (running, more) = (live.len(), ended.len().saturating_sub(EARLIER));
    let rows = live.into_iter().chain(ended.into_iter().take(EARLIER));
    let mut rows: Vec<_> = rows.map(|r| machines::row(store, r, &all)).collect();
    // Whether it is of the files that are here now.
    let clean = |r: &&Record| own(r) && r.changed_there == 0;
    let commits = rows.iter().map(|r| r.record).filter(clean);
    let commits: Vec<_> = commits.filter_map(|r| r.commit.as_deref()).collect();
    let same = match &here {
        Some((_, _, Some(root))) => remote::matching(root, store, &commits).await,
        _ => BTreeSet::new(),
    };
    for row in rows.iter_mut().filter(|r| clean(&r.record)) {
        if row
            .record
            .commit
            .as_deref()
            .is_some_and(|c| same.contains(c))
        {
            row.line += "  (the files here now)";
        }
    }
    let (live, ended) = rows.split_at(running);
    if json {
        say!(
            "{:#}",
            serde_json::json!({"machines": all, "running": live, "ended": ended})
        );
        return;
    }
    if all.is_empty() {
        say!("no machines; add [machines.NAME] to the configuration");
    }
    let wide = all.iter().map(|m| m.name.len()).max().unwrap_or(0);
    for m in &all {
        say!("{:<wide$}  {}", m.name, m.line);
    }
    if let Some(here) = project.and_then(|p| machines::here(cfg, p)) {
        say!("{here}");
    }
    for r in live {
        match own(r.record) {
            true => say!("{}", r.line),
            false => say!("[{}] {}", r.record.project, r.line),
        }
    }
    if !ended.is_empty() {
        say!("Earlier runs of this project, the last one first:");
        ended.iter().for_each(|r| say!("{}", r.line));
    }
    if more > 0 {
        say!("and {more} more");
    }
}
