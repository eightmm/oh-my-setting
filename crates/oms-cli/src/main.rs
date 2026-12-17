//! `oms-v2`: the core without Pi. `serve` is what a harness adapter starts.
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use oms_core::{
    billing,
    config::Paths,
    provider::{Auth, Billing, Kind, State, Status},
    quota::Overage,
    rpc,
    runs::Manager,
    types::{Action, Failure, Mode, Profile, Result, RunRecord, RunRequest, RunStatus, Verdict},
};
use serde_json::json;
use std::{
    io::{IsTerminal, Read},
    os::unix::process::CommandExt,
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

#[derive(Parser)]
#[command(
    name = "oms-v2",
    version,
    about = "Run other coding agents as supervised workers",
    after_help = "Without a command, oms-v2 opens Pi with the OMS extension."
)]
struct Cli {
    /// Print machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Providers, limits and running agents at a glance.
    Status,
    /// Status plus paths and every probe note, for troubleshooting.
    Doctor,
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
    },
    Cancel {
        id: String,
    },
    /// Record what became of a result.
    Verdict {
        id: String,
        verdict: Judgement,
    },
    /// Serve JSON-RPC on stdin and stdout for a harness extension.
    Serve,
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
    /// Review everything since this commit or branch, not only uncommitted changes.
    #[arg(long, value_name = "REF")]
    base: Option<String>,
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
    let Some(command) = cli.command else {
        let e = open_pi();
        eprintln!("oms-v2: {e}");
        return ExitCode::FAILURE;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let outcome = match &runtime {
        Ok(runtime) => runtime.block_on(run(command, cli.json)),
        Err(e) => Err(Failure::invalid(e.to_string())),
    };
    if let Ok(runtime) = runtime {
        // A read of stdin may still be blocked; do not wait for it.
        runtime.shutdown_background();
    }
    outcome.unwrap_or_else(|e| {
        eprintln!("oms-v2: {e}");
        ExitCode::FAILURE
    })
}

/// Becomes Pi, so it returns only when that fails.
fn open_pi() -> Failure {
    // Off a terminal Pi would take its input as a prompt and call a model.
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Failure::invalid(Cli::command().render_help().to_string());
    }
    let extension = match Paths::from_env() {
        Ok(paths) => paths.data.join("pi"),
        Err(e) => return e,
    };
    if !extension.is_dir() {
        return Failure::invalid("the Pi extension is not installed; run scripts/install.sh");
    }
    // Pi loads a path once, also when `pi install` registered it.
    let e = std::process::Command::new("pi")
        .arg("-e")
        .arg(extension)
        .exec();
    Failure::invalid(format!("cannot start pi: {e}"))
}

async fn stop_signal() {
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
}

async fn run(command: Command, json: bool) -> Result<ExitCode> {
    if let Command::Serve = command {
        rpc::serve(tokio::io::stdin(), tokio::io::stdout(), stop_signal()).await?;
        return Ok(ExitCode::SUCCESS);
    }
    let manager = Manager::open(None)?;
    manager.recover().await?;
    let show = |value: serde_json::Value| say!("{value:#}");
    match command {
        Command::Serve => unreachable!("handled above"),
        Command::Status | Command::Doctor => {
            let full = matches!(command, Command::Doctor);
            let providers = manager.statuses(&Kind::ALL, true).await;
            let mut live = manager.list(None, usize::MAX)?;
            live.retain(|r| r.status.is_live());
            let paths = Paths::from_env()?;
            if json {
                show(json!({"providers": providers, "running": views(&live),
                    "config": paths.config_file(), "state": paths.state}));
                return Ok(ExitCode::SUCCESS);
            }
            for p in &providers {
                say!("{}", provider_line(p));
                if full {
                    if let Some(path) = &p.program {
                        say!(
                            "         {} ({})",
                            path.display(),
                            p.version.as_deref().unwrap_or("?")
                        );
                    }
                    let home = manager.cfg.provider(&p.id).home;
                    let home = home.map(|h| format!(" from {}", h.display()));
                    if let Some(account) = &p.account {
                        say!("         account #{account}{}", home.unwrap_or_default());
                    }
                    p.notes.iter().for_each(|n| say!("         note: {n}"));
                }
            }
            say!("\n{} running", live.len());
            live.iter().for_each(|r| say!("{}", run_line(r)));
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
                    "billing metered_api={} credit_overage={} paid_fallback={} strict_no_overage={}",
                    manager.cfg.metered_allowed(),
                    b.allow_credit_overage,
                    b.allow_paid_fallback,
                    b.strict_no_overage
                );
                let names = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok());
                let keys = billing::ignored_metered_env(names);
                if !keys.is_empty() && !manager.cfg.metered_allowed() {
                    say!("kept from workers: {}", keys.join(", "));
                }
            }
        }
        Command::Models { provider } => {
            let wanted = match provider {
                Some(id) => {
                    vec![Kind::parse(&id).ok_or_else(|| Failure::invalid("unknown provider"))?]
                }
                None => Kind::ALL.to_vec(),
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
        Command::Result { id, patch } => {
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

async fn start(manager: &std::sync::Arc<Manager>, args: Run, json: bool) -> Result<ExitCode> {
    let task = if args.task == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    } else {
        args.task
    };
    let req = RunRequest {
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
        main_provider: None,
        session: Some("cli".into()),
    };
    if args.dry_run {
        let (plan, _) = manager.route(&req).await?;
        if json {
            say!("{:#}", json!(plan));
            return Ok(ExitCode::SUCCESS);
        }
        for (at, c) in plan.choices.iter().enumerate() {
            let role = if at == 0 { "use" } else { "then" };
            let effort = c.effort.as_deref().unwrap_or("default");
            say!(
                "{role:<5}{} {} effort={effort}: {}",
                c.provider,
                c.model.id,
                c.reasons.join("; ")
            );
        }
        plan.excluded
            .iter()
            .for_each(|e| say!("skip {}: {}", e.provider, e.reason));
        return Ok(ExitCode::SUCCESS);
    }
    let id = manager.start(req).await?.run.id;
    eprintln!("run {id}");
    let run = tokio::select! {
        run = manager.wait(&id) => run?,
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

async fn watch(manager: &Manager, id: Option<String>) -> Result<()> {
    let mut offsets = std::collections::BTreeMap::new();
    loop {
        let runs: Vec<RunRecord> = match &id {
            Some(id) => vec![manager.get(id)?],
            None => manager.list(None, 50)?,
        };
        let mut live = false;
        for run in &runs {
            live |= run.status.is_live();
            if !run.status.is_live() && !offsets.contains_key(&run.id) && id.is_none() {
                continue;
            }
            let offset = offsets.entry(run.id.clone()).or_insert(0);
            let (text, next) = manager.store.transcript(&run.id, Some(*offset))?;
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

fn provider_line(p: &Status) -> String {
    if !p.installed() {
        return format!("{:<8} not installed", p.id);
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
                .map(|w| format!("{} {}%", w.id, w.used_percent.floor()))
                .collect();
            let credits = match q.overage {
                Overage::Disabled => ", credits off",
                Overage::Enabled => ", account has credits",
                Overage::Unknown => ", credits unknown",
            };
            format!("used: {}{credits}", windows.join(" "))
        }
    };
    let plan = p
        .plan
        .as_deref()
        .map(|p| format!(" ({p})"))
        .unwrap_or_default();
    format!("{:<8} {auth}, {billing}{plan}, {quota}{state}", p.id)
}

fn run_line(r: &RunRecord) -> String {
    let until = r.finished_at.unwrap_or_else(oms_core::now);
    let name = |v: serde_json::Value| v.as_str().unwrap_or("?").to_string();
    format!(
        "{} {:<11} {:<8} {} {} {}s  {}",
        r.id,
        name(json!(r.status)),
        name(json!(r.action)),
        r.provider.as_deref().unwrap_or("-"),
        r.model.as_deref().unwrap_or("-"),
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
        if let Some(root) = &run.root {
            say!("apply:   git -C '{root}' apply '{patch}'");
        }
    }
    if let Some(copy) = &run.kept {
        say!(
            "\nnot in a patch (Git ignores these or they are repositories): {}\nkept in: {copy}",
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
