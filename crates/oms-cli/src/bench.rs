//! `oms bench`: ties a measured number to the code that gave it.
use clap::{Args, ValueEnum};
use oms_core::{
    bench::{self, Kind, Record, Tail},
    config::{Config, Paths},
    remote::{self, Event, Progress},
    scrub, slurm,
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
    /// What to read from the output: the last number that follows this name.
    #[arg(long, requires = "name")]
    metric: Option<String>,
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
    /// With --from, a result of that run by its path there, fetched if it is not here.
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
    let listed = async |name| {
        // The JSON holds the tree of each run; the reader compares.
        let here = match json {
            true => None,
            false => bench::identify(&cwd, &store).await.ok(),
        };
        let here = here.map(|(.., tree)| tree);
        list(&bench::load(&store, &key), name, here.as_deref(), json)
    };
    let Some(name) = args.name.clone() else {
        return listed(None).await;
    };
    let Some(metric) = args.metric.clone().filter(|m| !m.is_empty()) else {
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
            elsewhere(at, &name, &metric, args.lower, &mut notes).await?
        }
        None if args.command.is_empty() => {
            return Err(Failure::invalid(
                "--metric needs a command after -- or --from ID",
            ));
        }
        None => here(&cwd, &store, &args, &name, &metric).await?,
    };
    record.repository = Some(project);
    record.from = args.from.clone();
    record.kind = args.kind.map(|k| match k {
        KindArg::Speed => Kind::Speed,
        KindArg::Quality => Kind::Quality,
    });
    let printed = bench::settle(&tail.text(), &metric, record.exit);
    let meta = match args.meta.as_deref().filter(|_| record.exit == 0) {
        None => None,
        Some(path) => Some(
            match &args.from {
                Some(id) => report(&paths, &store, id, path, &mut notes).await,
                // Whether the command wrote the file shows in it, not in a clock's seconds.
                None if before
                    .flatten()
                    .is_some_and(|was| Some(was) == bench::stamp(path)) =>
                {
                    Err(format!(
                        "{} was not written by this run: neither its {metric} nor its conditions \
                     are taken, no value recorded",
                        path.display()
                    ))
                }
                None => Ok((path.to_owned(), true)),
            }
            .and_then(|(path, own)| {
                let (found, value) = bench::meta(&path, &mut record, &picks, own)?;
                Ok((found, value.filter(|_| own)))
            }),
        ),
    };
    let invalid_meta = matches!(meta, Some(Err(_)));
    let (value, exit, note) = match meta {
        Some(Err(why)) => (None, 1, Some(why)),
        Some(Ok((found, value))) => {
            record.conditions.extend(found);
            match value {
                // Records of a run elsewhere have the unit that is printed with the number.
                Some(_) if args.from.is_some() && printed.0.is_some() => printed,
                // Nothing is printed after a number in a file.
                Some(value) => (Some((value, String::new())), 0, None),
                None => printed,
            }
        }
        None => printed,
    };
    record.conditions.extend(set);
    notes.extend(bench::disagreements(&record));
    record.failure = value.is_none().then(|| {
        match (record.exit, invalid_meta) {
            (0, true) => "invalid report",
            (0, false) => "missing metric",
            _ => "command failed",
        }
        .to_owned()
    });
    (record.value, record.unit) = value.unzip();
    record.exit = exit;
    // The same run read again is no repeat of it.
    let mut earlier = bench::load(&store, &key);
    earlier.retain(|r| !bench::same_reading(r, &record));
    if !bench::save(&store, &key, &record)? {
        notes.push(format!(
            "the earlier reading of {} has a value and stays",
            record.from.as_deref().unwrap_or_default()
        ));
    }
    let compared = bench::compare(&earlier, &record);
    for line in notes
        .iter()
        .chain(&note)
        .map(String::as_str)
        .chain(compared.lines())
    {
        eprintln!("[{line}]");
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
    let (file, own) = match found {
        Ok(Some(found)) => found,
        Err(e) if !path.is_file() => return Err(format!("{}: no value recorded", e.message)),
        _ => (path.to_owned(), false),
    };
    if !own {
        notes.push(format!(
            "nobody can tell that {id} wrote {shown}: only its conditions are taken"
        ));
    }
    Ok((file, own))
}

/// `here` is the tree of the files as they are now.
fn list(all: &[Record], name: Option<&str>, here: Option<&str>, json: bool) -> Result<ExitCode> {
    let now = oms_core::now();
    let line = |r: &Record| match here.is_some() && r.tree.as_deref() == here {
        true => bench::line(r, now) + "  (the files here now)",
        false => bench::line(r, now),
    };
    if let Some(name) = name {
        let all: Vec<_> = all.iter().filter(|r| r.name == name).collect();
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
    metric: &str,
) -> Result<(Record, Tail)> {
    let line = match &args.command[..] {
        [line] => line.clone(),
        words => words
            .iter()
            .map(|w| remote::sh(w))
            .collect::<Vec<_>>()
            .join(" "),
    };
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
    let (status, ..) = tokio::join!(
        child.wait(),
        pump(out, std::io::stdout(), &tail, false),
        pump(err, std::io::stderr(), &tail, true)
    );
    let status = status?;
    let exit = status
        .code()
        .or(status.signal().map(|s| 128 + s))
        .unwrap_or(1);
    let record = Record {
        name: name.into(),
        metric: metric.into(),
        lower: args.lower,
        command: scrub::command(&line),
        machine: "local".into(),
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
    metric: &str,
    lower: bool,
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
    let mut found = from_remote(name, metric, lower, &record, code);
    let Some(commit) = found.tree.clone() else {
        notes.push(match record.changed_there {
            0 => format!("the code {id} ran on is unknown"),
            n => format!(
                "{id} ran on {n} files that differ from its commit there: its code is unknown"
            ),
        });
        return Ok((found, tail));
    };
    let Some(tree) = bench::tree_of(cwd, &commit).await else {
        notes.push(format!(
            "the commit {id} ran on is not here: whether it is the code here now is unknown"
        ));
        return Ok((found, tail));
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
fn from_remote(name: &str, metric: &str, lower: bool, r: &remote::Record, exit: i32) -> Record {
    let rows = || r.slurm.iter().flat_map(|s| &s.rows);
    // A job's time in the queue is no time of the benchmark.
    let ran = rows().find_map(|j| slurm::seconds(&j.elapsed));
    let secs = ran.map_or(r.secs(), |s| s as i64);
    // What the job had on its compute nodes, not what the login node has.
    let rows: Vec<_> = rows().cloned().collect();
    let (gpus, gpu_type) = bench::allocated(&rows);
    Record {
        name: name.into(),
        metric: metric.into(),
        lower,
        command: scrub::command(&r.command),
        machine: r.machine.clone(),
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
        tree: r.commit.clone().filter(|_| r.changed_there == 0),
        started_at: r.started_at,
        secs: secs.max(0),
        exit,
        workspace: r.directory.clone(),
        ..Record::default()
    }
}
