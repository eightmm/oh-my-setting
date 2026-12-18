//! `oms-v2`: the core without Pi. `serve` is what a harness adapter starts.
use clap::{Args, Parser, Subcommand, ValueEnum};
use oms_core::{
    billing,
    config::Paths,
    provider::{Auth, Billing, State, Status},
    quota::Overage,
    rpc,
    runs::Manager,
    schedule::{self, Schedule},
    scrub,
    store::{PAGE, PART, Store},
    types::{
        Action, Failure, FailureKind, Mode, Profile, Result, RunRecord, RunRequest, RunStatus,
        Verdict,
    },
};
use serde_json::json;
use std::{ffi::OsString, io::Read, path::PathBuf, process::ExitCode, time::Duration};
use tokio::signal::unix::{SignalKind, signal};

/// Like `println!`, but a reader that has gone away, as with `| head`, is no panic.
macro_rules! say {
    ($($text:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($text)*);
    }};
}

mod bench;
mod ci;
mod clusters;
mod doctor;
mod on;
mod pane;
mod session;
mod storage;

#[derive(Parser)]
#[command(
    name = "oms-v2",
    version = oms_core::LONG_VERSION,
    about = "Run other coding agents as supervised workers",
    after_help = "Without a command, oms-v2 opens Pi with the OMS extension, inside tmux if there is one. \
                  It then goes on when the terminal closes; run oms-v2 in the same directory or Git worktree, on any \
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
    Status,
    /// Status plus paths, versions and every probe note, for troubleshooting.
    ///
    /// Local and quick: providers as a Pi session last read them. `--deep` asks
    /// each provider's CLI and loads Pi's extensions, and waits longer.
    Doctor {
        #[arg(long)]
        deep: bool,
    },
    /// Models and efforts each provider offers now.
    Models {
        provider: Option<String>,
    },
    /// Run one agent and print its result.
    Run(Run),
    /// Recent runs, newest first.
    Agents {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Follow a run, or every running one, until it ends.
    Watch {
        id: Option<String>,
    },
    /// Print a finished run's full report.
    Result {
        id: String,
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
    Cancel {
        id: String,
    },
    /// Record what became of a result.
    Verdict {
        id: String,
        verdict: Judgement,
    },
    /// Wait for GitHub's checks of the commit checked out here, and say what failed.
    ///
    /// Ends with 0 when they passed. Needs `gh`, logged in.
    Ci {
        /// Go on after that until a review brings something new, or the pull request is closed.
        #[arg(long)]
        reviews: bool,
        /// Look once, without waiting: the checks, failed logs, and every remark and open
        /// thread of the pull request. Ends with 0 only when checks passed and nothing
        /// needs a look; without checks, as in a repository without CI, with 1.
        #[arg(long, conflicts_with = "reviews")]
        now: bool,
        /// A pull request instead: its number here, or https://github.com/OWNER/REPO/pull/N.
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
        machine: String,
        /// Run in this directory there, as it is, instead of on a copy of this project.
        #[arg(long = "in", value_name = "DIRECTORY")]
        within: Option<String>,
        /// Submit it as a Slurm job: what follows is what `sbatch` gets. `attach` waits for it.
        #[arg(long)]
        submit: bool,
        /// Submit although the same job waits or runs already.
        #[arg(long, requires = "submit")]
        again: bool,
        /// One argument is a line for the shell there; several are a program's own.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Return to a command on another machine: its output from the start, until it ends.
    Attach {
        id: String,
        /// Bring these files of its directory here instead; patterns work.
        #[arg(long, value_name = "PATH", conflicts_with = "stop")]
        get: Vec<String>,
        /// End it instead.
        #[arg(long)]
        stop: bool,
        /// Drop its record here. There nothing changes: it goes on if it runs. Of a job
        /// whose record is gone, let a read from before OMS kept when Slurm was asked count.
        #[arg(long, conflicts_with_all = ["get", "stop"])]
        forget: bool,
        /// Seconds between two looks at a job.
        #[arg(long, value_name = "SECONDS", default_value_t = 60, hide = true)]
        every: i64,
    },
    /// Tie a measured number to the code that gave it, and compare it with earlier ones.
    ///
    /// `bench NAME --metric M -- COMMAND` runs it here and reads the last number after
    /// M in its output; with `--from ID` it reads a finished command or job on another
    /// machine. `--kind`, `--set` and `--meta` give the conditions that decide whether
    /// runs compare. `bench NAME` lists the records, `bench` the benchmarks. It ends with
    /// the command's exit code, or 1 if it gave no number.
    Bench(bench::Bench),
    /// Your other machines, and the commands that run there.
    Machines {
        /// Connect to this one now and say what it has, also of GPUs.
        name: Option<String>,
    },
    /// The copies of projects that runs left on your machines, and who used them.
    ///
    /// Nothing there is deleted by itself, since results may lie in them.
    Storage {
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
        #[arg(long)]
        machine: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        size: bool,
        /// Remove them, instead of only saying which.
        #[arg(long)]
        yes: bool,
    },
    /// Your Slurm jobs on every registered cluster, also those OMS did not submit; only read.
    ///
    /// What runs and waits, from squeue, and what ended within --since, from the
    /// accounting. With --gpus it says instead where such a job could go.
    Jobs(clusters::Jobs),
    /// The sessions that go on here, the last used first.
    Sessions,
    /// What you asked to happen later, which you set by asking in Pi; `cancel ID` ends one.
    Schedule {
        #[command(subcommand)]
        what: Option<Later>,
    },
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
    /// Show what Pi draws in a side pane; the extension starts this itself.
    #[command(hide = true)]
    Pane {
        socket: PathBuf,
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
}

#[derive(Subcommand)]
enum Later {
    Cancel {
        id: String,
    },
    /// Fire what is due; the schedules' timer runs this.
    #[command(hide = true)]
    Tick,
}

#[derive(Args)]
struct Run {
    /// The task, or `-` to read it from stdin.
    task: String,
    #[arg(long, value_enum, default_value_t = What::Ask)]
    action: What,
    #[arg(long)]
    provider: Option<String>,
    #[arg(long, requires = "provider")]
    model: Option<String>,
    #[arg(long)]
    effort: Option<String>,
    #[arg(long, value_enum)]
    profile: Option<Depth>,
    /// Let the agent change files in a disposable copy; returns a patch.
    #[arg(long)]
    write: bool,
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// Follow up on an earlier read-only run.
    #[arg(long = "continue", value_name = "RUN")]
    continue_run: Option<String>,
    /// Review everything since this commit or branch, not only uncommitted changes;
    /// `A..B` between two states, `A...B` for B since it parted from A.
    #[arg(long, value_name = "REF")]
    base: Option<String>,
    /// With --write: run this command in the copy afterwards and mark the patch.
    #[arg(long, value_name = "COMMAND", requires = "write")]
    verify: Option<String>,
    /// You agree to pay for this run; for your own scripts, where no question can be
    /// asked. An agent has to leave this to the user.
    #[arg(long)]
    paid: bool,
    /// Only show which provider, model and effort would be used.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum What {
    Ask,
    Delegate,
    Review,
    Verify,
}
#[derive(Clone, Copy, ValueEnum)]
enum Depth {
    Fast,
    Balanced,
    Deep,
}
#[derive(Clone, Copy, ValueEnum)]
enum Judgement {
    Accepted,
    PartiallyAccepted,
    Rejected,
    Superseded,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.command.is_some() && cli.open.given() {
        let text = "--new, --session, --view and --takeover open a session: `oms-v2 --view`, \
                    or `oms-v2 cli --view ACCOUNT`";
        return fail(&Failure::invalid(text));
    }
    let command = match cli.command {
        Some(Command::Cli {
            open,
            account,
            args,
        }) => return fail(&session::account(&account, &open, &args)),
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
    eprintln!("oms-v2: {e}");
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
/// waits for the signal itself (`run`, `bench`, `on` ...) ends its own way and is
/// only helped along by a second signal or after [`OWN_WAY`]. The signals are awaited
/// on a thread of their own, which a command that blocks its thread does not hold up. The core stops on
/// these signals, and the runtime drops what it was still asking, groups and all.
async fn guarded(command: Command, json: bool) -> Result<ExitCode> {
    if !matches!(
        command,
        Command::Serve | Command::Pane { .. } | Command::Sandbox { .. }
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

async fn run(command: Command, json: bool) -> Result<ExitCode> {
    if let Command::Serve = command {
        rpc::serve(tokio::io::stdin(), tokio::io::stdout(), stop_signal()).await?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Pane { socket } = &command {
        pane::show(socket).await?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Sandbox { dir, write } = &command {
        let paths = Paths::from_env()?;
        let cfg = oms_core::config::Config::load(&paths)?;
        let bwrap = write
            .then(|| oms_core::provider::find_program(None, "bwrap"))
            .flatten();
        let env = oms_core::provider::pi::worker_env(&cfg, &paths.state, dir, bwrap.as_deref());
        say!(
            "{}",
            json!(
                env.into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>()
            )
        );
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Ci {
        reviews,
        now,
        pr,
        timeout,
        every,
    } = command
    {
        let timeout = Duration::from_secs(timeout.saturating_mul(60));
        let cwd = std::env::current_dir()?;
        let asked = ci::Asked {
            every: Duration::from_secs(every.max(1)),
            reviews,
            timeout,
            now,
            pr,
        };
        // Dropped, it takes a `gh` that still waits with it.
        return tokio::select! {
            done = ci::follow(&cwd, asked) => done,
            () = stop_signal() => Ok(ExitCode::from(130)),
        };
    }
    if let Command::Bench(args) = command {
        // Dropped, it ends the command that runs here.
        return tokio::select! {
            done = bench::run(args, json) => done,
            () = stop_signal() => Ok(ExitCode::from(130)),
        };
    }
    if let Command::Storage {
        machine,
        project,
        size,
    }
    | Command::Cleanup {
        machine,
        project,
        size,
        ..
    } = &command
    {
        let plan = matches!(command, Command::Cleanup { .. });
        let asked = oms_core::remote::storage::Asked {
            machine: machine.as_deref(),
            project: project.as_deref(),
            size: *size,
            remove: matches!(command, Command::Cleanup { yes: true, .. }),
        };
        // Dropped, it closes the connection; a removal there finishes by itself.
        return tokio::select! {
            done = storage::run(asked, plan, json) => done,
            () = stop_signal() => Ok(ExitCode::from(130)),
        };
    }
    if let Command::Jobs(args) = command {
        return tokio::select! {
            done = clusters::run(args, json) => done,
            () = stop_signal() => Ok(ExitCode::from(130)),
        };
    }
    if let Command::Sessions = command {
        sessions(json);
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Schedule { what } = command {
        return later(what, json).await;
    }
    if let Command::On { .. } | Command::Attach { .. } | Command::Machines { .. } = command {
        // Dropped, it closes the connection. What runs there goes on.
        return tokio::select! {
            done = on::run(command, json) => done,
            () = stop_signal() => Ok(ExitCode::from(130)),
        };
    }
    let manager = Manager::open(None)?;
    let (_, settled) = manager.recover()?;
    settled.await.map_err(std::io::Error::from)??;
    let show = |value: serde_json::Value| say!("{value:#}");
    match command {
        Command::Serve
        | Command::Pane { .. }
        | Command::Sandbox { .. }
        | Command::Cli { .. }
        | Command::Ci { .. }
        | Command::Bench(_)
        | Command::On { .. }
        | Command::Attach { .. }
        | Command::Machines { .. }
        | Command::Storage { .. }
        | Command::Cleanup { .. }
        | Command::Jobs(_)
        | Command::Schedule { .. }
        | Command::Sessions => {
            unreachable!("handled above")
        }
        Command::Status | Command::Doctor { .. } => {
            let deep = match command {
                Command::Doctor { deep } => Some(deep),
                _ => None,
            };
            let full = deep.is_some();
            let paths = Paths::from_env()?;
            let (providers, tools) = tokio::join!(providers(&manager, deep), async {
                match deep {
                    Some(deep) => doctor::tools(&paths, deep).await,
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
                    all["tools"] = tools.iter().map(doctor::Tool::json).collect();
                    all["compatibility"] = compat.iter().map(doctor::Compat::json).collect();
                }
                show(all);
                return Ok(ExitCode::SUCCESS);
            }
            let wide = providers.iter().map(|p| p.id.len()).max().unwrap_or(0);
            for p in &providers {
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
                            format!("read {} min ago", ago.max(0) / 60)
                        };
                        say!("         {read}; `oms-v2 status` asks it now");
                    }
                }
            }
            say!("\n{} running", live.len());
            live.iter().for_each(|r| say!("{}", run_line(r)));
            if let Some(line) = timer_line(&manager.store) {
                say!("{line}");
            }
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
        Command::Models { provider } => {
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
            for p in &providers {
                say!("{} ({})", p.id, p.models_source);
                for m in &p.models {
                    say!("  {:<44} {}", m.id, m.efforts.join(" "));
                }
            }
        }
        Command::Run(args) => return start(&manager, args, json).await,
        Command::Agents { limit } => {
            let runs = manager.list(None, limit)?;
            if json {
                show(json!(views(&runs)));
            } else {
                runs.iter().for_each(|r| say!("{}", run_line(r)));
            }
        }
        Command::Watch { id } => watch(&manager, id).await?,
        Command::Result {
            id,
            transcript: true,
            offset,
            ..
        } => {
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
        Command::Result { id, patch, .. } => {
            let run = manager.get(&id)?;
            let text = manager.store.result(&id)?;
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
            let run = manager.cancel(&id)?;
            say!(
                "{}",
                if run.status.is_live() {
                    "cancelling"
                } else {
                    "already finished"
                }
            );
        }
        Command::Verdict { id, verdict } => {
            let verdict = match verdict {
                Judgement::Accepted => Verdict::Accepted,
                Judgement::PartiallyAccepted => Verdict::PartiallyAccepted,
                Judgement::Rejected => Verdict::Rejected,
                Judgement::Superseded => Verdict::Superseded,
            };
            manager.judge(&id, verdict)?;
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
        let read = tokio::time::timeout(doctor::DEEP, manager.statuses(&[id], true)).await;
        let late = || {
            let mut kept = manager.kept_status(id)?;
            let secs = doctor::DEEP.as_secs();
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
        action: match args.action {
            What::Ask => Action::Ask,
            What::Delegate => Action::Delegate,
            What::Review => Action::Review,
            What::Verify => Action::Verify,
        },
        task,
        cwd: std::env::current_dir()?.display().to_string(),
        provider: args.provider,
        model: args.model,
        effort: args.effort,
        profile: args.profile.map(|d| match d {
            Depth::Fast => Profile::Fast,
            Depth::Balanced => Profile::Balanced,
            Depth::Deep => Profile::Deep,
        }),
        mode: args.write.then_some(Mode::Write),
        timeout_secs: args.timeout,
        continue_run: args.continue_run,
        base: args.base,
        verify: args.verify,
        accounts: Vec::new(),
        paid: None,
        standing: None,
        main_provider: None,
        session: Some("cli".into()),
    };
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
        RunStatus::Succeeded => ExitCode::SUCCESS,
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
        let mut live = false;
        // A command on another computer has no output here; `attach` follows it.
        for run in runs.iter().filter(|r| r.action != Action::Remote) {
            live |= run.status.is_live();
            if !run.status.is_live() && !offsets.contains_key(&run.id) && id.is_none() {
                continue;
            }
            let offset = offsets.entry(run.id.clone()).or_insert(0);
            let (text, next) = manager.store.transcript(&run.id, Some(*offset), PAGE)?;
            *offset = next;
            text.lines()
                .for_each(|l| say!("{} {l}", &run.id[run.id.len() - 6..]));
        }
        if !live {
            return Ok(());
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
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
        State::Exhausted => ", PLAN USED UP",
        State::QuotaStale => ", reading is old",
        _ => "",
    };
    let quota = match &p.quota {
        None => "quota unknown".into(),
        Some(q) => {
            let windows: Vec<_> = q
                .windows
                .iter()
                .map(|w| format!("{} {}", w.id, billing::left(w.used_percent)))
                .collect();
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
            (Some(scrub::head(line, 60)), Some(""))
        }
        Action::Remote => {
            let line = r.task.lines().next().unwrap_or("");
            let machine = r.remote.as_ref().map(|w| w.machine.as_str());
            (machine, Some(scrub::head(line, 60)))
        }
        _ => (r.provider.as_deref(), r.model.as_deref()),
    };
    format!(
        "{} {:<11} {:<8} {} {} {}s  {}",
        r.id,
        name(json!(r.status)),
        name(json!(r.action)),
        provider.unwrap_or("-"),
        model.unwrap_or("-"),
        until - r.started_at.unwrap_or(r.created_at),
        r.error
            .as_ref()
            .map(ToString::to_string)
            .or(r.activity.clone())
            .unwrap_or_default()
    )
}

fn report(run: &RunRecord, text: &str) {
    say!("{}\n", run_line(run));
    say!("{}", if text.is_empty() { &run.summary } else { text });
    if let Some(patch) = &run.patch {
        say!(
            "\nchanged: {}\npatch:   {patch}",
            run.changed_files.join(", ")
        );
        match (&run.verified, &run.root) {
            (Some(v), _) if !v.passed => say!(
                "verify:  failed ({}): {}\n{}\nNot offered for applying.",
                v.exit_code
                    .map_or("no exit code".into(), |c| format!("exit {c}")),
                v.command,
                v.tail
            ),
            (verified, Some(root)) => {
                if let Some(v) = verified {
                    say!("verify:  passed: {}", v.command);
                }
                say!("apply:   git -C '{root}' apply '{patch}'");
            }
            _ => {}
        }
    }
    if let Some(log) = &run.log {
        say!("\nfull output: {log}");
    }
    if let Some(copy) = &run.kept {
        say!(
            "\nnot in a patch, or not as written (Git ignores, refuses or converts these, or they are repositories): {}\nkept in: {copy}",
            run.left_out.join(", ")
        );
    } else if run.patch.is_none()
        && run.action == Action::Delegate
        && run.mode == Mode::Write
        && run.status == RunStatus::Succeeded
    {
        // Small models sometimes report an edit they never made.
        say!("\nNo file was changed, whatever the report says.");
    }
}

fn schedule_line(s: &Schedule) -> String {
    let when = match &s.when {
        schedule::When::At { .. } => "once".into(),
        schedule::When::Every { minutes, .. } => format!("every {minutes} min"),
        schedule::When::Daily { at, days } if days.is_empty() => format!("daily {at}"),
        schedule::When::Daily { at, days } => {
            format!("{at} on {}", json!(days).to_string().replace('"', ""))
        }
        schedule::When::AfterRun { run } => format!("after {run}"),
        schedule::When::Ci { on, commit } => format!(
            "when CI of {} {}",
            &commit[..commit.len().min(8)],
            json!(on).as_str().unwrap_or("")
        ),
        schedule::When::QuotaReset { provider, .. } => format!("at {provider}'s reset"),
    };
    let next = s.next_due.filter(|_| s.state == schedule::State::Active);
    let next = next
        .map(|t| format!(" · next {}", schedule::local_clock(t)))
        .unwrap_or_default();
    let what = match &s.action {
        schedule::Do::Remind { .. } => "remind".to_string(),
        schedule::Do::Agent { action, .. } => json!(action).as_str().unwrap_or("agent").to_string(),
    };
    let state = json!(s.state);
    let text = scrub::head(&s.text, 80).replace('\n', " ");
    format!(
        "{}  {}  {when}{next}  {what}: {}",
        s.id,
        state.as_str().unwrap_or(""),
        text.escape_debug()
    )
}

/// Whether agent work is scheduled, and whether its timer runs.
fn timer_line(store: &Store) -> Option<String> {
    let all = schedule::load(store).ok()?;
    let active = all
        .iter()
        .filter(|s| s.state == schedule::State::Active)
        .count();
    let timer = schedule::timer(store);
    let line = match &timer {
        _ if active == 0 => {
            return timer
                .filter(|t| t.armed)
                .map(|t| format!("schedules: none active; timer {} was left", t.unit));
        }
        Some(t) if schedule::armed(store) => format!("timer {} armed", t.unit),
        Some(t) if t.armed => format!(
            "timer {} was armed before a reboot; the next Pi arms it again",
            t.unit
        ),
        Some(t) => t.note.clone().unwrap_or_else(|| "timer not armed".into()),
        None => "no timer: none of them starts agents".into(),
    };
    Some(format!("schedules: {active} active; {line}"))
}

/// `schedule`: the list, a cancel, or the look the timer runs.
async fn later(what: Option<Later>, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let store = Store::open(&paths.state)?;
    let now = oms_core::now();
    match what {
        Some(Later::Tick) => {
            // With nothing due it ends here, before any config or login is read.
            if schedule::quiet(&schedule::load(&store)?, now) {
                schedule::settled(&store);
                return Ok(ExitCode::SUCCESS);
            }
            let (tx, mut rx) = tokio::sync::mpsc::channel(256);
            tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let manager = Manager::unpaid(Some(tx))?;
            tokio::select! {
                done = schedule::tick(manager.clone()) => done?,
                () = stop_signal() => manager.shutdown().await,
            }
        }
        Some(Later::Cancel { id }) => {
            let ch = schedule::Change {
                id,
                op: schedule::Op::Cancel,
                due: None,
                approved: false,
                session: None,
                cwd: None,
            };
            let s = schedule::update(&store, &ch, now, &schedule::local_offset)?;
            if json {
                say!("{:#}", json!({"schedule": s}));
            } else {
                say!("{}", schedule_line(&s));
            }
        }
        None => {
            let all = schedule::load(&store)?;
            if json {
                say!(
                    "{:#}",
                    json!({"schedules": all, "timer": schedule::timer(&store)})
                );
                return Ok(ExitCode::SUCCESS);
            }
            if all.is_empty() {
                say!("nothing scheduled; ask for it in Pi, such as \"check CI every morning\"");
            }
            all.iter().for_each(|s| say!("{}", schedule_line(s)));
            if let Some(line) = timer_line(&store) {
                say!("{line}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn sessions(json: bool) {
    let all = session::sessions();
    if json {
        let row = |s: &session::Session| json!({"name": s.name, "directory": s.directory, "terminals": s.terminals, "used_at": s.used_at});
        say!("{}", json!(all.iter().map(row).collect::<Vec<_>>()));
        return;
    }
    if all.is_empty() {
        say!("no session; oms-v2 starts one");
    }
    for s in &all {
        let shown = match s.terminals {
            0 => "not shown".into(),
            1 => "on 1 terminal".into(),
            n => format!("on {n} terminals"),
        };
        let idle = (oms_core::now() - s.used_at).max(0) / 60;
        let (name, directory) = (s.name.escape_debug(), s.directory.escape_debug());
        say!("{name}  {shown}, used {idle}m ago, {directory}");
    }
}
