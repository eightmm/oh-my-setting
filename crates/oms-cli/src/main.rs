//! `oms`: the core without Pi. `serve` is what a harness adapter starts.
use clap::{
    Args, Parser, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use oms_core::{
    billing, cluster,
    config::Paths,
    projects,
    provider::{Auth, Billing, State, Status},
    quota::Overage,
    remote, rpc,
    runs::Manager,
    schedule, scrub, statusline,
    store::{PAGE, PART, Store},
    types::{
        Action, Failure, FailureKind, Mode, Profile, Result, RunRecord, RunRequest, RunStatus,
        Verdict,
    },
    usage::By,
};
use serde_json::json;
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};
use tokio::signal::unix::{SignalKind, signal};

/// Like `println!`, but a reader that has gone away, as with `| head`, is no panic.
macro_rules! say {
    ($($text:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($text)*);
    }};
}

mod ai;
mod attempt;
mod board;
mod ci;
mod clusters;
mod doctor;
mod mcp;
mod narrow;
mod on;
mod pane;
mod registry;
mod session;
mod storage;
#[cfg(feature = "web")]
mod web;

#[derive(Parser)]
#[command(
    name = "oms",
    bin_name = "oms",
    version = oms_core::LONG_VERSION,
    about = "Run other coding agents as supervised workers",
    after_help = "Without a command, oms opens Pi with the OMS extension, inside tmux if there is one. \
                  It then goes on when the terminal closes; run oms in the same directory or Git worktree, on any \
                  terminal or device, to return."
)]
struct Cli {
    /// Print machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(flatten)]
    open: session::Open,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Providers, limits and running agents at a glance.
    Status {
        /// Instead: runs that ended and plan readings, from OMS's own records.
        #[arg(long)]
        usage: bool,
        /// Main turns and ended runs for a request ID shown by OMS usage.
        #[arg(long, requires = "usage", conflicts_with_all = ["by", "days"])]
        request: Option<String>,
        #[arg(long, default_value = "provider", requires = "usage", value_parser = one_of::<By>(&["provider", "login", "model", "route", "action"]))]
        by: By,
        #[arg(long, default_value_t = 7, requires = "usage", value_parser = clap::value_parser!(u16).range(1..=90))]
        days: u16,
    },
    /// Status plus paths, versions and every probe note, for troubleshooting.
    ///
    /// Local and quick: providers as a Pi session last read them. `--deep` asks
    /// each provider's CLI and loads Pi's extensions, and waits longer.
    Doctor {
        #[arg(long)]
        deep: bool,
    },
    /// Current models and efforts per account. Superseded releases are retired.
    Models {
        provider: Option<String>,
        /// Expand grouped variants and named-only models, one per row.
        #[arg(long)]
        all: bool,
        /// Give this local model of Pi's a small change, review and verification in a
        /// throwaway repository. Unnamed work can go to it by what it managed there.
        #[arg(long = "try", value_name = "MODEL", conflicts_with_all = ["all", "provider"])]
        attempt: Option<String>,
        /// Also test Korean instructions, log analysis, file search, repeated tools,
        /// structured output, long input and a follow-up. Up to six extra local calls.
        #[arg(long, requires = "attempt")]
        skills: bool,
        /// Instead submit 1, 2, 4 and 8 read-only requests to a model on this computer.
        /// Existing worker limits still apply. Use --json for timing and server metrics.
        #[arg(long, requires = "attempt", conflicts_with = "skills")]
        load: bool,
    },
    /// Run one agent and print its result.
    Run(Run),
    /// Recent runs, newest first.
    Agents {
        /// At most this many.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Follow a run, or every running one, until it ends.
    Watch { id: Option<String> },
    /// Print a finished run's full report.
    Result {
        id: String,
        /// Check this patch or batch on a fresh copy using an offline command.
        #[arg(long,value_name="COMMAND", conflicts_with_all=["files","patch","transcript"])]
        recheck: Option<String>,
        /// With --recheck, start at this local ref instead of the current working files.
        #[arg(long, requires = "recheck")]
        base: Option<String>,
        /// Patches or batches to put on the copy first, in order.
        #[arg(long, requires = "recheck", value_delimiter = ',', value_name = "ID")]
        after: Vec<String>,
        /// Print this page of a review's file list, starting at 1.
        #[arg(long,conflicts_with_all=["patch","transcript"])]
        files: Option<usize>,
        /// Print the patch of a write run instead.
        #[arg(long)]
        patch: bool,
        /// Print its output instead, the end so far or from `--offset`.
        #[arg(long, conflicts_with = "patch")]
        transcript: bool,
        /// Byte of the output to read on from, as the last part says.
        #[arg(long, requires = "transcript")]
        offset: Option<u64>,
    },
    /// Stop a running agent or command.
    Cancel {
        /// Its id, as `oms agents` lists it.
        id: String,
    },
    /// Record what became of a result.
    Verdict {
        /// The run's id, as `oms agents` lists it.
        id: String,
        #[arg(value_parser = one_of::<Verdict>(&["accepted", "partially-accepted", "rejected", "superseded"]))]
        verdict: Verdict,
    },
    /// Wait for GitHub's checks of the commit checked out here, and say what failed.
    ///
    /// Ends with 0 when they passed. Needs `gh`, logged in.
    Ci {
        /// Go on after that until a review brings something new, or the pull request is closed.
        #[arg(long)]
        reviews: bool,
        /// Track every head of --pr until closed or merged. No check verdict on exit.
        #[arg(long, requires = "pr", conflicts_with_all = ["now", "reviews"])]
        follow: bool,
        /// Link the owner watch to an issue in the PR repository. Pause while closed.
        #[arg(long, requires = "follow", conflicts_with = "reviewer",value_parser=clap::value_parser!(u64).range(1..=2147483647))]
        issue: Option<u64>,
        /// Independently review new revisions. Leave comments and CI failures to the owner.
        #[arg(long, requires = "follow")]
        reviewer: bool,
        /// Look once, without waiting: the checks, failed logs, and every remark and open
        /// thread of the pull request. Ends with 0 only when checks passed and nothing
        /// needs a look; without checks, as in a repository without CI, with 1.
        #[arg(long, conflicts_with = "reviews")]
        now: bool,
        /// A pull request instead: its number in this repository or its GitHub URL.
        #[arg(long, value_name = "PR")]
        pr: Option<String>,
        #[arg(long, value_name = "MINUTES", default_value_t = 180)]
        timeout: u64,
        /// Seconds between two looks.
        #[arg(long, value_name = "SECONDS", default_value_t = 30, hide = true)]
        every: u64,
    },
    /// Run a command on one of your machines, on a copy of this project as it is now.
    ///
    /// Ends with the command's own exit code. The command goes on if the connection
    /// breaks or this one is stopped.
    On {
        /// Its name, as `oms machines` lists it.
        machine: String,
        /// Run in this directory there, as it is, instead of on a copy of this project.
        #[arg(long = "in", value_name = "DIRECTORY")]
        within: Option<String>,
        /// Retry key for the same execution. Reuse after a lost reply, never to start another.
        #[arg(long, value_name = "ID")]
        request_id: Option<String>,
        /// Submit it as a Slurm job: what follows is what `sbatch` gets. `attach` waits for it.
        #[arg(long)]
        submit: bool,
        /// An srun step index allowed to fail, as in 2 for JOB.2. Repeat for several.
        #[arg(long, requires = "submit", value_name = "INDEX")]
        optional_step: Vec<u32>,
        /// Check on the execution node first. Repeat for program, file, dir, dataset,
        /// scratch_mb or results_mb. Without --submit gpus=N, gpu=KIND, vram_mb=N, cpus=N and
        /// ram_mb=N are reserved for the command instead; with it the first three are checked.
        #[arg(long, value_name = "KEY=VALUE")]
        require: Vec<String>,
        /// A preceding OMS run. Same cluster: afterok, afternotok or aftercorr.
        /// Across machines: verified (after required files are verified locally).
        #[arg(long, requires = "submit", value_name = "CONDITION:ID")]
        after: Option<String>,
        /// Submit only failed array indices of this run on unchanged input.
        #[arg(long, requires = "submit", conflicts_with_all = ["after", "again"], value_name = "ID")]
        retry_failed: Option<String>,
        /// Resume a timed-out or preempted program from a verified checkpoint.
        #[arg(long, requires = "submit", conflicts_with_all = ["after", "again", "retry_failed"], value_name = "ID")]
        resume_from: Option<String>,
        /// Submit although the same job waits or runs already.
        #[arg(long, requires = "submit")]
        again: bool,
        /// A dataset registered for that machine: its place there is $OMS_DATASET, and the
        /// run's record names it. Another version is refused, and nothing is copied. A job
        /// gets it unless its own --export keeps the environment out.
        #[arg(long, value_name = "SET@VERSION")]
        data: Option<String>,
        /// One argument is a line for the shell there; several are a program's own.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Run a command here with GPUs, processors or memory that no other run of OMS gets
    /// meanwhile.
    ///
    /// It waits for runs that hold them and is refused where anything else does. Ends
    /// with the command's own exit code.
    Reserve {
        /// gpus=N (all that is left of a card), gpu=KIND, vram_mb=N (shares a card), cpus=N
        /// or ram_mb=N; also program, file, dir, scratch_mb and results_mb, which are checked.
        #[arg(long, value_name = "KEY=VALUE", required = true)]
        require: Vec<String>,
        /// One argument is a line for the shell; several are a program's own.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Return to a command on another machine: its output from the start, until it ends.
    Attach {
        id: String,
        /// Bring these files here instead, each once, and print the directory: it has the
        /// paths of the copy there. Patterns work, from where it ran or from the top.
        #[arg(long, value_name = "PATH", conflicts_with = "stop")]
        get: Vec<String>,
        /// End it instead.
        #[arg(long)]
        stop: bool,
        /// Drop its record here. There nothing changes: it goes on if it runs. Of a job
        /// whose record is gone, let a read from before OMS kept when Slurm was asked count.
        #[arg(long, conflicts_with_all = ["get", "stop"])]
        forget: bool,
        /// Fixed seconds between Slurm checks (1–3600). Otherwise once a minute,
        /// with one earlier check after 15 seconds for a new job.
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(i64).range(1..=3600), conflicts_with_all = ["stop", "get", "forget"])]
        every: Option<i64>,
    },
    /// Your other machines, what runs there, and the last runs of this project with where their results are.
    Machines {
        /// Connect to this one and say what it has: processors, memory, GPUs, programs,
        /// room and, with Slurm, its partitions. What it said in the last minute will do.
        name: Option<String>,
        /// Ask anew: NAME, or without one every machine that may be used.
        #[arg(long)]
        refresh: bool,
        /// Also list the devices of your Tailscale network that are not registered.
        /// Nothing connects to them.
        #[arg(long, conflicts_with_all = ["name", "refresh"])]
        discover: bool,
        /// Ping this device of your Tailscale network, by the name --discover shows,
        /// also if it counts as offline: whether it answers, and directly or relayed.
        #[arg(long, value_name = "DEVICE", conflicts_with_all = ["name", "refresh", "discover"])]
        ping: Option<String>,
        /// Only print TOML that would register your own unregistered Tailscale devices,
        /// disabled. The configuration is not changed and no access is given.
        #[arg(long, conflicts_with_all = ["name", "refresh", "discover", "ping"])]
        inventory: bool,
    },
    /// The copies of projects that runs left on your machines, and who used them.
    ///
    /// Nothing there is deleted by itself, since results may lie in them.
    Storage {
        /// Only on this machine.
        #[arg(long)]
        machine: Option<String>,
        /// A repository's directory name.
        #[arg(long)]
        project: Option<String>,
        /// Also measure each copy, a minute at most for one.
        #[arg(long)]
        size: bool,
    },
    /// Which copies on your machines may go, and why the others stay; --yes removes them.
    ///
    /// A copy may go only if OMS made it, its files are as in its commit, and every
    /// run that used it has ended and its output was read here. The machine checks
    /// that again under the lock of the starts before it removes anything.
    Cleanup {
        /// Only on this machine.
        #[arg(long)]
        machine: Option<String>,
        /// A repository's directory name.
        #[arg(long)]
        project: Option<String>,
        /// Also measure each copy, a minute at most for one.
        #[arg(long)]
        size: bool,
        /// Remove them, instead of only saying which.
        #[arg(long)]
        yes: bool,
    },
    /// Your Slurm jobs on every registered cluster, also those OMS did not submit; only read.
    ///
    /// What runs and waits, from squeue, and what ended within --since, from the
    /// accounting. With --gpus, --cpus, --memory-gb, --hours or --data it says instead
    /// where such work could go, also on machines without Slurm.
    Jobs(clusters::Jobs),
    /// The sessions that go on here, the last used first.
    Sessions,
    /// What you asked to happen later, which you set by asking in Pi; `cancel ID` ends one.
    Schedule {
        #[command(subcommand)]
        what: Option<Later>,
    },
    /// What goes on in each project: runs, patches and goals that wait, sessions and
    /// changes. Read from files here, without Git or SSH; counts, states and run ids only.
    /// `list` has every project with its id, not only those of the last week.
    Projects {
        #[command(subcommand)]
        what: Option<registry::Verb>,
        /// Group this checkout with another for one report. Repeat up to seven times.
        #[arg(long, value_name = "DIR")]
        with: Vec<PathBuf>,
    },
    /// Show projects, runs, patches and machines in your browser; without --control it only reads.
    #[cfg(feature = "web")]
    Web(web::Web),
    /// Open a provider's own CLI as one of your accounts, for example to log in.
    Cli {
        #[command(flatten)]
        open: session::Open,
        /// An account from the config, or a provider.
        account: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        #[arg(conflicts_with_all = ["new", "session", "view", "takeover"])]
        args: Vec<OsString>,
    },
    /// Run a command of this project under resource limits, in place of oms.
    Limit {
        /// Parallelism hint for builds and numeric runtimes, within your configured limit.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=65535))]
        threads: Option<u16>,
        /// Wait for measured CPU headroom before starting a heavy command, or fail on timeout.
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u16).range(1..=3600))]
        wait: Option<u16>,
        /// The program and its arguments, passed on as they are, without a shell.
        #[arg(last = true, required = true, value_name = "PROGRAM [ARG]")]
        command: Vec<OsString>,
    },
    /// Show what Pi draws in a side pane; the extension starts this itself.
    #[command(hide = true)]
    Pane { socket: PathBuf },
    /// Print a status line for the session whose state Claude Code or agy gives on
    /// standard input. The installer puts it in their settings, and Codex's own items in its.
    #[command(hide = true)]
    Statusline {
        /// Instead: put it in the settings of each CLI that has none.
        #[arg(long)]
        set: bool,
        /// Also turn off Claude Code's next-prompt requests if not configured.
        #[arg(long, requires = "set", conflicts_with = "unset")]
        no_suggestions: bool,
        /// Instead: take out what `--set` put in.
        #[arg(long, conflicts_with = "set")]
        unset: bool,
        /// Only say what `--set` or `--unset` would do.
        #[arg(long)]
        dry_run: bool,
    },
    /// Print the environment a Pi worker gets for a folder; the extension's
    /// tests take its boundary from here.
    #[command(hide = true)]
    Sandbox {
        dir: PathBuf,
        /// As for a write run, with this host's bwrap.
        #[arg(long)]
        write: bool,
    },
    /// Serve JSON-RPC on stdin and stdout for a harness extension.
    Serve,
    /// Serve Model Context Protocol (MCP) tools on stdin and stdout for any AI client.
    Mcp,
    /// Run independent multi-account comparisons or parallel scoped write batches.
    #[command(subcommand)]
    Team(ai::Team),
    /// Recall, save or retire cross-session OMS memory notes.
    #[command(subcommand)]
    Memory(ai::Memory),
    /// What the agents of this project tell each other: who works here, who changes which file, and notes of the last day
    Board {
        #[command(subcommand)]
        verb: Option<board::Verb>,
    },
    /// Run a tracked local command with workspace capture and failure-cause diagnosis.
    Job(ai::Job),
    /// Inspect recorded workspace checkpoints and agent patches (read-only).
    Changes(ai::Changes),
}

#[derive(Subcommand)]
enum Later {
    /// Rearm pending schedules and looks at remote runs when the systemd user manager starts.
    Startup {
        /// Remove only the OMS startup unit. Leave current schedules alone.
        #[arg(long)]
        remove: bool,
    },
    #[command(hide = true)]
    Restore { identity: String },
    /// End one; its id is in `oms schedule`.
    Cancel { id: String },
    /// Schedule one-shot read-only agent work.
    Add(Box<ai::ScheduleAdd>),
    /// Show one schedule and all of its fires.
    Show { id: String },
    /// Fire what is due and look at remote runs; the timer runs this.
    #[command(hide = true)]
    Tick,
}

#[derive(Args)]
struct Run {
    /// The task, or `-` to read it from stdin.
    task: String,
    #[arg(long, default_value = "ask", value_parser = one_of::<Action>(&["ask", "delegate", "review", "verify"]))]
    action: Action,
    /// An account or provider from `oms status`. Without it OMS chooses.
    #[arg(long)]
    provider: Option<String>,
    /// A model of that account, as `oms models` lists it.
    #[arg(long, requires = "provider")]
    model: Option<String>,
    /// A reasoning effort that the model lists.
    #[arg(long)]
    effort: Option<String>,
    /// How thorough, where no model or effort is named.
    #[arg(long, value_parser = one_of::<Profile>(&["fast", "scoped", "balanced", "deep"]))]
    profile: Option<Profile>,
    /// Let the agent change files in a disposable copy; returns a patch.
    #[arg(long)]
    write: bool,
    /// End the run after this long.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// Go on with an earlier run: in its conversation, and if it changed files, with
    /// those. Another --provider goes on with the files, what was asked and its report.
    #[arg(long = "continue", value_name = "RUN")]
    continue_run: Option<String>,
    /// Review everything since this commit or branch, not only uncommitted changes;
    /// `A..B` between two states, `A...B` for B since it parted from A.
    #[arg(long, value_name = "REF")]
    base: Option<String>,
    /// For a run that writes: run this command in the copy afterwards and mark the patch.
    #[arg(long, value_name = "COMMAND")]
    verify: Option<String>,
    /// Completion criteria for one delegate --write task. Requires --verify on a clean reconstruction of the patch.
    #[arg(long)]
    acceptance: Option<String>,
    /// For verify: check this ended run's result with an independent account/model.
    #[arg(long, value_name = "RUN")]
    of: Option<String>,
    /// You agree to pay for this run; for your own scripts, where no question can be
    /// asked. An agent has to leave this to the user.
    #[arg(long)]
    paid: bool,
    /// Only show which provider, model and effort would be used.
    #[arg(long)]
    dry_run: bool,
    /// Inspect individual model routes without starting any worker.
    #[arg(long, requires = "dry_run")]
    candidates: bool,
    /// balanced, prefer-local, local-only, subscription-only or quality-first.
    #[arg(long)]
    preference: Option<String>,
    /// Short non-sensitive category for matching observed outcomes.
    #[arg(long)]
    task_kind: Option<String>,
    /// Require the previewed account, model, effort and configuration.
    #[arg(long, requires = "model")]
    route_id: Option<String>,
}

/// One of these words, as the core's own type reads it.
fn one_of<T: serde::de::DeserializeOwned + Clone + Send + Sync + 'static>(
    words: &'static [&'static str],
) -> impl TypedValueParser<Value = T> {
    PossibleValuesParser::new(words)
        .map(|w| serde_json::from_value(w.replace('-', "_").into()).expect("a listed word"))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.command.is_some() && cli.open.given() {
        let text = "--new, --session, --view and --takeover open a session: `oms --view`, \
                    or `oms cli --view ACCOUNT`";
        return fail(&Failure::invalid(text));
    }
    let command = match cli.command {
        Some(Command::Limit {
            threads,
            command,
            wait,
        }) => {
            if cli.json {
                let text = "oms limit has no --json: the program's output is its own";
                return fail(&Failure::invalid(text));
            }
            if command.first().is_none_or(|program| program.is_empty()) {
                return fail(&Failure::invalid("oms limit needs a program after --"));
            }
            return fail(&oms_core::resources::launch(command, threads, wait));
        }
        Some(Command::Cli {
            open,
            account,
            args,
        }) => return fail(&session::account(&account, &open, &args)),
        Some(Command::Reserve { require, command }) => {
            return fail(&session::reserve(&require, &command));
        }
        Some(command) => command,
        None => return fail(&session::pi(&cli.open)),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let outcome = match &runtime {
        Ok(runtime) => runtime.block_on(guarded(command, cli.json)),
        Err(e) => Err(Failure::invalid(e.to_string())),
    };
    if let Ok(runtime) = runtime {
        // A read of stdin may still be blocked; do not wait for it.
        runtime.shutdown_background();
    }
    outcome.unwrap_or_else(|e| fail(&e))
}

fn fail(e: &Failure) -> ExitCode {
    eprintln!("oms: {e}");
    ExitCode::FAILURE
}

async fn stop_signal() {
    let _listening = Listening::new();
    let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
        _ = hup.recv() => {}
    }
    STOPPING.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Commands waiting in [`stop_signal`] now, and whether one of them got its signal.
/// Such a command ends its own way, stopping its run first; set before the count
/// goes down, so one of the two always shows it.
static LISTENING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How long a command that ends its own way gets before helpers are ended for it.
const OWN_WAY: Duration = Duration::from_secs(20);

struct Listening;

impl Listening {
    fn new() -> Self {
        LISTENING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        LISTENING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Whether a command handles the stop signal itself.
fn own_way() -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    STOPPING.load(SeqCst) || LISTENING.load(SeqCst) > 0
}

/// A command that is not the core: a stop signal first ends the probes and helpers
/// it started, which run in groups of their own and would outlive it. A command that
/// waits for the signal itself (`run`, `on` ...) ends its own way and is
/// only helped along by a second signal or after [`OWN_WAY`]. The signals are awaited
/// on a thread of their own, which a command that blocks its thread does not hold up. The core stops on
/// these signals, and the runtime drops what it was still asking, groups and all.
async fn guarded(command: Command, json: bool) -> Result<ExitCode> {
    if !matches!(
        command,
        Command::Serve | Command::Mcp | Command::Pane { .. } | Command::Sandbox { .. }
    ) {
        let (ready, listening) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let watch = async move {
                let signals = (
                    signal(SignalKind::terminate()),
                    signal(SignalKind::interrupt()),
                    signal(SignalKind::hangup()),
                );
                let (Ok(mut term), Ok(mut int), Ok(mut hup)) = signals else {
                    let _ = ready.send(());
                    return;
                };
                let _ = ready.send(());
                let number = tokio::select! {
                    _ = term.recv() => 15,
                    _ = int.recv() => 2,
                    _ = hup.recv() => 1,
                };
                if own_way() {
                    tokio::select! {
                        _ = term.recv() => {}
                        _ = int.recv() => {}
                        _ = hup.recv() => {}
                        () = tokio::time::sleep(OWN_WAY) => {}
                    }
                }
                oms_core::process::end_helpers();
                std::process::exit(128 + number);
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(runtime) = runtime {
                runtime.block_on(watch);
            }
        });
        let _ = listening.recv();
    }
    run(command, json).await
}

/// The runs of this project, recovered, and what `cancel` named as it was before that.
async fn open_manager(
    cancel: Option<&str>,
) -> Result<(std::sync::Arc<Manager>, Option<RunRecord>)> {
    let manager = Manager::open(None)?;
    // First: the recovery starts one again that waited for a reset when its core died.
    let cancelled = cancel.map(|id| manager.cancel(id)).transpose()?;
    let (_, settled) = manager.recover()?;
    settled.await.map_err(std::io::Error::from)??;
    Ok((manager, cancelled))
}

/// `work`, unless a signal to stop comes first.
async fn interruptible(work: impl Future<Output = Result<ExitCode>>) -> Result<ExitCode> {
    tokio::select! {
        done = work => done,
        () = stop_signal() => Ok(ExitCode::from(130)),
    }
}

/// How long systemd gets to answer, and how often a command looks whether it has left
/// something for the timer.
const LEFT: Duration = Duration::from_secs(5);

/// `work`, and the timer for what then still runs elsewhere or has results to bring.
async fn followed(work: impl Future<Output = Result<ExitCode>>) -> Result<ExitCode> {
    // Early too, as a command may be killed later. It goes on meanwhile.
    let asking = std::cell::Cell::new(false);
    let early = async {
        tokio::time::sleep(LEFT).await;
        while waits().await.is_none() {
            tokio::time::sleep(LEFT).await;
        }
        asking.set(true);
        rearm().await;
        asking.set(false);
        std::future::pending::<()>().await
    };
    let done = tokio::select! {
        done = work => done,
        () = early => unreachable!("it never ends"),
    };
    if let Some(id) = waits().await {
        let silent = "systemd did not answer yet";
        let why = match asking.get() {
            // That request goes on without this process.
            true => Some(silent.into()),
            false => {
                let armed = tokio::time::timeout(LEFT, rearm()).await;
                armed.unwrap_or_else(|_| Some(silent.into()))
            }
        };
        if let Some(why) = why {
            eprintln!(
                "[no timer follows what runs there ({why}); an open Pi or `oms attach {id}` does]"
            );
        }
    }
    done
}

/// The first remote run that somebody has to look at later.
async fn waits() -> Option<String> {
    let first = tokio::task::spawn_blocking(|| {
        let store = Store::open(&Paths::from_env().ok()?.state).ok()?;
        let mut all = remote::followed(&store).into_iter();
        Some(all.find(|f| f.next_secs.is_some())?.id)
    });
    first.await.ok()?
}

async fn rearm() -> Option<String> {
    let arm = tokio::task::spawn_blocking(|| {
        let store = Store::open(&Paths::from_env().ok()?.state).ok()?;
        schedule::rearm(&store)
    });
    arm.await.ok()?
}

async fn run(command: Command, json: bool) -> Result<ExitCode> {
    let show = |value: serde_json::Value| say!("{value:#}");
    match command {
        Command::Serve => {
            rpc::serve(tokio::io::stdin(), tokio::io::stdout(), stop_signal()).await?;
        }
        Command::Mcp => {
            mcp::serve(tokio::io::stdin(), tokio::io::stdout(), stop_signal()).await?;
        }
        Command::Team(verb) => return ai::run_team(&open_manager(None).await?.0, verb, json).await,
        Command::Memory(verb) => {
            return ai::run_memory(&open_manager(None).await?.0, verb, json).await;
        }
        Command::Board { verb } => board::run(verb, json).await?,
        Command::Job(args) => return ai::run_job(&open_manager(None).await?.0, args, json).await,
        Command::Changes(args) => {
            return ai::run_changes(&open_manager(None).await?.0, args, json).await;
        }
        Command::Limit { .. } => unreachable!("handled before starting the runtime"),
        Command::Pane { socket } => pane::show(&socket).await?,
        Command::Statusline {
            set,
            unset,
            no_suggestions,
            dry_run,
        } if set || unset => {
            let paths = Paths::from_env()?;
            let program = set.then(std::env::current_exe).transpose()?;
            let said = statusline::configure(&paths, program.as_deref(), dry_run, no_suggestions)?;
            for line in said {
                say!("{line}");
            }
        }
        Command::Statusline { .. } => {
            let mut text = Vec::new();
            std::io::stdin().take(1 << 20).read_to_end(&mut text)?;
            let input: serde_json::Value = serde_json::from_slice(&text)
                .map_err(|e| Failure::invalid(format!("no session state on input: {e}")))?;
            let columns = std::env::var("COLUMNS").ok();
            let width = statusline::width(&input, columns.as_deref());
            say!("{}", statusline::line(&input, width, oms_core::now()).await);
        }
        Command::Sandbox { dir, write } => {
            let paths = Paths::from_env()?;
            let cfg = oms_core::config::Config::load(&paths)?;
            let bwrap = write
                .then(|| oms_core::provider::find_program(None, "bwrap"))
                .flatten();
            let env =
                oms_core::provider::pi::worker_env(&cfg, &paths.state, &dir, bwrap.as_deref());
            say!(
                "{}",
                json!(
                    env.into_iter()
                        .collect::<std::collections::BTreeMap<_, _>>()
                )
            );
        }
        Command::Cli { .. } | Command::Reserve { .. } => unreachable!("handled in main"),
        Command::Ci {
            follow,
            issue,
            reviewer,
            reviews,
            now,
            pr,
            timeout,
            every,
        } => {
            let timeout = Duration::from_secs(timeout.min(7 * 24 * 60) * 60);
            let cwd = std::env::current_dir()?;
            let asked = ci::Asked {
                follow,
                issue,
                reviewer,
                every: Duration::from_secs(every.clamp(1, 3600)),
                reviews,
                timeout,
                now,
                pr,
            };
            // Dropped, it takes a `gh` that still waits with it.
            return interruptible(ci::follow(&cwd, asked)).await;
        }
        Command::Storage {
            ref machine,
            ref project,
            size,
        }
        | Command::Cleanup {
            ref machine,
            ref project,
            size,
            ..
        } => {
            let plan = matches!(command, Command::Cleanup { .. });
            let asked = oms_core::remote::storage::Asked {
                machine: machine.as_deref(),
                project: project.as_deref(),
                size,
                remove: matches!(command, Command::Cleanup { yes: true, .. }),
            };
            // Dropped, it closes the connection; a removal there finishes by itself.
            return interruptible(storage::run(asked, plan, json)).await;
        }
        Command::Jobs(args) => return interruptible(clusters::run(args, json)).await,
        Command::Sessions => sessions(json),
        Command::Schedule { what } => return later(what).await,
        Command::Projects { what, with } => return projects(json, what, &with).await,
        #[cfg(feature = "web")]
        Command::Web(web) => return web::run(web, json).await,
        Command::Status {
            usage: true,
            request,
            by,
            days,
        } => return usage(json, by, days, request),
        // Dropped, it closes the connection. What runs there goes on.
        Command::On { .. } | Command::Attach { .. } => {
            return followed(interruptible(on::run(command, json))).await;
        }
        Command::Machines { .. } => return interruptible(on::run(command, json)).await,
        Command::Status { .. } | Command::Doctor { .. } => {
            let deep = match command {
                Command::Doctor { deep } => Some(deep),
                _ => None,
            };
            let full = deep.is_some();
            let (manager, _) = open_manager(None).await?;
            let paths = Paths::from_env()?;
            let (providers, tools) = tokio::join!(providers(&manager, deep), async {
                match deep {
                    Some(deep) => doctor::tools(&paths, &manager.cfg.network.tailscale, deep).await,
                    None => Vec::new(),
                }
            });
            let mut live = manager.list(None, usize::MAX)?;
            let compat = if full {
                doctor::compat(&manager, &providers, &live)
            } else {
                Vec::new()
            };
            live.retain(|r| r.status.is_live());
            if json {
                let mut all = json!({"providers": providers, "running": views(&live),
                    "config": paths.config_file(), "state": paths.state});
                if full {
                    all["scope"] = json!(manager.cfg.worker_scope());
                    all["tools"] = tools.iter().map(doctor::Tool::json).collect();
                    all["compatibility"] = compat.iter().map(doctor::Compat::json).collect();
                }
                show(all);
                return Ok(ExitCode::SUCCESS);
            }
            if full {
                say!("{}", manager.cfg.worker_scope());
            }
            let wide = providers.iter().map(|p| p.id.len()).max().unwrap_or(0);
            let small = narrow::width().filter(|_| !full);
            for p in &providers {
                if let Some(width) = small {
                    say!("{}", narrow::cut(&provider_short(p), width));
                    continue;
                }
                say!("{}", provider_line(p, wide.max(8)));
                if let Some(note) = unanswered(p).filter(|_| !full) {
                    say!("         note: {note}");
                }
                if full {
                    match (&p.program, &p.version) {
                        (Some(path), Some(version)) => {
                            say!("         {} ({version})", path.display());
                        }
                        (Some(path), None) => say!("         {}", path.display()),
                        _ => {}
                    }
                    let home = manager.cfg.login(&p.id)?.account.home;
                    let home = home.map(|h| format!(" from {}", h.display()));
                    if p.account.is_some() || home.is_some() {
                        let account = p.account.as_deref().map(|a| format!(" #{a}"));
                        say!(
                            "         account{}{}",
                            account.unwrap_or_default(),
                            home.unwrap_or_default()
                        );
                    }
                    p.notes.iter().for_each(|n| say!("         note: {n}"));
                    if let Some(line) = capabilities(p) {
                        say!("         can {line}");
                    }
                    let lines = compat.iter().filter(|c| c.id() == p.id);
                    lines
                        .flat_map(doctor::Compat::lines)
                        .for_each(|l| say!("         {l}"));
                    if deep == Some(false) && p.installed() {
                        let ago = oms_core::now() - p.checked_at;
                        let read = if p.checked_at == 0 {
                            "not read yet".into()
                        } else {
                            format!("read {} ago", cluster::span(ago.max(0)))
                        };
                        say!("         {read}; `oms status` asks it now");
                    }
                }
            }
            say!("\n{} running", live.len());
            live.iter().for_each(|r| say!("{}", fitted(r, small)));
            if full {
                let file = paths.config_file();
                let state = if file.exists() {
                    ""
                } else {
                    " (absent, defaults apply)"
                };
                say!(
                    "\nconfig  {}{state}\nstate   {}",
                    file.display(),
                    paths.state.display()
                );
                let b = &manager.cfg.billing;
                say!(
                    "billing metered_api={} credit_overage={} paid_fallback={} \
                     paid_confirmation={} strict_no_overage={}",
                    manager.cfg.metered_allowed(),
                    b.allow_credit_overage,
                    b.allow_paid_fallback,
                    b.require_paid_confirmation,
                    b.strict_no_overage
                );
                let names = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok());
                let keys = billing::ignored_metered_env(names);
                if !keys.is_empty() && !manager.cfg.metered_allowed() {
                    say!("kept from workers: {}", keys.join(", "));
                }
                say!("\nTools");
                tools.iter().for_each(|t| say!("{}", t.line()));
            }
        }
        Command::Models {
            attempt: Some(model),
            skills,
            load,
            ..
        } => {
            let (manager, _) = open_manager(None).await?;
            let Some(done) = attempt::run(&manager, &model, skills, load).await? else {
                return Ok(ExitCode::from(130));
            };
            let good = done.iter().all(|step| step["ok"] == true);
            if json {
                show(json!(done));
            } else {
                for step in &done {
                    let text = |key: &str| step[key].as_str().unwrap_or_default().to_owned();
                    let how = if step["ok"] == true { "ok" } else { "failed" };
                    say!("{:<7} {how} {}", text("kind"), text("why"));
                }
            }
            return Ok(ExitCode::from(u8::from(!good)));
        }
        Command::Models { provider, all, .. } => {
            let (manager, _) = open_manager(None).await?;
            let wanted = match &provider {
                Some(id) => {
                    manager.cfg.login(id)?;
                    vec![id.as_str()]
                }
                None => manager.ids(),
            };
            let providers = manager.statuses(&wanted, false).await;
            if json {
                show(json!(
                    providers
                        .iter()
                        .map(|p| json!({"provider": p.id,
                    "source": p.models_source, "models": p.models}))
                        .collect::<Vec<_>>()
                ));
                return Ok(ExitCode::SUCCESS);
            }
            let shelves = oms_core::catalog::shelves(&providers, &manager.cfg, oms_core::now());
            let wide = providers.iter().map(|p| p.id.len()).max().unwrap_or(0);
            for p in &providers {
                say!("{}", provider_line(p, wide));
                if let Some(shelf) = shelves.iter().find(|s| s.id == p.id) {
                    let lines = if all { &shelf.all } else { &shelf.lines };
                    lines.iter().for_each(|l| say!("{l}"));
                }
            }
            if !all && shelves.iter().any(|s| s.lines.len() < s.all.len()) {
                say!("\n`oms models --all` lists each current model separately.");
            }
        }
        Command::Run(args) => return start(&open_manager(None).await?.0, args, json).await,
        Command::Agents { limit } => {
            let (manager, _) = open_manager(None).await?;
            let runs = manager.list(None, limit)?;
            if json {
                show(json!(views(&runs)));
            } else {
                let small = narrow::width();
                runs.iter().for_each(|r| say!("{}", fitted(r, small)));
            }
        }
        Command::Watch { id } => watch(&open_manager(None).await?.0, id).await?,
        Command::Result {
            id,
            recheck: Some(command),
            base,
            mut after,
            ..
        } => {
            let (manager, _) = open_manager(None).await?;
            let cwd = std::env::current_dir()?;
            after.push(id);
            let (cancel, stop) = tokio::sync::watch::channel(false);
            let check = manager.recheck(&cwd, after, base.as_deref(), &command, stop);
            tokio::pin!(check);
            let result = tokio::select! {
                done = &mut check => done?,
                () = stop_signal() => {
                    cancel.send_replace(true);
                    // Let checkout cleanup finish even when the check is cancelled.
                    let _ = check.await;
                    return Ok(ExitCode::from(130));
                }
            };
            let good = result.verified.passed && result.current;
            if json {
                show(json!(result));
            } else {
                say!(
                    "{} on {} (tree {}) produced tree {}",
                    result.ids.join(" + "),
                    result.head,
                    result.base_tree,
                    result.result_tree
                );
                if !result.changed_base.is_empty() {
                    say!("Changed base for {}", result.changed_base.join(", "));
                }
                if !result.current {
                    say!("The base changed during the check. The result is stale.");
                }
                let state = if result.verified.passed {
                    "passed"
                } else {
                    "failed"
                };
                say!(
                    "Isolated check {state}. No files applied.\n{}",
                    scrub::visible(&result.verified.tail, true)
                );
                if let Some(hint) = result.verified.hint {
                    say!("{}", scrub::visible(&hint, false));
                }
            }
            return Ok(if good {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        Command::Result {
            id,
            transcript: true,
            offset,
            ..
        } => {
            let (manager, _) = open_manager(None).await?;
            let run = manager.get(&id)?;
            let (text, next) = manager.store.transcript(&id, offset, PART)?;
            if json {
                show(json!({"run": rpc::view(&run), "text": text, "next": next}));
            } else {
                say!("{}", run_line(&run));
                say!(
                    "{}",
                    match offset {
                        None => format!("{text}\n[the end so far; --offset 0 is the beginning]"),
                        Some(_) if text.is_empty() => "[nothing after this offset]".into(),
                        Some(_) => format!("{text}\n[continue with --offset {next}]"),
                    }
                );
            }
        }
        Command::Result {
            id,
            files: Some(page),
            ..
        } => {
            let (manager, _) = open_manager(None).await?;
            let run = manager.get(&id)?;
            let (text, next) = manager.store.review_files(&id, page)?;
            if json {
                show(json!({"run":rpc::view(&run),"text":text,"next_page":next}));
            } else {
                say!("{text}");
                if let Some(next) = next {
                    say!("next page: oms result {id} --files {next}");
                }
            }
        }
        Command::Result { id, patch, .. } => {
            let (manager, _) = open_manager(None).await?;
            let run = manager.get(&id)?;
            let text = manager.store.result(&id)?;
            if run.goal().is_some() && !patch {
                let verification = oms_core::goal::evidence(&manager, &run).await;
                if json {
                    show(
                        json!({"run": rpc::view(&run), "text": text, "verification": verification}),
                    );
                } else {
                    report(&run, &text);
                    say!(
                        "goal evidence: {verification:?} — {}",
                        verification.reason()
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }
            match &run.patch {
                _ if json => show(json!({"run": rpc::view(&run), "text": text})),
                Some(path) if patch => {
                    // Bytes: a patch need not be UTF-8.
                    std::io::Write::write_all(&mut std::io::stdout(), &std::fs::read(path)?)?;
                }
                None if patch => return Err(Failure::invalid("this run has no patch")),
                _ => report(&run, &text),
            }
        }
        Command::Cancel { id } => {
            let (_manager, cancelled) = open_manager(Some(&id)).await?;
            say!(
                "{}",
                if cancelled.is_some_and(|run| run.status.is_live()) {
                    "cancelling"
                } else {
                    "already finished"
                }
            );
        }
        Command::Verdict { id, verdict } => {
            let (manager, _) = open_manager(None).await?;
            manager.judge(&id, verdict)?;
            say!("recorded for {id}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// For `status` and `doctor --deep` read now, each as long as `doctor` waits; for `doctor`
/// as a session read them last.
async fn providers(manager: &Manager, deep: Option<bool>) -> Vec<Status> {
    let ids = manager.ids();
    if deep == Some(false) {
        return ids
            .iter()
            .filter_map(|id| manager.kept_status(id))
            .collect();
    }
    if deep.is_none() {
        return manager.statuses(&ids, true).await;
    }
    let one = async |id: &str| {
        // Each as long as its own reading may take.
        let most = manager.read_limit(id) + Duration::from_secs(1);
        let read = tokio::time::timeout(most, manager.statuses(&[id], true)).await;
        let late = || {
            let mut kept = manager.kept_status(id)?;
            let secs = most.as_secs();
            kept.notes
                .push(format!("its CLI did not answer within {secs} s"));
            Some(kept)
        };
        read.ok().and_then(|mut all| all.pop()).or_else(late)
    };
    let all = oms_core::runs::together(ids.iter().map(|id| one(id))).await;
    all.into_iter().flatten().collect()
}

async fn start(manager: &std::sync::Arc<Manager>, args: Run, json: bool) -> Result<ExitCode> {
    let task = if args.task == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    } else {
        args.task
    };
    let mut req = RunRequest {
        requirements: oms_core::types::Requirements {
            preference: args
                .preference
                .map(|p| {
                    serde_json::from_value(serde_json::Value::String(p))
                        .map_err(|e| Failure::invalid(e.to_string()))
                })
                .transpose()?,
            task_kind: args.task_kind,
            route_id: args.route_id,
        },
        action: args.action,
        task,
        cwd: std::env::current_dir()?.display().to_string(),
        provider: args.provider,
        model: args.model,
        effort: args.effort,
        profile: args.profile,
        mode: args.write.then_some(Mode::Write),
        timeout_secs: args.timeout,
        continue_run: args.continue_run,
        base: args.base,
        verify: args.verify,
        acceptance: args.acceptance,
        of: args.of,
        session: Some("cli".into()),
        ..Default::default()
    };
    if args.candidates {
        say!("{:#}", manager.routes(&req).await?);
        return Ok(ExitCode::SUCCESS);
    }
    if args.dry_run {
        let plan = match manager.route(&req).await {
            Ok((plan, _)) => plan,
            Err(e) => {
                // Looking costs nothing; the reasons say that the run would.
                req.paid = Some(agreed(e, true)?);
                manager.route(&req).await?.0
            }
        };
        if json {
            say!("{:#}", plan.json());
            return Ok(ExitCode::SUCCESS);
        }
        for c in plan.candidates(0, &[]) {
            say!("{}", c.line());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let started = match manager.start(req.clone()).await {
        Err(e) => {
            req.paid = Some(agreed(e, args.paid)?);
            manager.start(req).await?
        }
        Ok(started) => started,
    };
    let id = started.run.id;
    eprintln!("run {id}");
    // A used-up plan holds it until its reset, which can be hours away.
    let waits = async {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Some(at) = manager.get(&id).ok().and_then(|r| r.resume_at) {
                let left = billing::span(at - oms_core::now());
                eprintln!("run {id} waits for its plan to reset in {left}; Ctrl-C cancels it");
                std::future::pending::<()>().await;
            }
        }
    };
    let run = tokio::select! {
        run = manager.wait(&id) => run?,
        () = waits => unreachable!("it never ends"),
        () = stop_signal() => {
            manager.shutdown().await;
            manager.get(&id)?
        }
    };
    let text = manager.store.result(&id)?;
    if json {
        say!("{:#}", json!({"run": rpc::view(&run), "text": text}));
    } else {
        report(&run, &text);
    }
    Ok(match run.status {
        RunStatus::Succeeded if run.acceptance.is_none() || run.check_satisfied() => {
            ExitCode::SUCCESS
        }
        RunStatus::Cancelled => ExitCode::from(130),
        _ => ExitCode::FAILURE,
    })
}

/// The account of a refused run if only consent is missing and the user gives it.
/// Naming the account is not consent: an agent with a shell can type that too.
fn agreed(refusal: Failure, already: bool) -> Result<String> {
    let Some(paid) = refusal.paid.as_ref() else {
        return Err(refusal);
    };
    if !already {
        if !session::can_ask() {
            return Err(refusal);
        }
        eprint!(
            "{} ({}) is {}. Pay for this run on {:?}? [y/N] ",
            paid.account, paid.provider, paid.cost, paid.model
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            let text = "not agreed, so nothing was started";
            return Err(Failure::new(FailureKind::Cancelled, text));
        }
    }
    Ok(paid.account.clone())
}

async fn watch(manager: &Manager, id: Option<String>) -> Result<()> {
    let mut offsets = std::collections::BTreeMap::new();
    loop {
        let runs: Vec<RunRecord> = match &id {
            Some(id) => vec![manager.get(id)?],
            None => manager.list(None, 50)?,
        };
        // `more`: something was printed, so the next page may be waiting.
        let (mut live, mut more) = (false, false);
        // A command on another computer has no output here; `attach` follows it.
        for run in runs.iter().filter(|r| r.action != Action::Remote) {
            live |= run.status.is_live();
            if !run.status.is_live() && !offsets.contains_key(&run.id) && id.is_none() {
                continue;
            }
            let offset = offsets.entry(run.id.clone()).or_insert(0);
            let (text, next) = manager.store.transcript(&run.id, Some(*offset), PAGE)?;
            *offset = next;
            more |= !text.is_empty();
            text.lines()
                .for_each(|l| say!("{} {l}", &run.id[run.id.len() - 6..]));
        }
        if !live && !more {
            return Ok(());
        }
        let pause = Duration::from_millis(if more { 0 } else { 500 });
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = stop_signal() => return Ok(()),
        }
    }
}

fn views(runs: &[RunRecord]) -> Vec<serde_json::Value> {
    runs.iter().map(rpc::view).collect()
}

/// Why a provider shows nothing: `status` has no room for other notes.
fn unanswered(p: &Status) -> Option<&str> {
    p.notes
        .iter()
        .map(String::as_str)
        .find(|n| n.contains("did not answer within"))
}

/// What OMS can do with it, by level; unsupported is left out, never shown as more.
fn capabilities(p: &Status) -> Option<String> {
    use oms_core::provider::Support::*;
    let parts: Vec<_> = [
        (Verified, "verified"),
        (Supported, "supported"),
        (Experimental, "experimental"),
        (Unavailable, "unavailable"),
        (Unknown, "unknown"),
    ]
    .iter()
    .filter_map(|(level, word)| {
        let names = p.capabilities.iter().filter(|(_, s)| s == level);
        let names: Vec<_> = names.map(|(c, _)| c.id()).collect();
        (!names.is_empty()).then(|| format!("{word}: {}", names.join(" ")))
    })
    .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// A provider refusal is not a measured percentage of a plan.
fn window(w: &oms_core::quota::Window) -> String {
    if w.cause().is_some() {
        format!("{} blocked", w.id)
    } else {
        format!("{} {}", w.id, billing::left(w.used_percent))
    }
}

/// Whether the plan has room left and a refusal beside its limits, which is named with
/// them, is why nothing runs.
fn refused(p: &Status) -> bool {
    let windows = p.quota.as_ref().map_or(&[][..], |q| &q.windows);
    let full = |w: &oms_core::quota::Window| {
        let open = w.resets_at.is_none_or(|at| at > oms_core::now());
        open && w.cause().is_none() && w.used_percent >= 100.0
    };
    windows.iter().any(|w| w.cause().is_some()) && !windows.iter().any(full)
}

fn provider_line(p: &Status, wide: usize) -> String {
    if !p.installed() {
        return format!("{:<wide$} not installed", p.id);
    }
    let auth = match p.auth {
        Auth::Ok => "logged in",
        Auth::Required => "login required",
        Auth::Unknown => "login unknown",
    };
    let billing = match p.billing {
        Billing::Subscription => "subscription",
        Billing::Metered => "METERED API",
        Billing::Unknown => "billing unknown",
        Billing::Local => "local",
    };
    let state = match p.state {
        State::Exhausted if !refused(p) => ", PLAN USED UP",
        State::QuotaStale => ", reading is old",
        _ => "",
    };
    let quota = match &p.quota {
        None => "quota unknown".into(),
        Some(q) => {
            let windows: Vec<_> = q.windows.iter().map(window).collect();
            let credits = match q.overage {
                Overage::Disabled => ", credits off",
                Overage::Enabled => ", account has credits",
                Overage::Unknown => ", credits unknown",
            };
            format!("left: {}{credits}", windows.join(" "))
        }
    };
    let plan = p
        .plan
        .as_deref()
        .map(|p| format!(" ({p})"))
        .unwrap_or_default();
    format!("{:<wide$} {auth}, {billing}{plan}, {quota}{state}", p.id)
}

fn run_line(r: &RunRecord) -> String {
    let until = r.finished_at.unwrap_or_else(oms_core::now);
    let name = |v: serde_json::Value| v.as_str().unwrap_or("?").to_string();
    let (provider, model) = match r.action {
        Action::Job => {
            let command = r.name.as_ref().unwrap_or(&r.task);
            let line = command.lines().next().unwrap_or("");
            (
                Some(scrub::middle(line, 60).into_owned()),
                Some(String::new()),
            )
        }
        Action::Remote => {
            let line = r.task.lines().next().unwrap_or("");
            let machine = r.remote.as_ref().map(|w| w.machine.clone());
            (machine, Some(scrub::middle(line, 60).into_owned()))
        }
        _ => (r.provider.clone(), r.model.clone()),
    };
    // A remote run names its project, not a directory here.
    let place = |dir: &Path| oms_core::projects::place(dir).0;
    let root = place(Path::new(&r.cwd));
    let away = std::env::current_dir().is_ok_and(|here| place(&here) != root);
    let project = root.file_name().filter(|_| away);
    let project = project.map(|p| format!("[{}] ", scrub::visible(&p.to_string_lossy(), false)));
    format!(
        "{} {:<11} {:<8} {}{} {} {}s  {}",
        r.id,
        name(json!(r.status)),
        name(json!(r.action)),
        project.unwrap_or_default(),
        provider.as_deref().unwrap_or("-"),
        model.as_deref().unwrap_or("-"),
        until - r.started_at.unwrap_or(r.created_at),
        r.error
            .as_ref()
            .map(ToString::to_string)
            .or(r.activity.clone())
            .unwrap_or_default()
    )
}

/// A run in one line of `width` at most, when the terminal is narrow: what it is
/// and how it stands, then what it does or why it failed.
fn fitted(r: &RunRecord, width: Option<usize>) -> String {
    let Some(width) = width else {
        return run_line(r);
    };
    let until = r.finished_at.unwrap_or_else(oms_core::now);
    let first = |text: &str| text.lines().next().unwrap_or("").to_string();
    let what = match r.action {
        Action::Job => first(r.name.as_ref().unwrap_or(&r.task)),
        Action::Remote => {
            let machine = r.remote.as_ref().map_or("?", |w| w.machine.as_str());
            format!("{machine}: {}", first(&r.task))
        }
        _ => r.model.clone().or(r.provider.clone()).unwrap_or_default(),
    };
    let said = r
        .error
        .as_ref()
        .map(ToString::to_string)
        .or(r.activity.clone());
    let status = json!(r.status);
    let line = format!(
        "{} {} {} {}{}",
        r.id,
        status.as_str().unwrap_or("?"),
        oms_core::projects::ago(until - r.started_at.unwrap_or(r.created_at)),
        scrub::middle(&what, 60),
        said.map(|s| format!(" · {s}")).unwrap_or_default()
    );
    narrow::cut(&scrub::visible(&line, false), width)
}

/// An account in a few words: what is left, and only what goes wrong besides.
fn provider_short(p: &Status) -> String {
    if !p.installed() {
        return format!("{} not installed", p.id);
    }
    let auth = match p.auth {
        Auth::Ok => None,
        Auth::Required => Some("login required"),
        Auth::Unknown => Some("login unknown"),
    };
    let metered = (p.billing == Billing::Metered).then_some("METERED");
    let left = p
        .quota
        .as_ref()
        .map(|q| q.windows.iter().map(window).collect::<Vec<_>>().join(" "));
    let state = match p.state {
        State::Exhausted if !refused(p) => Some("PLAN USED UP"),
        State::QuotaStale => Some("reading is old"),
        _ => None,
    };
    let parts = [
        auth,
        metered,
        state,
        left.as_deref().filter(|l| !l.is_empty()),
    ];
    let parts: Vec<&str> = parts.into_iter().flatten().collect();
    let details = if parts.is_empty() {
        "limits unknown".into()
    } else {
        parts.join(", ")
    };
    format!("{}  {details}", p.id)
}

fn report(run: &RunRecord, text: &str) {
    let replaced = run.verdict == Some(Verdict::Superseded);
    let pending = run.pending_verify.is_some();
    say!("{}\n", run_line(run));
    if let Some(state) = run.handoff() {
        say!("handoff: {state} (not approval)");
    }
    for scope in run
        .route
        .iter()
        .filter(|note| note.starts_with("review scope: "))
    {
        say!("{scope}\nFile list: oms result {} --files 1", run.id);
    }
    for tried in &run.attempts {
        let model = tried.model.as_deref().map(|m| format!("/{m}"));
        let model = model.unwrap_or_default();
        say!(
            "not used: {}{model}: {}",
            tried.provider,
            tried.error.message
        );
    }
    say!("{}", if text.is_empty() { &run.summary } else { text });
    if let Some(patch) = &run.patch {
        say!(
            "\nchanged: {}\npatch:   {patch}",
            run.changed_files.join(", ")
        );
    }
    if let Some(v) = &run.verified {
        if v.passed {
            say!("verify:  passed: {}", v.command);
        } else {
            say!(
                "verify:  failed ({}): {}\n{}",
                v.exit_code
                    .map_or("no exit code".into(), |c| format!("exit {c}")),
                v.command,
                v.tail,
            );
            if let Some(hint) = &v.hint {
                say!("{hint}");
            }
        }
    }
    if let Some(log) = &run.log {
        say!("\nfull output: {log}");
    }
    if pending && !run.status.is_live() {
        let why = run
            .route
            .iter()
            .find(|r| r.starts_with("verify did not run: "));
        say!("\n{}", why.map_or("verify did not run", String::as_str));
    }
    if let (Some(patch), Some(root)) = (&run.patch, &run.root)
        && !replaced
        && run.of.is_none()
    {
        if run.check_satisfied() {
            say!("apply:   git -C '{root}' apply '{patch}'");
        } else {
            say!("Not offered for applying.");
        }
    }
    for note in run.route.iter().filter(|r| r.starts_with("continues ")) {
        say!("\n{note}");
    }
    let from = run
        .root
        .as_ref()
        .or(run.continues.as_ref().map(|_| &run.cwd));
    if replaced {
        say!("\nsuperseded: a later run took its place");
    } else if let Some(at) = from
        && run.mode == Mode::Write
        && run.action == Action::Delegate
        && (run.status != RunStatus::Succeeded || !run.check_satisfied())
    {
        say!(
            "\ngo on:   cd '{at}' && oms run --continue {} 'what is left'",
            run.id
        );
    }
    if let Some(copy) = run.kept.as_ref().filter(|_| run.left_out.is_empty()) {
        say!("\nnot collected; the changes are in {copy}");
    } else if let Some(copy) = &run.kept {
        say!(
            "\nnot in a patch, or not as written (possible bytecode, repositories, or files Git ignores, refuses or converts): {}\nkept in: {copy}",
            run.left_out.join(", ")
        );
    } else if run.patch.is_none()
        && run.action == Action::Delegate
        && run.mode == Mode::Write
        && run.status == RunStatus::Succeeded
    {
        // Small models sometimes report an edit they never made.
        if run.continues.is_some() {
            say!("\nNo changes remain to apply.");
        } else {
            say!("\nNo file was changed, whatever the report says.");
        }
    }
}

/// `schedule`: the list, a cancel, or the look the timer runs.
async fn later(what: Option<Later>) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let store = Store::open(&paths.state)?;
    let now = oms_core::now();
    match what {
        Some(Later::Startup { remove }) => {
            let path = schedule::startup(&store, remove)?;
            say!(
                "{:#}",
                json!({"startup":!remove,"path":path,"effective":"next systemd user manager start. Boot requires linger"})
            );
        }
        Some(Later::Restore { identity }) => schedule::restore(&store, &identity)?,
        Some(Later::Tick) => {
            // With nothing due it ends here, before any login is read, and of the settings
            // no more than the machines while a remote run is followed.
            if schedule::quiet(&schedule::load(&store)?, now) {
                match remote::next(&store) {
                    Some(0) => {}
                    Some(_) => return Ok(ExitCode::SUCCESS),
                    None => {
                        schedule::settled(&store);
                        return Ok(ExitCode::SUCCESS);
                    }
                }
            }
            let (tx, mut rx) = tokio::sync::mpsc::channel(256);
            tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let manager = Manager::unpaid(Some(tx))?;
            tokio::select! {
                done = schedule::tick(manager.clone()) => done?,
                () = stop_signal() => manager.shutdown().await,
            }
        }
        // The way to stop one from outside Pi.
        Some(Later::Cancel { id }) => {
            let (op, due, approved) = (schedule::Op::Cancel, None, false);
            let ch = schedule::Change {
                id,
                op,
                due,
                approved,
            };
            let s = schedule::update(&store, &ch, now, &schedule::local_offset)?;
            schedule::settled(&store);
            say!("{:#}", json!({"schedule": s}));
        }
        Some(Later::Add(args)) => return ai::run_schedule_add(*args).await,
        Some(Later::Show { id }) => say!("{:#}", ai::schedule_show(&store, &id)?),
        None => {
            let all = schedule::load(&store)?;
            say!(
                "{:#}",
                json!({
                    "schedules": all,
                    "remote": remote::followed(&store),
                    "timer": schedule::timer(&store),
                })
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn usage(json: bool, by: By, days: u16, request: Option<String>) -> Result<ExitCode> {
    let store = oms_core::store::Store::open(&Paths::from_env()?.state)?;
    if let Some(root) = request {
        let summary = oms_core::usage::request::read(&store, &root)?;
        if json {
            say!("{}", json!(summary));
        } else {
            say!("{}", summary.text());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let summary = oms_core::usage::summary(&store, i64::from(days) * 86_400, by);
    if json {
        say!("{}", json!(summary));
    } else {
        say!("{}", oms_core::usage::text(&summary));
    }
    Ok(ExitCode::SUCCESS)
}

async fn projects(json: bool, what: Option<registry::Verb>, with: &[PathBuf]) -> Result<ExitCode> {
    let store = oms_core::store::Store::open(&Paths::from_env()?.state)?;
    if let Some(verb) = what {
        if !with.is_empty() {
            return Err(Failure::invalid(
                "--with is for `oms projects` without a verb",
            ));
        }
        registry::run(&store, verb, json)?;
        return Ok(ExitCode::SUCCESS);
    }
    let here = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let all = if with.is_empty() {
        oms_core::projects::overview(&store, &here, session::sessions(), oms_core::now())
    } else {
        oms_core::projects::linked(&store, &here, session::sessions(), with).await?
    };
    if json {
        say!("{}", json!(all));
    } else if all.is_empty() {
        say!("nothing in the last week");
    } else {
        let small = narrow::width();
        for p in &all {
            let mark = if p.current { "*" } else { " " };
            let (head, root) = (
                format!("{mark} {}  {}", p.name.escape_debug(), p.summary),
                p.root.escape_debug().to_string(),
            );
            match small {
                Some(width) => {
                    say!("{}", narrow::cut(&head, width));
                    say!("    {}", narrow::cut_start(&root, width.saturating_sub(4)));
                }
                None => say!("{head}\n    {root}"),
            }
            let detail = |line: &str| {
                let width = small.unwrap_or(512).saturating_sub(4);
                say!(
                    "    {}",
                    narrow::cut(&line.escape_debug().to_string(), width)
                )
            };
            if let Some(s) = &p.checkout {
                detail(&format!(
                    "{} @ {} · {} edited, {} staged, {} new, {} conflicts",
                    s.branch.as_deref().unwrap_or("detached"),
                    s.commit.as_deref().unwrap_or("unknown"),
                    s.changed,
                    s.staged,
                    s.untracked,
                    s.conflicts
                ));
            }
            if let Some(reason) = &p.checkout_error {
                detail(reason);
            }
            for action in &p.actions {
                detail(&action.line);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn sessions(json: bool) {
    let all = session::sessions();
    if json {
        say!("{}", json!(all));
        return;
    }
    if all.is_empty() {
        say!("no session; oms starts one");
    }
    for s in &all {
        let shown = match s.terminals {
            0 => "not shown".into(),
            1 => "on 1 terminal".into(),
            n => format!("on {n} terminals"),
        };
        let idle = projects::ago(oms_core::now() - s.used_at);
        let (name, directory) = (s.name.escape_debug(), s.directory.escape_debug());
        match narrow::width() {
            Some(width) => {
                say!(
                    "{}",
                    narrow::cut(&format!("{name}  {shown}, {idle} ago"), width)
                );
                let directory = directory.to_string();
                say!(
                    "    {}",
                    narrow::cut_start(&directory, width.saturating_sub(4))
                );
            }
            None => say!("{name}  {shown}, used {idle} ago, {directory}"),
        }
    }
}
