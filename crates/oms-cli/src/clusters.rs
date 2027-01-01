//! `oms jobs`: the user's own Slurm jobs everywhere, and where a job could go.
use clap::Args;
use oms_core::{
    cluster::{self, Ask, Want},
    config::{Config, Paths},
    store::Store,
    types::{Failure, Result},
};
use std::{process::ExitCode, time::Duration};

#[derive(Args)]
pub struct Jobs {
    /// Only this machine.
    #[arg(long, value_name = "NAME")]
    machine: Option<String>,
    /// Read both live log tails once. Use an exact job/task ID, or running for a sole running job.
    #[arg(long, value_name = "JOB", requires = "machine", conflicts_with_all = ["failed", "since", "gpus", "gpu_type", "vram_gb", "cpus", "memory_gb", "hours", "data", "build_cache", "command"])]
    log: Option<String>,
    /// Only jobs that failed, timed out or broke.
    #[arg(long)]
    failed: bool,
    /// How far back ended jobs are shown, as 30m, 24h or 7d; 7d at most.
    #[arg(long, value_name = "SPAN", default_value = "24h", value_parser = span)]
    since: i64,
    /// Instead, where work with this many GPUs could go, on clusters and other machines.
    /// So does each of the following.
    #[arg(long, value_name = "N", conflicts_with = "failed")]
    gpus: Option<u64>,
    /// GPU kind or a comma-separated list of alternatives in preference order.
    #[arg(long, value_name = "KIND", requires = "gpus")]
    gpu_type: Option<String>,
    /// The memory that each of these GPUs has.
    #[arg(long, value_name = "N", requires = "gpus")]
    vram_gb: Option<u64>,
    #[arg(long, value_name = "N", conflicts_with = "failed")]
    cpus: Option<u64>,
    /// Main memory, beside the GPUs and CPUs on one computer.
    #[arg(long, value_name = "N", conflicts_with = "failed")]
    memory_gb: Option<u64>,
    /// Its time limit.
    #[arg(long, value_name = "HOURS", conflicts_with = "failed")]
    hours: Option<u64>,
    /// A dataset as the machines register it; none is copied.
    #[arg(long, value_name = "SET@VERSION", conflicts_with = "failed")]
    data: Option<String>,
    /// Look for this ignored build output in the next remote copy (relative to the repo root).
    #[arg(long, value_name = "FILE", conflicts_with = "failed")]
    build_cache: Option<String>,
    /// Compare past runs of this exact shell line on the current snapshot, without running it.
    #[arg(long, value_name = "LINE", conflicts_with = "failed")]
    command: Option<String>,
    /// Seconds to wait for each machine.
    #[arg(long, value_name = "SECONDS", default_value_t = 20, hide = true)]
    wait: u64,
}

fn span(text: &str) -> std::result::Result<i64, String> {
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len()),
    );
    let number: i64 = number
        .parse()
        .map_err(|_| format!("`{text}` is no span such as 24h"))?;
    let secs = match unit {
        "m" => number.saturating_mul(60),
        "h" | "" => number.saturating_mul(3600),
        "d" => number.saturating_mul(cluster::DAY),
        _ => return Err(format!("`{text}`: m, h or d")),
    };
    match secs <= cluster::LONGEST {
        true => Ok(secs),
        false => Err("7d at most".into()),
    }
}

pub async fn run(args: Jobs, json: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let cfg = Config::load(&paths)?;
    let store = Store::open(&paths.state)?;
    // The user asked: an answer of now, and as long as it takes up to --wait.
    let ask = Ask {
        machine: args.machine.as_deref(),
        since: args.since,
        refresh: true,
        wait: Duration::from_secs(args.wait.max(1)),
        now: true,
    };
    if let (Some(machine), Some(job)) = (ask.machine, args.log.as_deref()) {
        let text = cluster::logs(&store, &cfg, machine, job, ask.wait).await?;
        match json {
            true => say!("{}", serde_json::json!({"text": text})),
            false => say!("{text}"),
        }
        return Ok(ExitCode::SUCCESS);
    }
    let amounts = [args.gpus, args.cpus, args.memory_gb, args.hours];
    if args.data.is_some()
        || args.build_cache.is_some()
        || args.command.is_some()
        || amounts.iter().any(Option::is_some)
    {
        let want = Want {
            gpus: args.gpus.unwrap_or(0),
            gpu_type: args.gpu_type,
            vram_gb: args.vram_gb,
            cpus: args.cpus,
            memory_gb: args.memory_gb,
            hours: args.hours,
            data: args.data,
            build_cache: args.build_cache,
            command: args.command,
        };
        let cwd = std::env::current_dir()?;
        let all = cluster::fit(&store, &cfg, &cwd, &want, &ask).await?;
        match json {
            true => say!("{:#}", serde_json::json!({"machines": all})),
            false => say!("{}", cluster::verdicts(&want, &all).join("\n")),
        }
        return Ok(ExitCode::SUCCESS);
    }
    let all = cluster::jobs(&store, &cfg, &ask).await?;
    if json {
        say!("{:#}", serde_json::json!(all));
    } else if all.clusters.is_empty() {
        let text = "no machine has scheduler = \"slurm\" in the configuration";
        return Err(Failure::invalid(text));
    } else {
        say!("{}", all.lines(args.failed, usize::MAX).join("\n"));
    }
    Ok(ExitCode::SUCCESS)
}
