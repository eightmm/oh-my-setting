//! `oms-v2 bench`: ties a measured number to the code that gave it.
use clap::Args;
use oms_core::{
    bench::{self, Record, Tail},
    config::{Config, Paths},
    remote::{self, Event, Progress},
    scrub, slurm,
    store::Store,
    types::{Failure, Result},
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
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

pub async fn run(args: Bench, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let store = Store::open(&paths.state)?;
    let cwd = std::env::current_dir()?;
    let (project, key) = bench::project(&cwd).await?;
    let Some(name) = args.name.clone() else {
        return list(&bench::load(&store, &key), None, json);
    };
    let Some(metric) = args.metric.clone().filter(|m| !m.is_empty()) else {
        return list(&bench::load(&store, &key), Some(&name), json);
    };
    let (mut record, tail) = match &args.from {
        Some(id) => elsewhere(&paths, &store, &project, id, &name, &metric, args.lower).await?,
        None if args.command.is_empty() => {
            return Err(Failure::invalid(
                "--metric needs a command after -- or --from ID",
            ));
        }
        None => here(&cwd, &store, &args, &name, &metric).await?,
    };
    let (value, exit, note) = bench::settle(&tail.text(), &metric, record.exit);
    (record.value, record.exit) = (value, exit);
    let earlier = bench::load(&store, &key);
    bench::save(&store, &key, &record)?;
    for note in note.into_iter().chain([bench::compare(&earlier, &record)]) {
        eprintln!("[{note}]");
    }
    Ok(ExitCode::from(u8::try_from(exit).unwrap_or(1)))
}

fn list(all: &[Record], name: Option<&str>, json: bool) -> Result<ExitCode> {
    let now = oms_core::now();
    if let Some(name) = name {
        let all: Vec<_> = all.iter().filter(|r| r.name == name).collect();
        match json {
            true => say!("{:#}", serde_json::json!(all)),
            false => all.iter().for_each(|r| say!("{}", line(r, now))),
        }
        return Ok(ExitCode::SUCCESS);
    }
    let names = names(all);
    if json {
        let rows = names.iter().map(
            |(name, (runs, last))| serde_json::json!({"name": name, "runs": runs, "last": last}),
        );
        say!("{:#}", serde_json::Value::Array(rows.collect()));
        return Ok(ExitCode::SUCCESS);
    }
    let wide = names.keys().map(|n| n.len()).max().unwrap_or(0);
    for (name, (runs, last)) in &names {
        say!("{name:<wide$}  {runs} runs, last {}", line(last, now));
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
        pump(out, std::io::stdout(), &tail),
        pump(err, std::io::stderr(), &tail)
    );
    let status = status?;
    let exit = status
        .code()
        .or(status.signal().map(|s| 128 + s))
        .unwrap_or(1);
    let record = Record {
        name: name.into(),
        metric: metric.into(),
        value: None,
        lower: args.lower,
        command: scrub::redact(scrub::head(&line, 500)).into_owned(),
        machine: "local".into(),
        computer: host(),
        job: None,
        gpus: None,
        commit: Some(head),
        changed,
        tree: Some(tree),
        started_at,
        secs: i64::try_from(clock.elapsed().as_secs()).unwrap_or(i64::MAX),
        exit,
    };
    Ok((record, tail.into_inner()))
}

/// Passes bytes on as they come; a reader that has gone away, as with `| head`,
/// ends nothing here.
async fn pump(mut from: impl AsyncRead + Unpin, mut to: impl Write, tail: &RefCell<Tail>) {
    let mut chunk = [0u8; 8192];
    while let Ok(n @ 1..) = from.read(&mut chunk).await {
        let _ = to.write_all(&chunk[..n]).and_then(|()| to.flush());
        tail.borrow_mut().push(&chunk[..n]);
    }
}

/// The output of a command or job that has ended, the way `attach` gets it.
async fn elsewhere(
    paths: &Paths,
    store: &Store,
    project: &str,
    id: &str,
    name: &str,
    metric: &str,
    lower: bool,
) -> Result<(Record, Tail)> {
    let before = remote::load(store, id)?;
    if before.project != project {
        return Err(Failure::invalid(format!(
            "{id} belongs to the project {}",
            before.project
        )));
    }
    let cfg = Config::load(paths)?;
    if remote::now(store, &cfg, id).await?.live() {
        return Err(Failure::invalid(format!(
            "{id} has not ended; `oms-v2 attach {id}` waits for it"
        )));
    }
    let mut tail = Tail::default();
    let mut on = |event: Event| match event {
        Event::Output(bytes) => tail.push(bytes),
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
    Ok((from_remote(name, metric, lower, &record, code), tail))
}

/// What a command that was started elsewhere left, as far as it is known.
fn from_remote(name: &str, metric: &str, lower: bool, r: &remote::Record, exit: i32) -> Record {
    let rows = || r.slurm.iter().flat_map(|s| &s.rows);
    // A job's time in the queue is no time of the benchmark.
    let ran = rows().find_map(|j| slurm::seconds(&j.elapsed));
    let secs = ran.map_or(r.seen_at - r.started_at, |s| s as i64);
    Record {
        name: name.into(),
        metric: metric.into(),
        value: None,
        lower,
        command: scrub::redact(scrub::head(&r.command, 500)).into_owned(),
        machine: r.machine.clone(),
        computer: r.slurm.is_none().then(|| r.computer.clone()).flatten(),
        job: r.slurm.as_ref().and_then(|s| s.job.clone()),
        gpus: rows().find_map(|j| j.gpus),
        commit: r.head.clone(),
        changed: r.changed,
        tree: r.commit.clone(),
        started_at: r.started_at,
        secs: secs.max(0),
        exit,
    }
}

pub(crate) fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 120 => format!("{s}s"),
        s if s < 7200 => format!("{}min", s / 60),
        s if s < 172_800 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// One record for a reader.
fn line(r: &Record, now: i64) -> String {
    let value = match r.value {
        Some(v) => format!("{v} {}", r.metric),
        None => format!("no value (exit {})", r.exit),
    };
    let command = scrub::head(r.command.lines().next().unwrap_or_default(), 60);
    let place = format!("{} {}s", r.machine, r.secs);
    format!(
        "{} ago  {value}  {}  {place}  {command}",
        ago(now - r.started_at),
        bench::at(r)
    )
}

/// Each benchmark with how often it ran and its last record.
fn names(all: &[Record]) -> BTreeMap<&str, (usize, &Record)> {
    let mut out = BTreeMap::new();
    for r in all {
        let seen = out.entry(r.name.as_str()).or_insert((0, r));
        *seen = (seen.0 + 1, r);
    }
    out
}

pub fn host() -> Option<String> {
    let out = std::process::Command::new("hostname").output().ok()?;
    let name = String::from_utf8(out.stdout).ok()?;
    Some(name.trim().to_string()).filter(|n| !n.is_empty())
}
