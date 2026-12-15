//! Capsules execute once with merged output, independently of companion ledger publication.
use crate::json::{number, object, string};
use crate::{
    Context, Options, Output, Result, Value, epoch, error, helpers, json, json_output, require,
    spine, storage, success, timestamp,
};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const HELP: &str = "Usage: oms run capsule run [--note TEXT] [--program-url HTTPS_URL --program-version VERSION] [--config PATH]... [--output PATH]... [--seed N]... [--data NAME]... [--metrics PATH] [--no-ledger] [--ledger PATH] -- COMMAND...\n       oms run capsule list [N] [--json]\n       oms run capsule show ID [--ro-crate]\n       oms run capsule reproduce|verify ID\n       oms run capsule whence FILE\nCapsules are local provenance, never reproduction evidence. Commands execute once.\n--ro-crate prints RO-Crate 1.3 metadata (Process Run Crate 0.6 when the executable and outcome are known and successful outputs have recorded hashes). Save it as ro-crate-metadata.json in the bundle directory (.oms/runs/ID/ by default).\n";

pub(crate) fn directory(ctx: &Context<'_>) -> std::path::PathBuf {
    std::env::var_os("OMS_RUNS_DIR")
        .filter(|p| !p.is_empty())
        .map(|p| helpers::absolute(&ctx.cwd, p))
        .unwrap_or_else(|| ctx.state_repo.join(".oms/runs"))
}

pub(crate) fn load(ctx: &Context<'_>, id: &str) -> Result<(Value, String)> {
    helpers::identifier(id)?;
    let bytes = storage::input(
        &directory(ctx).join(id).join("capsule.json"),
        storage::MAX_FILE,
    )?;
    let value = json::parse_bounded(&bytes, storage::MAX_FILE)?;
    require(
        value.text("id") == id && value.get("schema").is_int(1),
        "capsule id or schema does not match",
    )?;
    Ok((value, json::sha(bytes)))
}

pub(crate) fn resolve(ctx: &Context<'_>, id: &str) -> Result<(String, Value, String)> {
    if let Ok((value, digest)) = load(ctx, id) {
        return Ok((id.into(), value, digest));
    }
    let (rows, _) = storage::rows(&ctx.state_repo, &spine::index(ctx))?;
    for row in rows
        .iter()
        .rev()
        .filter(|r| r.text("run_id") == id && r.text("tool") == "run-capsule")
    {
        let path = Path::new(row.text("path"));
        let target = helpers::absolute(&ctx.cwd, path);
        if let Ok(raw) = storage::input(&target, storage::MAX_FILE)
            && let Ok(value) = json::parse_bounded(&raw, storage::MAX_FILE)
            && helpers::identifier(value.text("id")).is_ok()
            && value.get("schema").is_int(1)
        {
            return Ok((value.text("id").to_owned(), value, json::sha(raw)));
        }

        if let Some(name) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            && let Ok((value, digest)) = load(ctx, name)
        {
            return Ok((name.into(), value, digest));
        }
    }
    Err(error(2, "no capsule recorded for run"))
}

fn git(ctx: &Context<'_>) -> Result<(Value, Vec<u8>)> {
    let query = |args: &[&str], fallback: &str| {
        helpers::query(ctx, args)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|s| s.trim_end().to_owned())
            .unwrap_or_else(|| fallback.into())
    };
    let commit = query(&["git", "rev-parse", "HEAD"], "none");
    let short = query(&["git", "rev-parse", "--short", "HEAD"], "none");
    let branch = query(
        &["git", "symbolic-ref", "--quiet", "--short", "HEAD"],
        "detached",
    );
    let status = query(
        &["git", "status", "--porcelain", "--untracked-files=no"],
        "",
    );
    let dirty = status.lines().count();
    let diff = if dirty > 0 {
        helpers::query(ctx, &["git", "diff", "HEAD"])?
    } else {
        vec![]
    };
    Ok((
        object([
            ("commit_full", string(commit)),
            ("commit_short", string(short)),
            ("branch", string(branch)),
            ("dirty", number(dirty)),
            (
                "diff_sha256",
                string(if diff.is_empty() {
                    String::new()
                } else {
                    json::sha(&diff)[..16].into()
                }),
            ),
            (
                "diff_file",
                string(if diff.is_empty() {
                    ""
                } else {
                    "uncommitted.diff"
                }),
            ),
            (
                "status_short",
                string(status.lines().take(40).collect::<Vec<_>>().join("\n")),
            ),
        ]),
        diff,
    ))
}

// Older receipts did not hash the merged log. Only captured evidence
// can establish drift. Never trust a filename supplied by the receipt.
fn log_matches(bundle: &Path, capsule: &Value) -> bool {
    let Some(digest) = capsule.opt("log_sha256") else {
        return true;
    };
    let expected = digest.str().unwrap_or_default();
    let log = bundle.join("output.log");
    json::hex(expected, 64)
        && log.symlink_metadata().is_ok_and(|meta| {
            meta.is_file()
                && storage::hash_input(&log, meta.len()).is_ok_and(|hash| hash == expected)
        })
}

pub(crate) fn verifies(ctx: &Context<'_>, capsule: &Value) -> Result<bool> {
    let (current, _) = git(ctx)?;
    Ok(["commit_full", "diff_sha256"]
        .iter()
        .all(|k| capsule.get("git").get(k) == current.get(k))
        && log_matches(&directory(ctx).join(capsule.text("id")), capsule))
}

struct Capture {
    file: std::fs::File,
    digest: Sha256,
}
impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.file.write_all(bytes)?;
        self.digest.update(bytes);
        std::io::stderr().write_all(bytes)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()?;
        std::io::stderr().flush()
    }
}

fn manifest_dir(ctx: &Context<'_>) -> std::path::PathBuf {
    std::env::var_os("OMS_MANIFEST_DIR")
        .filter(|s| !s.is_empty())
        .map(|s| helpers::absolute(&ctx.cwd, s))
        .unwrap_or_else(|| ctx.state_repo.join(".oms/manifests"))
}

fn data(ctx: &Context<'_>, names: &[String]) -> Result<Value> {
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for name in names {
        helpers::identifier(name)?;
        if !seen.insert(name) {
            continue;
        }
        let path = manifest_dir(ctx).join(format!("{name}.json"));
        let raw = storage::input(&path, storage::MAX_FILE)?;
        let mut manifest = json::parse(&raw)?;
        let stamp = manifest.get("ts").clone();
        let policy = manifest.get("policy").clone();
        manifest.remove("ts");
        manifest.remove("note");
        let mut splits = json::empty();
        for row in manifest
            .get("splits")
            .array()
            .unwrap_or(&[])
            .iter()
            .take(64)
        {
            if let Ok(label) = row.get("label").str() {
                splits.set(label, row.get("rows").clone())?;
            }
        }
        let mut row = object([
            ("name", string(name)),
            ("manifest_sha256", string(json::hash(&manifest)?)),
            ("manifest_ts", stamp),
            ("splits", splits),
        ]);
        if policy.truth() {
            row.set("policy", policy)?;
        }
        rows.push(row);
    }
    Ok(Value::Array(rows))
}

fn flatten(value: &Value, prefix: &str, result: &mut Value) -> Result<()> {
    if let Value::Object(fields) = value
        && !fields.is_empty()
    {
        for (key, value) in fields {
            let key = std::str::from_utf8(key).map_err(|_| error(2, "config key is not UTF-8"))?;
            flatten(
                value,
                &if prefix.is_empty() {
                    key.into()
                } else {
                    format!("{prefix}.{key}")
                },
                result,
            )?;
        }
    } else {
        require(
            result.object()?.len() < 200 && prefix.chars().count() <= 200,
            "config parameter bound exceeded",
        )?;
        let value = if matches!(value, Value::Array(_) | Value::Object(_)) {
            string(String::from_utf8(json::canonical(value)?).map_err(|e| error(2, e))?)
        } else {
            value.clone()
        };
        require(
            helpers::display(&value).chars().count() <= 200,
            "config value bound exceeded",
        )?;
        result.set(prefix, value)?;
    }
    Ok(())
}
fn configs(ctx: &Context<'_>, paths: &[String]) -> Result<Value> {
    let mut rows = Vec::new();
    for path in paths {
        let target = helpers::absolute(&ctx.cwd, path);
        if target
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            eprintln!("capsule: config not found, skipped: {path}");
            continue;
        }
        let bytes = storage::input(&target, storage::MAX_FILE)?;
        let mut row = object([
            ("path", string(path)),
            ("sha256", string(&json::sha(&bytes)[..32])),
        ]);
        let mut flat = json::empty();
        let status = if bytes.len() > 1024 * 1024 {
            "too-large"
        } else if let Ok(value) = json::parse(&bytes) {
            if flatten(&value, "", &mut flat).is_err() || json::canonical(&flat)?.len() > 16384 {
                "bounds"
            } else if helpers::scrub(&flat).is_err() {
                "withheld-sensitive"
            } else {
                row.set("params", flat)?;
                "recorded"
            }
        } else {
            "unparsed"
        };
        row.set("params_status", string(status))?;
        rows.push(row);
    }
    Ok(Value::Array(rows))
}

// Content changes are evidence of freshness only. They do not identify a writer.
#[derive(Clone)]
enum Before {
    Missing,
    Digest(String),
    Unknown,
}
impl Before {
    fn inspect(path: &Path, budget: &mut u64) -> Self {
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::Missing,
            Ok(m) if m.is_file() && m.len() <= *budget => {
                *budget -= m.len();
                storage::hash_input(path, m.len())
                    .map(Self::Digest)
                    .unwrap_or(Self::Unknown)
            }
            _ => Self::Unknown,
        }
    }

    fn compare(&self, after: &str) -> &'static str {
        match self {
            _ if after.is_empty() => "unknown",
            Self::Missing => "created",
            Self::Digest(old) if old == after => "unchanged",
            Self::Digest(_) => "changed",
            Self::Unknown => "unknown",
        }
    }
}

fn outputs(
    ctx: &Context<'_>,
    paths: &[String],
    before: &[Before],
    captured: Option<(&Path, Option<&str>)>,
) -> Result<Value> {
    let mut rows = Vec::new();
    for (path, initial) in paths.iter().zip(before) {
        let target = helpers::absolute(&ctx.cwd, path);
        let meta = std::fs::symlink_metadata(&target);
        let mut row = object([
            ("path", string(path)),
            ("exists", Value::Bool(meta.is_ok())),
            ("hashed", Value::Bool(false)),
        ]);
        if let Ok(meta) = meta {
            row.set("size", number(meta.len()))?;
            row.set(
                "mtime",
                number(
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                ),
            )?;
            if meta.is_file() && meta.len() <= 512 * 1024 * 1024 {
                let digest = match captured {
                    Some((metrics_path, digest)) if metrics_path == target => {
                        digest.map(str::to_owned)
                    }
                    _ => storage::hash_input(&target, 512 * 1024 * 1024).ok(),
                };
                if let Some(digest) = digest {
                    row.set("sha256", string(digest))?;
                    row.set("hashed", Value::Bool(true))?;
                } else {
                    eprintln!("capsule: output could not be hashed: {path}");
                }
            }
        }
        row.set("change", string(initial.compare(row.text("sha256"))))?;
        rows.push(row);
    }
    Ok(Value::Array(rows))
}

// Only project the supplied identity. Never probe the executable or fetch its URL.
fn program_metadata(url: &str, version: &str) -> bool {
    let Some(site) = url.strip_prefix("https://") else {
        return false;
    };
    let host = site.split('/').next().unwrap_or_default();
    host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && url.len() <= 1024
        && site
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b))
        && !version.trim().is_empty()
        && version.len() <= 128
        && !version.chars().any(char::is_control)
}

pub(crate) fn run(
    args: &[OsString],
    ctx: &Context<'_>,
    services: &mut dyn oms_command_runs::Services,
) -> Result<Output> {
    run_with_elapsed(args, ctx, services, |start| start.elapsed().as_secs())
}

fn run_with_elapsed(
    args: &[OsString],
    ctx: &Context<'_>,
    services: &mut dyn oms_command_runs::Services,
    elapsed: impl FnOnce(Instant) -> u64,
) -> Result<Output> {
    if args.first().is_some_and(|s| s == "--help" || s == "-h") {
        return Ok(success(HELP));
    }
    let action = args
        .first()
        .and_then(|s| s.to_str())
        .ok_or_else(|| error(2, HELP))?;
    let split = args.iter().position(|s| s == "--");
    let end = split.unwrap_or(args.len());
    let opts = Options::parse(
        &args[1..end],
        &[
            "note",
            "config",
            "output",
            "seed",
            "data",
            "metrics",
            "ledger",
            "program-url",
            "program-version",
        ],
        &["no-ledger", "json", "ro-crate"],
    )?;
    if opts.flag("help") {
        return Ok(success(HELP));
    }
    require(
        !opts.flag("ro-crate") || action == "show",
        "--ro-crate applies only to show",
    )?;
    let url = opts.get("program-url");
    let version = opts.get("program-version");
    if !opts.all("program-url").is_empty() || !opts.all("program-version").is_empty() {
        require(
            action == "run"
                && opts.all("program-url").len() == 1
                && opts.all("program-version").len() == 1
                && program_metadata(url, version),
            "run accepts one --program-url (public HTTPS URL) with --program-version",
        )?;
    }
    if action == "run" {
        require(opts.pos.is_empty(), "run takes options before --")?;
        let command = split
            .map(|i| &args[i + 1..])
            .filter(|v| !v.is_empty())
            .ok_or_else(|| error(2, "run requires a command after --"))?;
        for key in ["config", "output", "seed", "data"] {
            require(
                opts.all(key).len() <= 128,
                "capsule repeated option limit exceeded",
            )?;
        }
        let data = data(ctx, opts.all("data"))?;
        let configs = configs(ctx, opts.all("config"))?;
        let (git, diff) = git(ctx)?;
        let seeds = json::list(opts.all("seed").iter().map(String::as_str));
        let id = format!(
            "{}-{}",
            timestamp(epoch())?.replace(['-', ':'], ""),
            &crate::random_id("")?[..12]
        );
        let ledger = if opts.get("ledger").is_empty() {
            ctx.repo.join("docs/EXPERIMENTS.jsonl")
        } else {
            ctx.cwd.join(opts.get("ledger"))
        };
        let contract = oms_command_runs::metrics::row_contract(&ledger, &ctx.repo)
            .map_err(|e| error(e.code, e))?
            .unwrap_or_else(|| oms_context::Json::Object(vec![]));
        let capture = oms_command_runs::metrics::capture_for_ledger(
            &helpers::context(&git)?,
            &helpers::context(&configs)?,
            &helpers::context(&data)?,
            &helpers::context(&json::list(opts.all("config").iter().map(String::as_str)))?,
            &contract,
            &helpers::context(&seeds)?,
            &id,
        )
        .map_err(|e| error(e.code, e))?;
        let capture_value = helpers::from_context(&capture);
        let bundle = directory(ctx).join(&id);
        let _guard = storage::lock(&bundle.join("capsule.json"))?;
        if !diff.is_empty() {
            storage::replace_locked(&ctx.state_repo, &bundle.join("uncommitted.diff"), &diff)?;
        }
        storage::replace_locked(&ctx.state_repo, &bundle.join("output.log"), b"")?;
        let env = environment(ctx, &bundle)?;
        if opts.all("data").is_empty()
            && let Ok(entries) = std::fs::read_dir(manifest_dir(ctx))
        {
            let mut names = entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|s| s == "json"))
                .filter_map(|e| {
                    e.path()
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>();
            names.sort();
            if !names.is_empty() {
                eprintln!(
                    "capsule: data manifests present ({}); record provenance with --data NAME",
                    names.join(", ")
                );
            }
        }
        for output in opts.all("output") {
            let path = helpers::absolute(&ctx.cwd, output);
            if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
                return Err(error(2, "output is a symlink; command not started"));
            }
        }
        let metrics_path = (!opts.get("metrics").is_empty())
            .then(|| helpers::absolute(&ctx.cwd, opts.get("metrics")));
        let mut budget = storage::MAX_FILE as u64;
        let mut metrics_max = 0;
        let mut metrics_before = Before::Unknown;
        if let Some(path) = &metrics_path {
            if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
                return Err(error(2, "metrics is a symlink; command not started"));
            }
            metrics_max = std::env::var("OMS_METRICS_MAX_BYTES")
                .ok()
                .map(|s| {
                    s.parse::<usize>()
                        .map_err(|_| error(2, "invalid OMS_METRICS_MAX_BYTES"))
                })
                .transpose()?
                .unwrap_or(65536)
                .min(storage::MAX_FILE);
            let mut allowance = metrics_max as u64;
            metrics_before = Before::inspect(path, &mut allowance);
            budget -= metrics_max as u64 - allowance;
        }
        let output_before = opts
            .all("output")
            .iter()
            .map(|p| {
                let target = helpers::absolute(&ctx.cwd, p);
                if metrics_path.as_ref() == Some(&target) {
                    metrics_before.clone()
                } else {
                    Before::inspect(&target, &mut budget)
                }
            })
            .collect::<Vec<_>>();
        // A long run may outlive CURRENT or another session can switch it.
        let run_id = spine::current(ctx).ok();
        let mut console = Capture {
            file: storage::log_file(&bundle.join("output.log"))?,
            digest: Sha256::new(),
        };
        let mut native = oms_command_runs::Context::new(&ctx.cwd, ctx.interrupted)
            .map_err(|e| error(e.code, e))?;
        let started = epoch();
        let clock = Instant::now();
        let execution = oms_command_runs::process::merged(&native, command, None, &mut console)
            .map_err(|e| error(e.code, e))?;
        let status = execution.code;
        let duration = elapsed(clock);
        let snapshot = metrics_path.as_deref().map(|path| {
            if opts.flag("no-ledger") {
                storage::input(path, metrics_max).map_err(|e| {
                    let status = if e.message.contains("byte limit") {
                        "InputTooLarge"
                    } else if path
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                    {
                        "Missing"
                    } else {
                        "unreadable"
                    };
                    oms_command_runs::Error::usage(status)
                })
            } else {
                oms_command_runs::metrics::snapshot(path, metrics_max)
            }
        });
        console.file.sync_all().map_err(|e| error(1, e))?;
        let metrics_hash = snapshot
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(json::sha);
        let metrics = snapshot
            .as_ref()
            .and_then(|read| read.as_ref().ok())
            .and_then(|bytes| json::parse_bounded(bytes, metrics_max).ok())
            .filter(|v| v.object().is_ok())
            .unwrap_or(Value::Null);
        let mut result = object([
            ("exit", number(status)),
            ("duration_s", number(duration)),
            ("metrics", metrics),
        ]);
        if let Some(read) = &snapshot {
            let (status, change) = match read {
                Err(e) => (oms_command_runs::metrics::read_status(e), "unknown"),
                Ok(_) => (
                    if result.get("metrics").object().is_ok() {
                        "recorded"
                    } else {
                        "invalid"
                    },
                    metrics_before.compare(metrics_hash.as_deref().unwrap_or_default()),
                ),
            };
            result.set("metrics_status", string(status))?;
            result.set("metrics_change", string(change))?;
        }
        let mut capsule = object([
            ("schema", number(1)),
            ("id", string(&id)),
            ("ts", string(timestamp(started)?)),
            ("agent", string(helpers::agent())),
            ("cwd", string(ctx.cwd.to_string_lossy())),
            ("note", string(opts.get("note"))),
            ("git", git.clone()),
            ("env", env),
            ("configs", configs),
            (
                "outputs",
                outputs(
                    ctx,
                    opts.all("output"),
                    &output_before,
                    metrics_path
                        .as_deref()
                        .map(|p| (p, metrics_hash.as_deref())),
                )?,
            ),
            ("seeds", seeds),
            (
                "slurm_job_id",
                string(std::env::var("SLURM_JOB_ID").unwrap_or_default()),
            ),
            (
                "command",
                json::list(crate::strings(command)?.iter().map(String::as_str)),
            ),
            ("log_file", string("output.log")),
            (
                "log_sha256",
                string(format!("{:x}", console.digest.finalize())),
            ),
            ("result", result),
            ("input_identity", capture_value.get("inputs").clone()),
            (
                "metric_contract",
                capture_value.get("metric_contract").clone(),
            ),
        ]);
        let allocation = capsule.get("slurm_job_id").clone();
        if allocation.truth() {
            capsule.set("slurm_allocation_job_id", allocation)?;
        }
        if !execution.submitted.is_empty() {
            capsule.set("slurm_submitted_job_id", string(&execution.submitted))?;
        }
        if !execution.submitted_cluster_name.is_empty() {
            capsule.set("slurm_cluster", string(&execution.submitted_cluster_name))?;
        }
        if !url.is_empty() {
            capsule.set("program_url", string(url))?;
            capsule.set("program_version", string(version))?;
        }
        if data.truth() {
            capsule.set("data", data)?;
        }
        if let Some(run) = &run_id {
            capsule.set("run_id", string(run))?;
        }
        helpers::trace(&mut capsule, None)?;
        let mut encoded = json::encoded(&capsule)?;
        if encoded.len() > storage::MAX_FILE && snapshot.is_some() {
            // An allowed metrics file can leave no room for the capsule metadata.
            // Preserve the execution and the original snapshot for ledger sanitization.
            let mut result = capsule.remove("result").unwrap();
            result.set("metrics", Value::Null)?;
            result.set("metrics_status", string("capsule_size_limit"))?;
            capsule.set("result", result)?;
            encoded = json::encoded(&capsule)?;
        }
        storage::replace_locked(&ctx.state_repo, &bundle.join("capsule.json"), &encoded)?;
        let row = object([
            ("id", string(&id)),
            ("ts", capsule.get("ts").clone()),
            ("exit", number(status)),
            ("duration_s", number(duration)),
            ("cwd", capsule.get("cwd").clone()),
            ("git_sha", git.get("commit_short").clone()),
            ("dirty", git.get("dirty").clone()),
            ("command", capsule.get("command").clone()),
        ]);
        storage::append(&ctx.state_repo, &directory(ctx).join("index.jsonl"), &row)?;
        let mut diagnostics = Vec::new();
        if !opts.flag("no-ledger") {
            native
                .env
                .insert("OMS_WORK_JOURNAL_SUPPRESS".into(), "1".into());
            let mut argv: Vec<OsString> = vec![
                "--note".into(),
                opts.get("note").into(),
                "--no-gate".into(),
                "--file".into(),
                ledger.into_os_string(),
            ];
            argv.push("--".into());
            argv.extend_from_slice(command);
            if let Err(e) = oms_command_runs::record_capsule(
                &argv,
                &native,
                services,
                &mut diagnostics,
                oms_command_runs::CompletedCapsule {
                    run_id: run_id.as_deref(),
                    capture: &capture,
                    started_at: capsule.text("ts"),
                    execution: &execution,
                    duration_s: duration,
                    metrics: snapshot,
                },
            ) {
                diagnostics.extend_from_slice(
                    format!("capsule: companion ledger row failed: {e}; capsule still saved\n")
                        .as_bytes(),
                );
            }
        }
        if let Some(run_id) = run_id {
            spine::link(
                ctx,
                &run_id,
                ("run-capsule", "capture"),
                &bundle.join("capsule.json").to_string_lossy(),
                &format!("exit {status}"),
                &helpers::agent(),
                Some(&capsule),
            )?;
        }
        if services.available(oms_command_runs::Service::Journal)
            && let Err(e) = services.observe(oms_command_runs::Observation {
                repo: &ctx.repo,
                source_type: "run-capsule",
                record_path: &bundle.join("capsule.json"),
                row: &helpers::context(&capsule)?,
                event_type: None,
            })
        {
            diagnostics.extend_from_slice(
                format!("capsule: journal observation failed: {e}\n").as_bytes(),
            );
        }
        diagnostics.extend_from_slice(
            format!(
                "capsule: {} (exit {status}, {duration}s)\n",
                bundle.join("capsule.json").display()
            )
            .as_bytes(),
        );
        return Ok((status, format!("{id}\n").into_bytes(), diagnostics));
    }
    require(split.is_none(), "unexpected command separator")?;
    match action {
        "list" => {
            require(opts.pos.len() <= 1, "list takes at most N")?;
            let n = opts
                .pos
                .first()
                .map(|s| s.parse::<usize>())
                .transpose()
                .map_err(|_| error(2, "list requires a non-negative integer"))?
                .unwrap_or(10);
            let (mut rows, _) =
                storage::rows(&ctx.state_repo, &directory(ctx).join("index.jsonl"))?;
            let rows = rows.split_off(rows.len().saturating_sub(n));
            if opts.flag("json") {
                return json_output(
                    0,
                    &object([("schema", number(1)), ("capsules", Value::Array(rows))]),
                );
            }
            let mut out = String::new();
            for row in rows {
                out.push_str(&format!(
                    "{} exit={} {}\n",
                    row.text("id"),
                    row.get("exit").int().unwrap_or(-1),
                    row.get("command").strings().unwrap_or_default().join(" ")
                ));
            }
            Ok(success(out))
        }
        "show" | "verify" | "reproduce" => {
            require(opts.pos.len() == 1, "action requires one capsule id")?;
            let (capsule, digest) = load(ctx, &opts.pos[0])?;
            match action {
                "show" if opts.flag("ro-crate") => {
                    let bundle = directory(ctx).join(&opts.pos[0]);
                    let log_valid = log_matches(&bundle, &capsule);
                    let files = BUNDLE_FILES
                        .iter()
                        .filter_map(|&(name, ..)| {
                            if name == "output.log" && !log_valid {
                                return None;
                            }
                            let meta = bundle.join(name).symlink_metadata().ok()?;
                            meta.is_file().then_some((name, meta.len()))
                        })
                        .collect::<Vec<_>>();
                    json_output(0, &ro_crate(&capsule, &digest, &files)?)
                }
                "show" => json_output(0, &capsule),
                "verify" => {
                    let (current, _) = git(ctx)?;
                    let old = capsule.get("git");
                    let mut out = String::new();
                    let mut drift = false;
                    for (field, label) in [
                        ("commit_full", "commit"),
                        ("diff_sha256", "uncommitted-diff"),
                    ] {
                        let ok = old.get(field) == current.get(field);
                        drift |= !ok;
                        out.push_str(&format!(
                            "{} {label}: capsule={} current={}\n",
                            if ok { "ok  " } else { "DRIFT" },
                            helpers::display(old.get(field)),
                            helpers::display(current.get(field))
                        ));
                    }
                    if capsule.opt("log_sha256").is_some() {
                        let ok = log_matches(&directory(ctx).join(&opts.pos[0]), &capsule);
                        drift |= !ok;
                        out.push_str(if ok {
                            "ok   output.log SHA-256\n"
                        } else {
                            "DRIFT output.log SHA-256\n"
                        });
                    }
                    for (key, code) in [
                        ("python", "import platform;print(platform.python_version())"),
                        ("torch", "import torch;print(torch.__version__)"),
                        ("cuda", "import torch;print(torch.version.cuda)"),
                    ] {
                        let python = capsule.get("env").text("interpreter");
                        let python = if python.is_empty() { "python3" } else { python };
                        let now = helpers::query(ctx, &[python, "-c", code])
                            .ok()
                            .map(|b| string(String::from_utf8_lossy(&b).trim()))
                            .unwrap_or(Value::Null);
                        let prior = capsule.get("env").get(key);
                        out.push_str(&format!(
                            "{} env-{key}: capsule={} current={}\n",
                            if prior == &now { "ok   " } else { "WARN " },
                            helpers::display(prior),
                            helpers::display(&now)
                        ));
                    }
                    for old in capsule.get("data").array().unwrap_or(&[]) {
                        let name = old.text("name");
                        let now = data(ctx, &[name.to_owned()]).ok();
                        let same = now
                            .as_ref()
                            .and_then(|v| v.array().ok())
                            .and_then(|a| a.first())
                            .is_some_and(|r| {
                                r.get("manifest_sha256") == old.get("manifest_sha256")
                            });
                        out.push_str(&format!(
                            "{} data-{name}: capsule={}\n",
                            if same { "ok   " } else { "WARN " },
                            old.text("manifest_sha256")
                        ));
                    }
                    Ok((i32::from(drift), out.into_bytes(), vec![]))
                }
                _ => Ok(success(reproduce(ctx, &capsule)?)),
            }
        }
        "whence" => {
            require(opts.pos.len() == 1, "whence requires one file")?;
            let target = helpers::absolute(&ctx.cwd, &opts.pos[0]);
            let digest = storage::hash_input(&target, u64::MAX)?;
            let mut out = String::new();
            for path in helpers::files(ctx, &directory(ctx), "capsule.json", 50000)? {
                let Ok(bytes) = storage::input(&path, storage::MAX_FILE) else {
                    continue;
                };
                let Ok(cap) = json::parse_bounded(&bytes, storage::MAX_FILE) else {
                    continue;
                };
                for row in cap.get("outputs").array().unwrap_or(&[]) {
                    let hashed = row.text("sha256") == digest;
                    let by_path = !row.get("hashed").truth()
                        && helpers::absolute(Path::new(cap.text("cwd")), row.text("path"))
                            == target;
                    if hashed || by_path {
                        out.push_str(&format!(
                            "{}  {}  ({} match: {})\n",
                            cap.text("id"),
                            cap.text("ts"),
                            if hashed { "sha" } else { "path" },
                            row.text("path")
                        ));
                    }
                }
            }
            if out.is_empty() {
                Ok((
                    1,
                    vec![],
                    b"no run produced this file (no matching output sha)\n".to_vec(),
                ))
            } else {
                Ok(success(out))
            }
        }

        _ => Err(error(2, HELP)),
    }
}

fn quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

/// A no-ledger capture needs the same child ownership and cancellation protocol
/// as native runs, without entering the ledger-producing execution adapter.
fn environment(ctx: &Context<'_>, bundle: &Path) -> Result<Value> {
    let python = std::env::var("OMS_PROJECT_PYTHON")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            for base in [".venv", "venv"] {
                let path = ctx.repo.join(base).join("bin/python");
                if path.is_file() {
                    return path.to_string_lossy().into_owned();
                }
            }
            "python3".into()
        });
    let probe = |argv: &[&str]| {
        helpers::query(ctx, argv)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let mut env = object([
        ("interpreter", string(&python)),
        (
            "python",
            probe(&[
                &python,
                "-c",
                "import platform;print(platform.python_version())",
            ])
            .map(string)
            .unwrap_or(Value::Null),
        ),
        (
            "torch",
            probe(&[&python, "-c", "import torch;print(torch.__version__)"])
                .map(string)
                .unwrap_or(Value::Null),
        ),
        (
            "cuda",
            probe(&[&python, "-c", "import torch;print(torch.version.cuda)"])
                .map(string)
                .unwrap_or(Value::Null),
        ),
        (
            "host",
            probe(&["hostname", "-s"])
                .map(|s| string(s.chars().take(64).collect::<String>()))
                .unwrap_or(Value::Null),
        ),
        (
            "cpu_count",
            number(
                std::thread::available_parallelism()
                    .map(usize::from)
                    .unwrap_or(1),
            ),
        ),
        (
            "modules",
            std::env::var("LOADEDMODULES")
                .ok()
                .map(|s| json::list(s.split(':').filter(|s| !s.is_empty()).take(128)))
                .filter(Value::truth)
                .unwrap_or(Value::Null),
        ),
        ("conda", Value::Null),
        ("env_vars", json::empty()),
    ]);
    let mut variables = json::empty();
    for name in [
        "CUDA_VISIBLE_DEVICES",
        "OMP_NUM_THREADS",
        "SLURM_JOB_ID",
        "SLURM_ARRAY_TASK_ID",
        "SLURM_JOB_NODELIST",
        "SLURM_JOB_PARTITION",
    ] {
        if let Ok(value) = std::env::var(name)
            && !value.is_empty()
        {
            variables.set(
                name,
                string(
                    value
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(256)
                        .collect::<String>(),
                ),
            )?;
        }
    }
    env.set(
        "env_vars",
        if variables.object()?.is_empty() {
            Value::Null
        } else {
            variables
        },
    )?;
    if let Ok(name) = std::env::var("CONDA_DEFAULT_ENV")
        && !name.is_empty()
    {
        let urls = regex::Regex::new(r"://[^/\s@]*@|/t/[^/\s]+/").expect("static expression");
        for tool in ["conda", "mamba"] {
            if let Some(body) = probe(&[tool, "env", "export", "--no-builds"]) {
                let mut clean = String::new();
                let mut skipping = false;
                for line in body.lines() {
                    if line.starts_with("prefix:") {
                        continue;
                    }
                    if line.starts_with("variables:") {
                        skipping = true;
                        continue;
                    }
                    if skipping && (line.starts_with([' ', '\t', '-']) || line.trim().is_empty()) {
                        continue;
                    }
                    skipping = false;
                    clean.push_str(line);
                    clean.push('\n');
                }
                let mut conda = object([
                    ("env", string(&name)),
                    ("tool", string(tool)),
                    (
                        "export_sha256",
                        if clean.trim().is_empty() {
                            Value::Null
                        } else {
                            string(json::sha(clean.as_bytes()))
                        },
                    ),
                ]);
                if clean.len() <= 1024 * 1024
                    && !urls.is_match(&clean)
                    && helpers::scrub(&string(&clean)).is_ok()
                {
                    storage::replace_locked(
                        &ctx.state_repo,
                        &bundle.join("env.conda.yml"),
                        clean.as_bytes(),
                    )?;
                } else {
                    conda.set("withheld", Value::Bool(true))?;
                }
                env.set("conda", conda)?;
                break;
            }
        }
    }
    if let Ok(bytes) = storage::input(&ctx.repo.join("uv.lock"), storage::MAX_FILE) {
        storage::replace_locked(&ctx.state_repo, &bundle.join("env.uv.lock"), &bytes)?;
    } else if let Some(freeze) = probe(&[&python, "-m", "pip", "freeze"])
        && helpers::scrub(&string(&freeze)).is_ok()
    {
        env.set("freeze_sha256", string(json::sha(freeze.as_bytes())))?;
        storage::replace_locked(
            &ctx.state_repo,
            &bundle.join("env.freeze.txt"),
            freeze.as_bytes(),
        )?;
    }
    Ok(env)
}

fn reproduce(ctx: &Context<'_>, cap: &Value) -> Result<String> {
    let id = cap.text("id");
    let bundle = directory(ctx).join(id);
    let git = cap.get("git");
    let env = cap.get("env");
    let mut out = format!(
        "# Reproduce capsule {id} (captured {} by {})\ncd {}\n",
        cap.text("ts"),
        cap.text("agent"),
        quote(cap.text("cwd"))
    );
    if !["none", "no-commit", ""].contains(&git.text("commit_full")) {
        out.push_str(&format!(
            "git checkout {}\n",
            quote(git.text("commit_full"))
        ));
    }
    if !git.text("diff_file").is_empty() {
        out.push_str(&format!(
            "git apply {}   # restore uncommitted changes at capture time\n",
            quote(&bundle.join(git.text("diff_file")).to_string_lossy())
        ));
    }
    if bundle.join("env.uv.lock").exists() {
        out.push_str(&format!(
            "uv sync --frozen   # from {}/env.uv.lock\n",
            bundle.display()
        ));
    } else if bundle.join("env.freeze.txt").exists() {
        out.push_str(&format!(
            "uv pip install -r {}   # or: pip install -r ...\n",
            quote(&bundle.join("env.freeze.txt").to_string_lossy())
        ));
    }
    out.push_str(&format!(
        "# env at capture: python={} torch={} cuda={}\n",
        helpers::display(env.get("python")),
        helpers::display(env.get("torch")),
        helpers::display(env.get("cuda"))
    ));
    if env.get("conda").object().is_ok() {
        out.push_str(&format!(
            "# conda env at capture: {}{}\n",
            env.get("conda").text("env"),
            if bundle.join("env.conda.yml").exists() {
                format!(
                    "; recreate with: conda env create -f {}",
                    quote(&bundle.join("env.conda.yml").to_string_lossy())
                )
            } else {
                " (export not saved)".into()
            }
        ));
    }
    if let Ok(modules) = env.get("modules").strings()
        && !modules.is_empty()
    {
        out.push_str(&format!("# modules at capture: {}\n", modules.join(" ")));
    }
    if let Ok(seeds) = cap.get("seeds").strings()
        && !seeds.is_empty()
    {
        out.push_str(&format!("# seeds: {}\n", seeds.join(", ")));
    }
    for row in cap.get("data").array().unwrap_or(&[]) {
        out.push_str(&format!(
            "# data at capture: {} manifest {}; confirm with: oms run manifest check --name {}\n",
            row.text("name"),
            row.text("manifest_sha256")
                .chars()
                .take(12)
                .collect::<String>(),
            row.text("name")
        ));
    }
    out.push_str("# command:\n");
    out.push_str(
        &cap.get("command")
            .strings()?
            .into_iter()
            .map(quote)
            .collect::<Vec<_>>()
            .join(" "),
    );
    out.push('\n');
    Ok(out)
}

// Process Run Crate 0.6 extends RO-Crate 1.3, so the base spec follows the profile.
const RO_CRATE_CONTEXT: &str = "https://w3id.org/ro/crate/1.3/context";
const RO_CRATE_SPEC: &str = "https://w3id.org/ro/crate/1.3";
const PROCESS_RUN_CRATE: &str = "https://w3id.org/ro/wfrun/process/0.6";
const BUNDLE_FILES: [(&str, &str, &str); 6] = [
    ("capsule.json", "OMS run capsule record", "application/json"),
    (
        "output.log",
        "Merged stdout and stderr of the command",
        "text/plain",
    ),
    (
        "uncommitted.diff",
        "Uncommitted changes against the recorded commit",
        "",
    ),
    (
        "env.conda.yml",
        "Conda environment export without builds or prefix",
        "application/yaml",
    ),
    ("env.uv.lock", "Copy of the project uv.lock", ""),
    (
        "env.freeze.txt",
        "pip freeze of the project interpreter",
        "text/plain",
    ),
];

fn reference(id: &str) -> Value {
    object([("@id", string(id))])
}

fn references(ids: &[String]) -> Option<Value> {
    match ids {
        [] => None,
        [id] => Some(reference(id)),
        _ => Some(Value::Array(ids.iter().map(|id| reference(id)).collect())),
    }
}

/// Only a full 64-hex digest is a schema.org `sha256`; a recorded prefix becomes a
/// labelled identifier so consumers never compare it as a whole-file hash.
fn digest(entity: &mut Value, raw: &str) -> Result<Option<Value>> {
    if json::hex(raw, 64) {
        entity.set("sha256", string(raw))?;
        return Ok(None);
    }
    if raw.is_empty() || raw.len() >= 64 || !json::hex(raw, raw.len()) {
        return Ok(None);
    }
    let id = format!(
        "#{}-sha256-prefix",
        entity.text("@id").trim_start_matches('#')
    );
    entity.set("identifier", reference(&id))?;
    Ok(Some(object([
        ("@id", string(&id)),
        ("@type", string("PropertyValue")),
        (
            "name",
            string(format!("SHA-256 prefix ({} hex digits)", raw.len())),
        ),
        ("propertyID", string("sha256-prefix")),
        ("value", string(raw)),
    ])))
}

/// Recorded paths are relative to the capture cwd or absolute, never to the bundle
/// root that `localPath` resolves against, so the original path of a `#`-renamed
/// entity goes in `alternateName` as Process Run Crate prescribes.
fn local_file(id: &str, path: &str) -> Value {
    object([
        ("@id", string(id)),
        ("@type", string("File")),
        (
            "name",
            string(
                Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path),
            ),
        ),
        ("alternateName", string(path)),
    ])
}

/// RO-Crate metadata whose root is the capsule bundle directory. `files` lists the
/// bundle files present with their byte sizes; `sha256` is the full digest of
/// capsule.json. The recorded cwd, interpreter and host name are not exported, nor
/// the agent label, which names a tool rather than the Person or Organization the
/// profile's `agent` expects. Config and output paths and the note are exported
/// verbatim, argv shell-quoted.
fn ro_crate(cap: &Value, sha256: &str, files: &[(&str, u64)]) -> Result<Value> {
    let id = cap.text("id");
    let ts = cap.text("ts");
    let start =
        crate::parse_timestamp(ts).ok_or_else(|| error(2, "capsule has no ISO 8601 timestamp"))?;
    let action_id = format!("#capsule-{id}");
    let (mut entities, mut extras, mut parts) = (Vec::new(), Vec::new(), Vec::new());
    for &(name, size) in files {
        let Some(&(_, description, format)) = BUNDLE_FILES.iter().find(|f| f.0 == name) else {
            continue;
        };
        let mut file = object([
            ("@id", string(name)),
            ("@type", string("File")),
            ("name", string(name)),
            ("description", string(description)),
            ("contentSize", string(size.to_string())),
        ]);
        if !format.is_empty() {
            file.set("encodingFormat", string(format))?;
        }
        let recorded = match name {
            "capsule.json" => sha256,
            "output.log" => cap.text("log_sha256"),
            "uncommitted.diff" => cap.get("git").text("diff_sha256"),
            "env.conda.yml" => cap.get("env").get("conda").text("export_sha256"),
            "env.freeze.txt" => cap.get("env").text("freeze_sha256"),
            _ => "",
        };
        extras.extend(digest(&mut file, recorded)?);
        parts.push(name.to_owned());
        entities.push(file);
    }
    let mut inputs = parts
        .iter()
        .filter(|id| id.starts_with("env.") || *id == "uncommitted.diff")
        .cloned()
        .collect::<Vec<_>>();
    for (i, row) in cap.get("configs").array().unwrap_or(&[]).iter().enumerate() {
        if row.text("path").is_empty() {
            continue;
        }
        let mut file = local_file(&format!("#config-{i}"), row.text("path"));
        extras.extend(digest(&mut file, row.text("sha256"))?);
        inputs.push(file.text("@id").to_owned());
        entities.push(file);
    }
    for (i, seed) in cap
        .get("seeds")
        .strings()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
    {
        inputs.push(format!("#seed-{i}"));
        entities.push(object([
            ("@id", string(format!("#seed-{i}"))),
            ("@type", string("PropertyValue")),
            ("name", string("seed")),
            ("value", string(seed)),
        ]));
    }
    let mut outputs: Vec<String> = parts
        .iter()
        .filter(|p| *p == "output.log")
        .cloned()
        .collect();
    let mut complete = cap.get("outputs").array().is_ok()
        && (cap.opt("log_sha256").is_none() || !outputs.is_empty());
    for (i, row) in cap.get("outputs").array().unwrap_or(&[]).iter().enumerate() {
        complete &=
            matches!(row.get("hashed"), Value::Bool(true)) && json::hex(row.text("sha256"), 64);
        if !matches!(row.get("exists"), Value::Bool(true)) || row.text("path").is_empty() {
            complete = false;
            continue;
        }
        let mut file = local_file(&format!("#output-{i}"), row.text("path"));
        if matches!(row.get("hashed"), Value::Bool(true)) {
            if let Ok(size) = row.get("size").int() {
                file.set("contentSize", string(size.to_string()))?;
            }
            extras.extend(digest(&mut file, row.text("sha256"))?);
        } else {
            // Capture hashes only regular files, so an unhashed output may be a
            // directory whose recorded size is not a content size.
            file.set("@type", string("CreativeWork"))?;
        }
        outputs.push(file.text("@id").to_owned());
        entities.push(file);
    }
    let mut action = object([
        ("@id", string(&action_id)),
        ("@type", string("CreateAction")),
        ("name", string(format!("Capsule run {id}"))),
        ("startTime", string(ts)),
    ]);
    if let Some(end) = cap
        .get("result")
        .get("duration_s")
        .int()
        .ok()
        .and_then(|d| i64::try_from(d).ok())
        .filter(|d| *d >= 0)
        .and_then(|d| start.checked_add(d))
        .and_then(|end| timestamp(end).ok())
    {
        action.set("endTime", string(end))?;
    }
    let note = cap.text("note");
    let mut root = object([
        ("@id", string("./")),
        ("@type", string("Dataset")),
        ("name", string(format!("OMS run capsule {id}"))),
        (
            "description",
            string(if note.is_empty() {
                "Local provenance of one command run recorded by oms run capsule."
            } else {
                note
            }),
        ),
        ("datePublished", string(ts)),
        (
            "license",
            string("No license was recorded; reuse terms are unknown."),
        ),
        ("mentions", reference(&action_id)),
    ]);
    // Consumers of the process profile may assume success without a status.
    // Retain the base graph when either the instrument or outcome is unknown.
    let exit = cap.get("result").get("exit").int().ok();
    if let Ok(command) = cap.get("command").strings()
        && let Some(program) = command.first().filter(|s| !s.trim().is_empty())
    {
        action.set("instrument", reference("#program"))?;
        let mut instrument = object([
            ("@id", string("#program")),
            ("@type", string("SoftwareApplication")),
            ("name", string(program)),
        ]);
        let url = cap.text("program_url");
        let version = cap.text("program_version");
        if program_metadata(url, version) {
            instrument.set("url", string(url))?;
            instrument.set("version", string(version))?;
        }
        entities.push(instrument);
        let argv = command.into_iter().map(quote).collect::<Vec<_>>();
        action.set("description", string(argv.join(" ")))?;
    }
    // Successful exit alone does not establish that the declared outputs were captured.
    if let Some(code) = exit {
        entities.push(object([
            ("@id", string("#exit")),
            ("@type", string("PropertyValue")),
            ("name", string("exit status")),
            ("value", number(code)),
        ]));
        outputs.push("#exit".into());
    }
    let outcome = exit.filter(|c| *c != 0 || complete);
    if outcome.is_some() && action.opt("instrument").is_some() {
        root.set("conformsTo", reference(PROCESS_RUN_CRATE))?;
        entities.push(object([
            ("@id", string(PROCESS_RUN_CRATE)),
            ("@type", json::list(["CreativeWork", "Profile"])),
            ("name", string("Process Run Crate")),
            ("version", string("0.6")),
        ]));
    }
    // HEAD identifies the project baseline even if the command was external
    // or the working tree had uncommitted changes.
    let commit = cap.get("git").text("commit_full");
    if json::hex(commit, 40) || json::hex(commit, 64) {
        inputs.push("#source".into());
        root.set(
            "mentions",
            Value::Array(vec![reference(&action_id), reference("#source")]),
        )?;
        entities.push(object([
            ("@id", string("#source")),
            ("@type", string("CreativeWork")),
            ("name", string("Project source at the recorded Git commit")),
            ("version", string(commit)),
        ]));
    }
    if let Some(value) = references(&parts) {
        root.set("hasPart", value)?;
    }
    if let Some(value) = references(&inputs) {
        action.set("object", value)?;
    }
    if let Some(value) = references(&outputs) {
        action.set("result", value)?;
    }
    if let Some(code) = outcome {
        let status = if code == 0 { "Completed" } else { "Failed" };
        action.set(
            "actionStatus",
            reference(&format!("http://schema.org/{status}ActionStatus")),
        )?;
        if code != 0 {
            action.set("error", string(format!("exit status {code}")))?;
        }
    }
    let mut graph = vec![
        object([
            ("@id", string("ro-crate-metadata.json")),
            ("@type", string("CreativeWork")),
            ("about", reference("./")),
            ("conformsTo", reference(RO_CRATE_SPEC)),
        ]),
        root,
        action,
    ];
    graph.extend(entities);
    graph.extend(extras);
    Ok(object([
        ("@context", string(RO_CRATE_CONTEXT)),
        ("@graph", Value::Array(graph)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(value: serde_json::Value) -> Value {
        json::parse(value.to_string().as_bytes()).unwrap()
    }

    fn full() -> Value {
        parse(serde_json::json!({
            "schema": 1,
            "id": "20261214T010203Z-0123456789ab",
            "ts": "2026-12-14T01:02:03Z",
            "agent": "codex",
            "cwd": "/work/project",
            "note": "baseline sweep",
            "git": {
                "commit_full": "b".repeat(40),
                "commit_short": "bbbbbbb",
                "branch": "main",
                "dirty": 1,
                "diff_sha256": "c".repeat(16),
                "diff_file": "uncommitted.diff",
            },
            "env": {
                "interpreter": "/work/project/.venv/bin/python",
                "host": "gpu-node7",
                "freeze_sha256": "d".repeat(64),
                "conda": null,
            },
            "configs": [{"path": "conf/train.json", "sha256": "e".repeat(32), "params_status": "recorded"}],
            "outputs": [
                {"path": "out/model.pt", "exists": true, "hashed": true, "size": 2048, "sha256": "f".repeat(64)},
                {"path": "out/missing.pt", "exists": false, "hashed": false},
                {"path": "ckpts", "exists": true, "hashed": false, "size": 4096},
            ],
            "seeds": ["7"],
            "command": ["python", "train.py", "--tag", "two words"],
            "log_file": "output.log",
            "result": {"exit": 0, "duration_s": 3725, "metrics": null},
        }))
    }

    const FILES: [(&str, u64); 4] = [
        ("capsule.json", 321),
        ("output.log", 12),
        ("uncommitted.diff", 40),
        ("env.freeze.txt", 64),
    ];

    fn entity<'a>(metadata: &'a Value, id: &str) -> Option<&'a Value> {
        metadata
            .get("@graph")
            .array()
            .unwrap()
            .iter()
            .find(|e| e.text("@id") == id)
    }

    fn text_of(value: &Value) -> String {
        String::from_utf8(json::canonical(value).unwrap()).unwrap()
    }

    fn refs(ids: &[&str]) -> Value {
        Value::Array(ids.iter().map(|id| reference(id)).collect())
    }

    #[test]
    fn ro_crate_projects_capsule_onto_process_run_crate() {
        let capsule_sha = "9".repeat(64);
        let out = ro_crate(&full(), &capsule_sha, &FILES).unwrap();
        let at = |id| entity(&out, id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(
            out.text("@context"),
            "https://w3id.org/ro/crate/1.3/context"
        );

        let descriptor = at("ro-crate-metadata.json");
        assert_eq!(descriptor.text("@type"), "CreativeWork");
        assert_eq!(descriptor.get("about"), &reference("./"));
        assert_eq!(
            descriptor.get("conformsTo"),
            &reference("https://w3id.org/ro/crate/1.3")
        );

        let root = at("./");
        assert_eq!(root.text("@type"), "Dataset");
        assert_eq!(root.text("description"), "baseline sweep");
        assert_eq!(root.text("datePublished"), "2026-12-14T01:02:03Z");
        assert!(!root.text("name").is_empty() && !root.text("license").is_empty());
        assert!(root.opt("conformsTo").is_none());
        assert_eq!(
            root.get("hasPart"),
            &refs(&[
                "capsule.json",
                "output.log",
                "uncommitted.diff",
                "env.freeze.txt"
            ])
        );
        assert_eq!(
            root.get("mentions"),
            &refs(&["#capsule-20261214T010203Z-0123456789ab", "#source"])
        );
        let mut captured = full();
        captured
            .set(
                "outputs",
                Value::Array(vec![captured.get("outputs").array().unwrap()[0].clone()]),
            )
            .unwrap();
        let success = ro_crate(&captured, &capsule_sha, &FILES).unwrap();
        assert_eq!(
            entity(&success, "./").unwrap().get("conformsTo"),
            &reference(PROCESS_RUN_CRATE)
        );
        assert_eq!(
            entity(&success, "#capsule-20261214T010203Z-0123456789ab")
                .unwrap()
                .get("actionStatus"),
            &reference("http://schema.org/CompletedActionStatus")
        );
        let profile = entity(&success, PROCESS_RUN_CRATE).unwrap();
        assert_eq!(
            profile.get("@type").strings().unwrap(),
            ["CreativeWork", "Profile"]
        );

        assert_eq!(at("capsule.json").text("sha256"), capsule_sha);
        assert_eq!(at("capsule.json").text("contentSize"), "321");
        assert_eq!(at("env.freeze.txt").text("sha256"), "d".repeat(64));
        assert!(at("output.log").opt("sha256").is_none());
        assert!(at("output.log").opt("identifier").is_none());

        // Recorded 16- and 32-hex prefixes are labelled, never schema.org sha256.
        for (id, prefix) in [
            ("uncommitted.diff", "c".repeat(16)),
            ("#config-0", "e".repeat(32)),
        ] {
            let file = at(id);
            assert!(file.opt("sha256").is_none(), "{id} prefix shown as sha256");
            let pv = at(file.get("identifier").text("@id"));
            assert_eq!(pv.text("@type"), "PropertyValue");
            assert_eq!(pv.text("propertyID"), "sha256-prefix");
            assert_eq!(pv.text("value"), prefix);
        }
        assert_eq!(at("#config-0").text("alternateName"), "conf/train.json");
        assert!(!text_of(&out).contains("localPath"));
        assert_eq!(at("#output-0").text("sha256"), "f".repeat(64));
        assert_eq!(at("#output-0").text("contentSize"), "2048");
        assert!(entity(&out, "#output-1").is_none());
        // An unhashed output may be a directory: no File type, size or digest.
        let unhashed = at("#output-2");
        assert_eq!(unhashed.text("@type"), "CreativeWork");
        assert_eq!(unhashed.text("alternateName"), "ckpts");
        assert!(unhashed.opt("contentSize").is_none() && unhashed.opt("sha256").is_none());

        let action = at("#capsule-20261214T010203Z-0123456789ab");
        assert_eq!(action.text("@type"), "CreateAction");
        assert_eq!(
            action.text("description"),
            "'python' 'train.py' '--tag' 'two words'"
        );
        assert_eq!(action.text("startTime"), "2026-12-14T01:02:03Z");
        assert_eq!(action.text("endTime"), "2026-12-14T02:04:08Z");
        let program = at(action.get("instrument").text("@id"));
        assert_eq!(program.text("@type"), "SoftwareApplication");
        assert_eq!(program.text("name"), "python");
        assert!(program.opt("version").is_none() && program.opt("softwareVersion").is_none());
        let source = at("#source");
        assert_eq!(source.text("@type"), "CreativeWork");
        assert_eq!(source.text("version"), "b".repeat(40));
        assert!(action.opt("agent").is_none() && entity(&out, "#agent").is_none());
        assert_eq!(
            action.get("object"),
            &refs(&[
                "uncommitted.diff",
                "env.freeze.txt",
                "#config-0",
                "#seed-0",
                "#source"
            ])
        );
        assert_eq!(at("#seed-0").text("value"), "7");
        assert_eq!(
            action.get("result"),
            &refs(&["output.log", "#output-0", "#output-2", "#exit"])
        );
        assert!(action.opt("actionStatus").is_none());
        assert!(at("#exit").get("value").is_int(0));
        assert!(action.opt("error").is_none());

        let text = text_of(&out);
        assert!(!text.contains("/work/project") && !text.contains("gpu-node7"));
    }

    #[test]
    fn ro_crate_omits_fields_the_capsule_did_not_record() {
        let sparse = parse(serde_json::json!({
            "schema": 1,
            "id": "x1",
            "ts": "2026-12-14T01:02:03Z",
            "git": {"commit_full": "none", "diff_sha256": ""},
            "result": {"exit": 2},
        }));
        let out = ro_crate(&sparse, &"9".repeat(64), &[("capsule.json", 10)]).unwrap();
        let root = entity(&out, "./").unwrap();
        assert_eq!(root.get("hasPart"), &reference("capsule.json"));
        assert!(!root.text("description").is_empty());
        let action = entity(&out, "#capsule-x1").unwrap();
        for key in ["endTime", "object", "description", "instrument"] {
            assert!(action.opt(key).is_none(), "unrecorded {key} was emitted");
        }
        assert_eq!(
            action.get("actionStatus"),
            &reference("http://schema.org/FailedActionStatus")
        );
        assert_eq!(action.text("error"), "exit status 2");
        assert!(root.opt("conformsTo").is_none() && entity(&out, PROCESS_RUN_CRATE).is_none());
        assert!(entity(&out, "#source").is_none() && entity(&out, "#program").is_none());
        assert_eq!(root.get("mentions"), &reference("#capsule-x1"));

        let mut external = sparse.clone();
        external
            .set("command", json::list(["/bin/bash", "-c", "exit 2"]))
            .unwrap();
        let out = ro_crate(&external, "", &[]).unwrap();
        assert_eq!(entity(&out, "#program").unwrap().text("name"), "/bin/bash");
        assert!(entity(&out, "#source").is_none());
        assert_eq!(
            entity(&out, "./").unwrap().get("conformsTo"),
            &reference(PROCESS_RUN_CRATE)
        );

        external.remove("result");
        let out = ro_crate(&external, "", &[]).unwrap();
        assert!(entity(&out, "./").unwrap().opt("conformsTo").is_none());
        assert!(
            entity(&out, "#capsule-x1")
                .unwrap()
                .opt("actionStatus")
                .is_none()
        );
        assert_eq!(entity(&out, "#program").unwrap().text("name"), "/bin/bash");

        external
            .set("result", parse(serde_json::json!({"exit": 0})))
            .unwrap();
        for inventoried in [false, true] {
            if inventoried {
                external.set("outputs", Value::Array(vec![])).unwrap();
            }
            let out = ro_crate(&external, "", &[]).unwrap();
            assert_eq!(
                entity(&out, "./").unwrap().opt("conformsTo").is_some(),
                inventoried
            );
            assert_eq!(
                entity(&out, "#capsule-x1")
                    .unwrap()
                    .opt("actionStatus")
                    .is_some(),
                inventoried
            );
        }

        let mut undated = sparse.clone();
        undated.remove("ts");
        assert!(ro_crate(&undated, "", &[]).is_err());
    }

    #[test]
    fn ro_crate_graph_is_flat_and_references_resolve() {
        let external = [
            "https://w3id.org/ro/crate/1.3",
            "http://schema.org/CompletedActionStatus",
            "http://schema.org/FailedActionStatus",
        ];
        for (capsule, files) in [
            (full(), &FILES[..]),
            (
                parse(serde_json::json!({"schema": 1, "id": "x2", "ts": "2026-12-14T01:02:03Z"})),
                &[][..],
            ),
        ] {
            let out = ro_crate(&capsule, &"9".repeat(64), files).unwrap();
            let graph = out.get("@graph").array().unwrap();
            let ids: Vec<&str> = graph.iter().map(|e| e.text("@id")).collect();
            for entity in graph {
                for (key, value) in entity.object().unwrap() {
                    let values = match value {
                        Value::Array(items) => items.as_slice(),
                        other => std::slice::from_ref(other),
                    };
                    for value in values.iter().filter(|v| v.object().is_ok()) {
                        let target = value.text("@id");
                        assert_eq!(
                            value.object().unwrap().len(),
                            1,
                            "nested node in {}",
                            String::from_utf8_lossy(key)
                        );
                        assert!(
                            ids.contains(&target) || external.contains(&target),
                            "dangling reference {target}"
                        );
                    }
                }
            }
        }
    }

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn capsule_records_one_observation() {
        use oms_command_runs::{RunLink, Service, Services};
        use std::fs;
        // Use a clean subprocess so ambient state paths, tools and CURRENT never leak in.
        if std::env::var_os("OMS_TEST_CAPSULE_ROOT").as_deref()
            != Some(std::env::current_dir().unwrap().as_os_str())
        {
            let root = std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(crate::random_id("oms-observation-").unwrap());
            fs::create_dir(&root).unwrap();
            let scratch = Scratch(root);
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&scratch.0)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &scratch.0)
                .env("OMS_TEST_CAPSULE_ROOT", &scratch.0)
                .env("SLURM_JOB_ID", "9000")
                .env("OMS_METRICS_MAX_BYTES", storage::MAX_FILE.to_string())
                .env("OMS_PROJECT_PYTHON", "/bin/false")
                .args(["--exact", "capsule::tests::capsule_records_one_observation"])
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        struct Companion;
        impl Services for Companion {
            fn available(&self, service: Service) -> bool {
                if matches!(service, Service::RunLink) {
                    fs::write("scores", br#"{"loss":99}"#).unwrap();
                    true
                } else {
                    matches!(service, Service::Digest)
                }
            }
            fn digest(
                &mut self,
                request: oms_command_runs::DigestRequest<'_>,
            ) -> oms_command_runs::Result<Vec<u8>> {
                Ok(request.accounting.stdout.to_vec())
            }
            fn link(&mut self, link: RunLink<'_>) -> oms_command_runs::Result<()> {
                assert_eq!(link.run_id, "before");
                Ok(())
            }
        }
        let root = std::env::current_dir().unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        fs::create_dir_all(".oms/runs").unwrap();
        fs::write(".oms/runs/CURRENT", format!("before {}", epoch())).unwrap();
        let interrupted = AtomicBool::new(false);
        let ctx = Context {
            runtime: None,
            cwd: root.clone(),
            repo: root.clone(),
            state_repo: root.clone(),
            interrupted: &interrupted,
        };
        fs::write("a", "old").unwrap();
        fs::write("b", "same").unwrap();
        fs::File::create("large")
            .unwrap()
            .set_len(storage::MAX_FILE as u64 + 1)
            .unwrap();
        let args = [
            "run", "--metrics", "scores", "--output", "a", "--output", "b", "--output", "c",
            "--output", "large", "--output", "scores", "--", "sh", "-c",
            r#"echo ran >> count; echo '{"loss":1}' > scores; echo "after $(date +%s)" > .oms/runs/CURRENT; echo new > a; echo new > c; exit 7"#,
        ].map(OsString::from);
        let (code, id, err) = run_with_elapsed(&args, &ctx, &mut Companion, |_| 37).unwrap();
        assert_eq!(code, 7, "{}", String::from_utf8_lossy(&err));
        assert_eq!(fs::read_to_string("count").unwrap(), "ran\n");
        let (capsule, _) = load(&ctx, std::str::from_utf8(&id).unwrap().trim()).unwrap();
        let row = json::parse(
            &fs::read("docs/EXPERIMENTS.jsonl")
                .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&err))),
        )
        .unwrap();
        let result = capsule.get("result");
        assert_eq!(result.get("duration_s"), &number(37));
        assert_eq!(row.get("exit"), result.get("exit"));
        assert_eq!(row.text("run_id"), "before");
        assert_eq!(capsule.text("run_id"), "before");
        assert_eq!(row.text("capsule_id"), capsule.text("id"));
        assert_eq!(result.get("metrics").get("loss"), &number(1));
        assert_eq!(row.get("metrics"), result.get("metrics"));
        assert_eq!(row.get("duration_s"), result.get("duration_s"));
        assert_eq!(row.text("started_at"), capsule.text("ts"));
        assert_eq!(result.text("metrics_change"), "created");
        let changes: Vec<_> = capsule
            .get("outputs")
            .array()
            .unwrap()
            .iter()
            .map(|r| r.text("change"))
            .collect();
        assert_eq!(
            changes,
            ["changed", "unchanged", "created", "unknown", "created"]
        );
        assert_eq!(
            capsule.get("outputs").array().unwrap()[4].text("sha256"),
            json::sha(b"{\"loss\":1}\n")
        );
        fs::remove_file(".oms/runs/CURRENT").unwrap();
        let human = ["pass", "word", "=", "example-value"].concat();
        fs::write(
            "log",
            r#"{"cmd":["true"],"git_sha":"no-commit","dirty_hash":"","note":"private-previous-note"}
"#,
        )
        .unwrap();
        for (name, data, status) in [
            ("missing", None, "missing"),
            (
                "oversize",
                Some(" ".repeat(storage::MAX_FILE + 1)),
                "too_large",
            ),
            ("invalid", Some("not valid".into()), "invalid"),
            ("nested", Some(r#"{"nested":{}}"#.into()), "no_scalars"),
            (
                "sensitive",
                Some(format!(r#"{{"loss":"{human}"}}"#)),
                "sensitive",
            ),
            (
                "larger",
                Some(" ".repeat(4 * 1024 * 1024) + r#"{"loss":7}"#),
                "recorded",
            ),
        ] {
            if let Some(data) = data {
                fs::write(name, data).unwrap();
            }
            let args =
                ["run", "--metrics", name, "--ledger", "log", "--", "true"].map(OsString::from);
            let (code, id, err) = run(&args, &ctx, &mut Companion).unwrap();
            assert_eq!(code, 0);
            let ledger = fs::read_to_string("log").unwrap();
            let row = json::parse(ledger.lines().last().unwrap().as_bytes()).unwrap();
            assert_eq!(row.text("metrics_status"), status);
            assert_eq!(row.opt("metrics").is_some(), status == "recorded");
            assert!(!ledger.contains("example-value"));
            assert!(!String::from_utf8_lossy(&err).contains("example-value"));
            assert!(!String::from_utf8_lossy(&err).contains("private-previous-note"));
            if name == "larger" {
                let (capsule, _) = load(&ctx, std::str::from_utf8(&id).unwrap().trim()).unwrap();
                assert_eq!(capsule.get("result").text("metrics_change"), "unchanged");
                assert_eq!(capsule.get("result").get("metrics"), row.get("metrics"));
            }
        }
        // Local-only capsules historically allow regular hard-linked inputs.
        // A tracked companion still requires single-link evidence.
        fs::write("local-source", br#"{"loss":5}"#).unwrap();
        fs::hard_link("local-source", "local-link").unwrap();
        let args = [
            "run",
            "--metrics",
            "local-link",
            "--no-ledger",
            "--",
            "true",
        ]
        .map(OsString::from);
        let (code, id, _) = run(&args, &ctx, &mut Companion).unwrap();
        assert_eq!(code, 0);
        let (local, _) = load(&ctx, std::str::from_utf8(&id).unwrap().trim()).unwrap();
        assert_eq!(local.get("result").get("metrics").get("loss"), &number(5));
        assert_eq!(
            fs::read_to_string("docs/EXPERIMENTS.jsonl")
                .unwrap()
                .lines()
                .count(),
            1
        );
        let args = [
            "run",
            "--metrics",
            "local-link",
            "--ledger",
            "linked-log",
            "--",
            "true",
        ]
        .map(OsString::from);
        let (code, _, _) = run(&args, &ctx, &mut Companion).unwrap();
        assert_eq!(code, 0);
        let tracked = json::parse(&fs::read("linked-log").unwrap()).unwrap();
        assert_eq!(tracked.text("metrics_status"), "unreadable");
        assert!(tracked.opt("metrics").is_none());
        std::os::unix::fs::symlink("scores", "unsafe").unwrap();
        let args = [
            "run",
            "--metrics",
            "unsafe",
            "--",
            "sh",
            "-c",
            "echo unsafe >> count",
        ]
        .map(OsString::from);
        assert!(run(&args, &ctx, &mut Companion).is_err());
        let args = [
            "run",
            "--metrics",
            "late",
            "--ledger",
            "late-log",
            "--",
            "sh",
            "-c",
            "ln -s scores late",
        ]
        .map(OsString::from);
        let (code, _, _) = run(&args, &ctx, &mut Companion).unwrap();
        assert_eq!(code, 0);
        let row = json::parse(&fs::read("late-log").unwrap()).unwrap();
        assert_eq!(row.text("metrics_status"), "unreadable");
        assert!(row.opt("metrics").is_none());
        fs::create_dir("broken").unwrap();
        let args = [
            "run",
            "--ledger",
            "broken",
            "--",
            "sh",
            "-c",
            "echo failed >> count; echo kept; exit 7",
        ]
        .map(OsString::from);
        let (code, id, err) = run(&args, &ctx, &mut Companion).unwrap();
        assert_eq!(code, 7);
        assert!(String::from_utf8_lossy(&err).contains("capsule still saved"));
        let (cap, _) = load(&ctx, std::str::from_utf8(&id).unwrap().trim()).unwrap();
        assert!(log_matches(&directory(&ctx).join(cap.text("id")), &cap));
        assert_eq!(fs::read_to_string("count").unwrap(), "ran\nfailed\n");

        use std::os::unix::fs::PermissionsExt;
        fs::write(
            "sbatch",
            r#"#!/bin/sh
echo submit >> count
echo "after $(date +%s)" > .oms/runs/CURRENT
echo '{"loss":2}' > scores
echo 777 >&2
echo 'Submitted batch job 123'
"#,
        )
        .unwrap();
        fs::set_permissions("sbatch", fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(".oms/runs/CURRENT", format!("before {}", epoch())).unwrap();
        let args = [
            "run",
            "--metrics",
            "scores",
            "--ledger",
            "sbatch-log",
            "--note",
            "experiment=trial",
            "--",
            "./sbatch",
        ]
        .map(OsString::from);
        let (code, id, err) = run_with_elapsed(&args, &ctx, &mut Companion, |_| 37).unwrap();
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let (cap, _) = load(&ctx, std::str::from_utf8(&id).unwrap().trim()).unwrap();
        let row = json::parse(&fs::read("sbatch-log").unwrap()).unwrap();
        assert_eq!(row.text("run_id"), "before");
        assert_eq!(row.get("duration_s"), &number(37));
        assert_eq!(row.get("metrics"), cap.get("result").get("metrics"));
        assert_eq!(row.get("metrics").get("loss"), &number(2));
        assert_eq!(cap.text("slurm_job_id"), "9000");
        assert_eq!(row.text("slurm_job_id"), "123");
        for record in [&cap, &row] {
            assert_eq!(record.text("slurm_allocation_job_id"), "9000");
            assert_eq!(record.text("slurm_submitted_job_id"), "123");
        }
        fs::write("sacct", "#!/bin/sh\necho '123|COMPLETED|0:0|01:00:00|X|2026-01-01T00:00:00|||gres/gpu=2|n|01:00:00|4|01:00:00|name|0'\n").unwrap();
        fs::set_permissions("sacct", fs::Permissions::from_mode(0o700)).unwrap();
        let mut native = oms_command_runs::Context::new(&root, &interrupted).unwrap();
        native
            .env
            .insert("OMS_SACCT_CMD".into(), root.join("sacct").into_os_string());
        native.env.insert("OMS_WORK_JOURNAL".into(), "0".into());
        let reconcile = |args: &[&str]| {
            let args = args.iter().map(OsString::from).collect::<Vec<_>>();
            let mut out = vec![];
            let mut err = vec![];
            let code = oms_command_runs::run(
                "run-reconcile",
                &args,
                &native,
                &mut Companion,
                &mut out,
                &mut err,
            );
            assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
            out
        };
        for _ in 0..2 {
            reconcile(&["apply", "--ledger", "sbatch-log"]);
        }
        let usage = reconcile(&[
            "usage",
            "--ledger",
            "sbatch-log",
            "--experiment",
            "trial",
            "--json",
        ]);
        let report = json::parse(&usage).unwrap();
        assert_eq!(report.get("gpu_hours"), &number("2.0"));
        let receipt = json::parse(&fs::read(".oms/runs/reconcile.jsonl").unwrap()).unwrap();
        assert_eq!(receipt.text("job_id"), "123");
        assert_eq!(
            fs::read_to_string("count").unwrap(),
            "ran\nfailed\nsubmit\n"
        );
    }

    #[test]
    fn show_ro_crate_cli_refuses_other_actions_and_skips_symlinks() {
        // directory() honors OMS_RUNS_DIR; the fixture must never land in a real runs dir.
        assert!(
            std::env::var_os("OMS_RUNS_DIR").is_none_or(|v| v.is_empty()),
            "unset OMS_RUNS_DIR to run this test"
        );
        // Canonicalize the parent for open_data and only clean up a new directory.
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(crate::random_id("oms-capsule-ro-crate-").unwrap());
        std::fs::create_dir(&root).unwrap();
        let scratch = Scratch(root);
        let root = &scratch.0;
        let interrupted = AtomicBool::new(false);
        let ctx = Context {
            runtime: None,
            cwd: root.clone(),
            repo: root.clone(),
            state_repo: root.clone(),
            interrupted: &interrupted,
        };
        let call = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            run(&args, &ctx, &mut oms_command_runs::NoServices)
        };
        for args in [
            &["list", "--ro-crate"][..],
            &["verify", "x3", "--ro-crate"],
            &["reproduce", "x3", "--ro-crate"],
            &["whence", "out.bin", "--ro-crate"],
            &["run", "--ro-crate", "--", "true"],
        ] {
            let refused = call(args).unwrap_err();
            assert_eq!(
                refused.message, "--ro-crate applies only to show",
                "{args:?}"
            );
        }

        for args in [
            &["run", "--program-version", "1"][..],
            &[
                "run",
                "--program-url",
                "https://u@site.test",
                "--program-version",
                "1",
            ],
            &[
                "show",
                "x3",
                "--program-url",
                "https://site.test",
                "--program-version",
                "1",
            ],
        ] {
            assert!(call(args).unwrap_err().message.contains("--program-url"));
        }

        let bundle = root.join(".oms/runs/x3");
        std::fs::create_dir_all(&bundle).unwrap();
        let capsule = r#"{"schema":1,"id":"x3","ts":"2026-12-14T01:02:03Z","result":{"exit":0}}"#;
        std::fs::write(bundle.join("capsule.json"), capsule).unwrap();
        std::fs::write(bundle.join("output.log"), "ok\n").unwrap();
        std::fs::write(root.join("freeze.txt"), "pkg==1\n").unwrap();
        std::os::unix::fs::symlink(root.join("freeze.txt"), bundle.join("env.freeze.txt")).unwrap();
        let (code, stdout, _) = call(&["show", "x3", "--ro-crate"]).unwrap();
        assert_eq!(code, 0);
        let out = json::parse(&stdout).unwrap();
        let file = entity(&out, "capsule.json").unwrap();
        assert_eq!(
            file.text("sha256"),
            "d65da440151c037a7ab57666b31f51c99440156c38f50e1015f585f0b8274569"
        );
        assert_eq!(file.text("contentSize"), "70");
        assert_eq!(
            entity(&out, "./").unwrap().get("hasPart"),
            &refs(&["capsule.json", "output.log"])
        );
        assert!(entity(&out, "env.freeze.txt").is_none());
    }
}
