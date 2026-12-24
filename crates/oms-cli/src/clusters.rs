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
    /// Only jobs that failed, timed out or broke.
    #[arg(long)]
    failed: bool,
    /// How far back ended jobs are shown, as 30m, 24h or 7d; 7d at most.
    #[arg(long, value_name = "SPAN", default_value = "24h", value_parser = span)]
    since: i64,
    /// Instead, where a job of this many GPUs could go.
    #[arg(long, value_name = "N", conflicts_with_all = ["machine", "failed"])]
    gpus: Option<u64>,
    /// The kind of GPU, as the cluster names it, such as a100.
    #[arg(long, value_name = "KIND", requires = "gpus")]
    gpu_type: Option<String>,
    /// Its time limit.
    #[arg(long, value_name = "HOURS", requires = "gpus")]
    hours: Option<u64>,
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
    if let Some(gpus) = args.gpus {
        let want = Want {
            gpus,
            gpu_type: args.gpu_type,
            hours: args.hours,
        };
        let all = cluster::fit(&store, &cfg, &want, &ask).await;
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
