//! `oms bench`: ties a measured number to the code that gave it.
use clap::{Args, ValueEnum};
use oms_core::{
    bench::{self, Kind, Record, Tail},
    config::{Config, Paths},
    remote::{self, Event, Progress},
    scrub,
    store::Store,
    types::{Failure, Result},
};
use std::{
    cell::RefCell,
    io::Write,
    os::unix::process::ExitStatusExt,
    process::{ExitCode, Stdio},
};
use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Args)]
pub struct Bench {
    /// The benchmark; alone it lists its records, newest last. Without it: all benchmarks.
    name: Option<String>,
    /// Read this value. Repeat for a JSON report. NAME[:lower|higher[:UNIT[:speed|quality]]].
    #[arg(long, requires = "name")]
    metric: Vec<String>,
    /// A smaller number is better.
    #[arg(long, requires = "metric")]
    lower: bool,
    /// What decides the conditions that must match: `speed` needs the same GPU model,
    /// GPU count and precision; `quality` the same dataset, version, split and
    /// evaluation budget. Without it every condition and the computer must match.
    #[arg(long, requires = "metric")]
    kind: Option<KindArg>,
    /// A condition of this run, such as `gpu_model=A100` or `seed=3`; again for more.
    #[arg(long, value_name = "KEY=VALUE", requires = "metric")]
    set: Vec<String>,
    /// A JSON file the command writes, read when it has ended: the metric, and
    /// conditions such as dataset.name, dataset.split, hardware.gpu_model,
    /// runtime.precision or configuration.seed. A file the run did not write is not read.
    /// With --from, a result of that run by its path there, fetched if it is not here: its
    /// number counts if the path names the run, as in out/$OMS_RUN/metrics.json.
    #[arg(long, value_name = "FILE", requires = "metric")]
    meta: Option<std::path::PathBuf>,
    /// A condition at a dotted path of the --meta file, such as `data=eval.set.name`.
    #[arg(long, value_name = "KEY=PATH", requires = "meta")]
    pick: Vec<String>,
    /// Read the output of a command or job on another computer that has ended.
    #[arg(
        long,
        value_name = "ID",
        requires = "metric",
        conflicts_with = "command"
    )]
    from: Option<String>,
    /// Include measurements at an old absolute Git root whose commits are here.
    /// Read only, for this query only. The old directory need not exist.
    #[arg(long, value_name = "ROOT", conflicts_with = "metric")]
    history_from: Option<std::path::PathBuf>,
    /// Filter measurements by run, attempt, experiment, commit, tree,
    /// machine, dataset, dataset_version, seed, date (UTC) or metric. Repeat to narrow.
    #[arg(long = "where", value_name = "KEY=VALUE", conflicts_with = "metric")]
    filters: Vec<String>,
    /// Export measurement rows instead of the summary. No external connection.
    #[arg(long, conflicts_with_all = ["metric", "json", "baseline"])]
    csv: bool,
    /// Compare two measurements of this benchmark by run ID or ID@ATTEMPT.
    #[arg(long, requires_all = ["name", "candidate"], conflicts_with_all = ["metric", "filters"])]
    baseline: Vec<String>,
    #[arg(long, requires = "baseline")]
    candidate: Vec<String>,
    /// Require N distinct matched seeds. Repeat --baseline and --candidate for each seed.
    #[arg(long, requires = "baseline", value_parser = clap::value_parser!(u8).range(1..=32))]
    min_seeds: Option<u8>,
    /// Require a metric floor, ceiling, relative gain (%) or allowed absolute loss.
    #[arg(
        long,
        requires = "baseline",
        value_name = "METRIC=min|max|gain|tolerance:VALUE"
    )]
    target: Vec<String>,
    /// Run this here and record; one argument is a line for the shell.
    #[arg(last = true, requires = "metric")]
    command: Vec<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum KindArg {
    Speed,
    Quality,
}

pub async fn run(args: Bench, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let store = Store::open(&paths.state)?;
    let cwd = std::env::current_dir()?;
    let (project, key) = bench::project(&cwd).await?;
    let listed = async |name: Option<&str>| {
        let mut rows = match &args.history_from {
            Some(root) => bench::with_history(&store, &cwd, &key, root).await?,
            None => bench::load(&store, &key),
        };
        rows.retain(|r| name.is_none_or(|n| n == r.name));
        bench::select(&mut rows, &args.filters)?;
        if !args.baseline.is_empty() {
            let result = match (args.min_seeds, &args.baseline[..], &args.candidate[..]) {
                (Some(n), base, next) => bench::assess_seeds(&rows, base, next, &args.target, n)?,
                (None, [base], [next]) => bench::assess(&rows, base, next, &args.target)?,
                _ => return Err(Failure::invalid("repeated measurements need --min-seeds")),
            };
            if json {
                say!("{:#}", serde_json::json!(result));
            } else {
                for line in result.details {
                    say!("{line}");
                }
            }
            return Ok(if result.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        if args.csv {
            say!("{}", bench::CSV);
            for row in &rows {
                say!("{}", bench::csv(row));
            }
            return Ok(ExitCode::SUCCESS);
        }
        // The JSON holds the tree of each run; the reader compares.
        let here = match json {
            true => None,
            false => bench::identify(&cwd, &store).await.ok(),
        };
        let here = here.map(|(.., tree)| tree);
        list(
            &rows,
            name.is_some() || !args.filters.is_empty(),
            here.as_deref(),
            json,
        )
    };
    let Some(name) = args.name.clone() else {
        return listed(None).await;
    };
    let kind = args.kind.map(|k| match k {
        KindArg::Speed => Kind::Speed,
        KindArg::Quality => Kind::Quality,
    });
    let metrics = bench::metrics(&args.metric, args.lower, kind)?;
    if metrics.len() > 1 && args.meta.is_none() {
        return Err(Failure::invalid("multiple metrics require --meta FILE"));
    }
    let Some(metric) = metrics.first().map(|m| m.name.clone()) else {
        return listed(Some(&name)).await;
    };
    let pairs = |all: &[String]| {
        all.iter()
            .map(|p| bench::pair(p))
            .collect::<Result<Vec<_>>>()
    };
    let (set, picks) = (pairs(&args.set)?, pairs(&args.pick)?);
    let mut notes = Vec::new();
    let before = args
        .meta
        .as_deref()
        .filter(|_| args.from.is_none())
        .map(bench::stamp);
    let (mut record, tail) = match &args.from {
        Some(id) => {
            let at = (cwd.as_path(), &paths, &store, key.as_str(), id.as_str());
            elsewhere(at, &name, &mut notes).await?
        }
        None if args.command.is_empty() => {
            return Err(Failure::invalid(
                "--metric needs a command after -- or --from ID",
            ));
        }
        None => here(&cwd, &store, &args, &name, json).await?,
    };
    record.repository = Some(project);
    record.source = Some(cwd);
    record.from = args.from.clone();
    let report = match args.meta.as_deref().filter(|_| record.exit == 0) {
        None => None,
        Some(path) => Some(
            match &args.from {
                Some(id) => report(&paths, &store, id, path, &mut notes).await,
                None if before.flatten().is_some_and(|was| Some(was) == bench::stamp(path)) => {
                    Err(format!(
                        "{} was not written by this run: neither its {metric} nor its conditions are taken, no value recorded",
                        path.display()
                    ))
                }
                None => Ok((path.to_owned(), true)),
            }
            .and_then(|(path, own)| bench::Report::read(path, own)),
        ),
    };
    if let Some(id) = &record.from {
        let current = remote::load(&store, id)?;
        if current.attempt() != record.attempt || current.live() {
            return Err(Failure::invalid(
                "remote attempt changed while reading the report",
            ));
        }
        record.manifest =
            remote::results(&store, &current).map(|(dir, _)| dir.with_extension("json"));
    }
    let output = tail.text();
    let batch = metrics.len() > 1;
    let mut rows = Vec::new();
    for spec in metrics {
        let (mut row, note) = spec.observe(record.clone(), &output, report.as_ref(), &picks, batch);
        notes.extend(note);
        row.conditions.extend(set.iter().cloned());
        notes.extend(bench::disagreements(&row));
        rows.push(row);
    }
    let exit = rows
        .iter()
        .map(|r| r.exit)
        .find(|code| *code != 0)
        .unwrap_or(0);
    if batch && exit != 0 {
        notes.push("partial batch: not all requested metrics were recorded".into());
    }
    let mut earlier = bench::load(&store, &key);
    earlier.retain(|r| !rows.iter().any(|row| bench::same_reading(r, row)));
    if !bench::save(&store, &key, &mut rows)? {
        notes.push(format!(
            "the earlier reading of {} has a value and stays",
            record.from.as_deref().unwrap_or_default()
        ));
    }
    notes.dedup();
    for note in notes {
        eprintln!("[{note}]");
    }
    for row in &rows {
        for line in bench::compare(&earlier, row).lines() {
            eprintln!("[{line}]");
        }
    }
    if json {
        say!("{:#}", serde_json::json!(rows));
    }
    Ok(ExitCode::from(u8::try_from(exit).unwrap_or(1)))
}

/// The --meta file of a run elsewhere, and whether that run alone can have written it:
/// one of its own results, or a file here that nobody can tell the origin of.
async fn report(
    paths: &Paths,
    store: &Store,
    id: &str,
    path: &std::path::Path,
    notes: &mut Vec<String>,
) -> std::result::Result<(std::path::PathBuf, bool), String> {
    let shown = path.display();
    let mut on = |event: Event| {
        if let Event::Note(text) = event {
            eprintln!("[{text}]");
        }
    };
    let found = match Config::load(paths) {
        Ok(cfg) => remote::file(store, &cfg, id, path, &mut on).await,
        Err(e) => Err(e),
    };
    let why = match &found {
        Ok(Some((_, true))) => None,
        Ok(Some(_)) => Some(format!(
            "nobody can tell that {id} wrote {shown}, as its path does not name that run ($OMS_RUN)"
        )),
        Ok(None) => Some(format!(
            "{shown} is a file here, not one that came from the last attempt of {id}"
        )),
        Err(e) => return Err(format!("{}: no value recorded", e.message)),
    };
    notes.extend(why.map(|why| why + ": only its conditions are taken"));
    Ok(found.ok().flatten().unwrap_or((path.to_owned(), false)))
}

/// `here` is the tree of the files as they are now.
fn list(all: &[Record], individual: bool, here: Option<&str>, json: bool) -> Result<ExitCode> {
    let now = oms_core::now();
    let line = |r: &Record| match here.is_some() && r.tree.as_deref() == here {
        true => bench::line(r, now) + "  (the files here now)",
        false => bench::line(r, now),
    };
    if individual {
        match json {
            true => say!("{:#}", serde_json::json!(all)),
            false => all.iter().for_each(|r| say!("{}", line(r))),
        }
        return Ok(ExitCode::SUCCESS);
    }
    let names = bench::names(all);
    if json {
        let rows = names.iter().map(
            |(name, (runs, last))| serde_json::json!({"name": name, "runs": runs, "last": last}),
        );
        say!("{:#}", serde_json::Value::Array(rows.collect()));
        return Ok(ExitCode::SUCCESS);
    }
    let wide = names.keys().map(|n| n.len()).max().unwrap_or(0);
    for (name, (runs, last)) in &names {
        say!("{name:<wide$}  {runs} runs, last {}", line(last));
    }
    Ok(ExitCode::SUCCESS)
}

/// Runs it here; its output goes through as it comes.
async fn here(
    cwd: &std::path::Path,
    store: &Store,
    args: &Bench,
    name: &str,
    json: bool,
) -> Result<(Record, Tail)> {
    let line = remote::line(&args.command);
    if line.trim_start().starts_with("oms reserve ") {
        return Err(Failure::invalid(
            "put oms reserve before oms bench, or its wait counts as the run's time",
        ));
    }
    let (head, changed, tree) = bench::identify(cwd, store).await?;
    let (started_at, clock) = (oms_core::now(), std::time::Instant::now());
    let mut child = tokio::process::Command::new("sh");
    child
        .args(["-c", &line])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = child.kill_on_drop(true).spawn()?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Failure::invalid("the command's output cannot be read"));
    };
    let tail = RefCell::new(Tail::default());
    // Reserve stdout for the measured rows in JSON mode. Tail still knows
    // which stream each byte came from when parsing a single metric.
    let output: &mut dyn Write = if json {
        &mut std::io::stderr()
    } else {
        &mut std::io::stdout()
    };
    let (status, ..) = tokio::join!(
        child.wait(),
        pump(out, output, &tail, false),
        pump(err, std::io::stderr(), &tail, true)
    );
    let status = status?;
    let exit = status
        .code()
        .or(status.signal().map(|s| 128 + s))
        .unwrap_or(1);
    let record = Record {
        name: name.into(),
        command: scrub::command(&line),
        machine: "local".into(),
        local_id: Some(Record::local_id()),
        computer: Some(oms_core::verify::machine()).filter(|n| !n.is_empty()),
        commit: Some(head),
        changed,
        tree: Some(tree),
        started_at,
        secs: i64::try_from(clock.elapsed().as_secs()).unwrap_or(i64::MAX),
        exit,
        ..Record::default()
    };
    Ok((record, tail.into_inner()))
}

/// Passes bytes on as they come; a reader that has gone away, as with `| head`,
/// ends nothing here.
async fn pump(
    mut from: impl AsyncRead + Unpin,
    mut to: impl Write,
    tail: &RefCell<Tail>,
    stderr: bool,
) {
    let mut chunk = [0u8; 8192];
    while let Ok(n @ 1..) = from.read(&mut chunk).await {
        let _ = to.write_all(&chunk[..n]).and_then(|()| to.flush());
        tail.borrow_mut().push(&chunk[..n], stderr);
    }
}

/// The output of a command or job that has ended, the way `attach` gets it, and
/// whether it ran on the files that are here now.
async fn elsewhere(
    (cwd, paths, store, key, id): (&std::path::Path, &Paths, &Store, &str, &str),
    name: &str,
    notes: &mut Vec<String>,
) -> Result<(Record, Tail)> {
    let before = remote::load(store, id)?;
    if before.place != key {
        return Err(Failure::invalid(format!(
            "{id} belongs to another repository, {}{}",
            before.project,
            before
                .repository
                .map_or(String::new(), |r| format!(" ({r})"))
        )));
    }
    let cfg = Config::load(paths)?;
    if remote::now(store, &cfg, id).await?.live() {
        return Err(Failure::invalid(format!(
            "{id} has not ended; `oms attach {id}` waits for it"
        )));
    }
    let mut tail = Tail::default();
    let mut on = |event: Event| match event {
        Event::Output(bytes) => tail.push(bytes, false),
        Event::Note(text) => eprintln!("[{text}]"),
        Event::About(_) => {}
    };
    let record = remote::attach(store, &cfg, id, 1, &mut on).await?;
    let Progress::Ended(code) = record.progress else {
        return Err(Failure::invalid(format!(
            "{id} left no exit code, so nothing can be read from it"
        )));
    };
    if tail.is_empty() && record.slurm.is_some() {
        eprintln!("[the job has no output to read]");
    }
    let mut found = from_remote(name, &record, code);
    let Some(commit) = record
        .commit
        .as_deref()
        .filter(|_| record.changed_there == 0)
    else {
        notes.push(match record.changed_there {
            0 => format!("the code {id} ran on is unknown"),
            n => format!(
                "{id} ran on {n} files that differ from its commit there: its code is unknown"
            ),
        });
        return Ok((found, tail));
    };
    // The temporary snapshot commit may already have been pruned. Its
    // recorded tree survives. Only older records and --in need a Git lookup.
    let tree = match record.tree {
        Some(tree) => tree,
        None => {
            let Some(tree) = bench::trees(cwd, &[commit]).await.remove(0) else {
                notes.push(format!(
                    "the commit {id} ran on is not here: whether it is the code here now is unknown"
                ));
                return Ok((found, tail));
            };
            tree
        }
    };
    let now = bench::identify(cwd, store)
        .await
        .ok()
        .map(|(.., tree)| tree);
    if now.as_ref() != Some(&tree) {
        notes.push(format!(
            "{id} ran on {}, not on the files here now: its number is not the current code's",
            bench::at(&found)
        ));
    }
    found.tree = Some(tree);
    Ok((found, tail))
}

/// What a command that was started elsewhere left, as far as it is known.
fn from_remote(name: &str, r: &remote::Record, exit: i32) -> Record {
    let rows = r.slurm.iter().flat_map(|s| &s.rows);
    // What the job had on its compute nodes, not what the login node has.
    let rows: Vec<_> = rows.cloned().collect();
    let (gpus, gpu_type) = bench::allocated(&rows);
    Record {
        name: name.into(),
        command: scrub::command(&r.command),
        machine: r.machine.clone(),
        attempt: r.attempt(),
        computer: r.slurm.is_none().then(|| r.computer.clone()).flatten(),
        job: r.slurm.as_ref().and_then(|s| s.job.clone()),
        gpus,
        gpu_type,
        // What the user says of the run is put over these.
        conditions: r
            .dataset
            .as_ref()
            .map(bench::data_conditions)
            .unwrap_or_default(),
        dataset: r.dataset.clone(),
        // A command in a directory there has no commit here.
        commit: r.head.clone().or(r.commit.clone()),
        changed: r.changed + r.changed_there,
        started_at: r.started_at,
        secs: r.secs(),
        exit,
        workspace: r.directory.clone(),
        ..Record::default()
    }
}
