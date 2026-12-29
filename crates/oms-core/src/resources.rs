//! Opt-in, per-user CPU pool. Put the launcher itself in a scope, then exec:
//! no proxy for the terminal, no credentials, arguments or I/O sent to systemd.
use crate::{
    config::{Config, Paths, Resources},
    process::{self, End, Spec},
    types::{Failure, Result},
};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

mod metrics;
mod pressure;
mod threads;
pub use metrics::Snapshot;
pub use pressure::host;
pub(crate) use threads::hint;

const POOL: &str = "omscompute.slice";
const SECOND: u64 = 1_000_000;

/// Explicit opt-in for a shell, a build or an independent CLI. Without a user
/// policy leave a fifth of available CPU time outside the shared budget.
pub fn launch(args: Vec<OsString>, threads: Option<u16>, wait: Option<u16>) -> Failure {
    let run = || -> Result<()> {
        let (program, args) = args
            .split_first()
            .ok_or_else(|| Failure::invalid("missing program"))?;
        let mut command = Command::new(program);
        command.args(args);
        let cfg = Config::load(&Paths::from_env()?)?;
        let mut policy = match cfg.resources {
            Some(r) => r,
            None => {
                // Don't reserve another fifth inside an existing limit.
                let current = group()?;
                let cpus = if let Some(pool) = current.ancestors().find(|p| p.ends_with(POOL)) {
                    budget(pool)?.ok_or_else(|| Failure::invalid("missing pool CPU quota"))?
                } else {
                    let n = std::thread::available_parallelism()?.get();
                    (n - n.div_ceil(5)).clamp(1, u16::MAX as usize) as u16
                };
                Resources {
                    cpus,
                    project_cpus: None,
                    threads: None,
                    memory_high_mib: None,
                    memory_max_mib: None,
                    memory_swap_max_mib: None,
                    tasks_max: None,
                }
            }
        };
        if let Some(n) = threads {
            if n == 0 || n > policy.threads.unwrap_or(policy.ceiling()) {
                return Err(Failure::invalid(
                    "--threads exceeds the configured thread or CPU limit",
                ));
            }
            policy.threads = Some(n);
        }
        enter(&mut command, policy)?;
        let _turn = if let Some(seconds) = wait {
            let (guard, available) = pressure::admit(policy, seconds)?;
            verify(
                group()?
                    .parent()
                    .ok_or_else(|| Failure::invalid("missing project scope"))?,
                policy,
            )?;
            threads::apply(&mut command, available);
            Some(guard)
        } else {
            None
        };
        Err(Failure::invalid(format!(
            "cannot start {}: {}",
            program.display(),
            command.exec()
        )))
    };
    run().unwrap_err()
}

fn project_name(dir: &Path) -> Result<String> {
    let cwd = dir.canonicalize()?;
    let root = crate::projects::place(&cwd).0;
    let name = root
        .to_str()
        .ok_or_else(|| Failure::invalid("non-UTF-8 project root"))?;
    Ok(format!(
        "{}.slice",
        crate::cache::name("omscompute", &[name])
    ))
}

fn pool_path() -> Result<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let runtime = format!("/run/user/{uid}");
    if uid == 0 || std::env::var_os("XDG_RUNTIME_DIR").as_deref() != Some(runtime.as_ref()) {
        return Err(Failure::invalid(
            "resource limits need a regular systemd user session with XDG_RUNTIME_DIR",
        ));
    }
    // A numeric PID sent to a host bus from a private PID namespace could
    // refer to someone else. Require the host init to be visible as PID 1.
    let mut init = String::new();
    fs::File::open("/sys/fs/cgroup/init.scope/cgroup.procs")?
        .take(4096)
        .read_to_string(&mut init)?;
    let manager = PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    ));
    if !init.split_terminator('\n').any(|line| line == "1")
        || !manager.is_dir()
        || !Path::new(&runtime).join("bus").exists()
    {
        return Err(Failure::invalid(
            "resource limits need the host systemd user manager and bus",
        ));
    }
    Ok(manager.join(POOL))
}

/// Read effective kernel limits and usage for a project's existing cgroup
/// slice, without running external commands or creating slices.
pub fn snapshot(dir: &Path) -> Result<Option<Snapshot>> {
    let slice = project_name(dir)?;
    let pool = match group().ok().and_then(|current| {
        current
            .ancestors()
            .find(|p| p.ends_with(POOL))
            .map(Path::to_path_buf)
    }) {
        Some(pool) => pool,
        None => pool_path()?,
    };
    metrics::read(&pool, &pool.join(slice))
}

/// Diagnose incompatible settings before handing the terminal to tmux.
/// The pane must still perform the actual admission and kernel checks.
pub fn preflight(dir: &Path, limits: Option<Resources>) -> Result<()> {
    // A new tmux server would inherit this project's limits; a pre-existing
    // server could instead spawn the pane outside them. Neither is a safe
    // way to wrap a persistent session in `oms limit`.
    if group().is_ok_and(|path| path.ancestors().any(|p| p.ends_with(POOL))) {
        return Err(Failure::invalid(
            "start a new tmux session outside the limited scope; configure [resources] instead of wrapping tmux",
        ));
    }
    if let Some(r) = limits {
        let pool = pool_path()?;
        missing_slices(&pool, &pool.join(project_name(dir)?), r)?;
    }
    Ok(())
}

// Check before moving even the launcher into an existing memory/task limit.
// The returned count is the number of auxiliary units in StartTransientUnit.
fn missing_slices(pool: &Path, child: &Path, r: Resources) -> Result<usize> {
    if !pool.try_exists()? {
        return Ok(2);
    }
    if child.try_exists()? {
        verify(child, r)?;
        return Ok(0);
    }
    if budget(pool)? != Some(r.cpus) {
        return Err(Failure::invalid(
            "cpu.max does not match the existing OMS pool",
        ));
    }
    let mut projects = 0;
    for (index, entry) in fs::read_dir(pool)?.enumerate() {
        if entry?.path().extension().is_some_and(|x| x == "slice") {
            projects += 1;
        }
        if projects >= 1024 || index >= 2048 {
            return Err(Failure::invalid(
                "too many project slices in this user manager",
            ));
        }
    }
    Ok(1)
}

/// Only at the final exec site, never the tmux client or server. A failure
/// means the caller MUST exit instead of starting an unrestricted command.
pub fn enter(command: &mut Command, policy: Resources) -> Result<()> {
    let project = project_name(&std::env::current_dir()?)?;
    let current = group()?;
    let expected = Path::new(POOL).join(&project);
    if current.ancestors().any(|p| p.ends_with(POOL)) {
        if !current.parent().is_some_and(|p| p.ends_with(&expected)) {
            return Err(Failure::invalid(
                "already limited in another project; start outside its scope",
            ));
        }
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(join(policy, &project))?;
    }
    let current = group()?;
    let parent = current
        .parent()
        .filter(|p| p.ends_with(&expected))
        .ok_or_else(|| {
            Failure::invalid("systemd did not place this process in the requested project")
        })?;
    verify(parent, policy)?;
    threads::apply(command, policy.threads.unwrap_or(policy.ceiling().min(4)));
    Ok(())
}

fn group() -> Result<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup")?;
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .ok_or_else(|| Failure::invalid("oms limit needs Linux cgroup v2"))?;
    let path = Path::new(path);
    if path
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(Failure::invalid(
            "cannot resolve the local cgroup hierarchy",
        ));
    }
    Ok(Path::new("/sys/fs/cgroup").join(path))
}

fn bounds(r: Resources) -> [(Option<u64>, &'static str, &'static str); 4] {
    [
        (
            r.memory_high_mib.map(|n| n << 20),
            "MemoryHigh",
            "memory.high",
        ),
        (r.memory_max_mib.map(|n| n << 20), "MemoryMax", "memory.max"),
        (
            r.memory_swap_max_mib.map(|n| n << 20),
            "MemorySwapMax",
            "memory.swap.max",
        ),
        (r.tasks_max.map(u64::from), "TasksMax", "pids.max"),
    ]
}

fn budget(pool: &Path) -> Result<Option<u16>> {
    parse_budget(&fs::read_to_string(pool.join("cpu.max"))?)
}

fn parse_budget(text: &str) -> Result<Option<u16>> {
    let bad = || Failure::invalid("expected a whole CPU budget in cpu.max");
    let (q, p) = text.trim().split_once(' ').ok_or_else(bad)?;
    let period = p.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(bad)?;
    if q == "max" {
        return Ok(None);
    }
    let quota = q.parse::<u64>().map_err(|_| bad())?;
    if quota == 0 || quota % period != 0 {
        return Err(bad());
    }
    Ok(Some(u16::try_from(quota / period).map_err(|_| bad())?))
}

// The manager accepts a job before it completes. Its reply is not proof of
// membership or enforcement. Never edit an existing project's limits in place.
fn verify(project: &Path, r: Resources) -> Result<()> {
    let mismatch = |key: &str| {
        Failure::invalid(format!(
            "resource limit {key} unavailable or different; check cgroup delegation and other active OMS sessions"
        ))
    };
    if budget(&project.join("..")).ok() != Some(Some(r.cpus))
        || budget(project).ok() != Some(r.project_cpus)
    {
        return Err(mismatch("cpu.max"));
    }
    let expect = |key, value| {
        if fs::read_to_string(project.join(key)).is_ok_and(|n| n.trim().parse::<u64>() == Ok(value))
        {
            Ok(())
        } else {
            Err(mismatch(key))
        }
    };
    expect("cpu.weight", 100)?;
    for (value, _, file) in bounds(r) {
        if let Some(n) = value {
            expect(file, n)?;
        } else {
            match fs::read_to_string(project.join(file)) {
                Ok(n) if n.trim() == "max" => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(mismatch(file)),
            }
        }
    }
    Ok(())
}

// One transient transaction. The common parent limits the sum, not each
// scope. The dash in the project name puts it under that parent. Weights
// influence scheduling; only a quota bounds a project's CPU time.
async fn join(r: Resources, project: &str) -> Result<()> {
    let pool = pool_path()?;
    let pid = std::process::id();
    let me = process::identify(pid as i32)
        .ok_or_else(|| Failure::invalid("cannot identify launcher"))?;
    let scope = format!("omswork{pid}x{}.scope", me.started);
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let child = pool.join(project);
    // Keep the slices for the user manager's lifetime. If the last scope
    // could tear down a parent between this lookup and StartTransientUnit,
    // systemd could implicitly re-create it with no limits. Leaf scopes are
    // collected. Race losers re-read the hierarchy, never replace a slice.
    let mut why = String::new();
    for attempt in 0..5 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let create = missing_slices(&pool, &child, r)?;
        // Only generated identifiers, constants and numbers, never command
        // arguments. This is busctl's typed wire format, not a shell line.
        let mut call = format!(
            "--user --quiet --timeout=2s call org.freedesktop.systemd1 \
             /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager \
             StartTransientUnit ssa(sv)a(sa(sv)) {scope} fail 4 \
             Slice s {project} PIDs au 1 {pid} CollectMode s inactive-or-failed \
             OOMPolicy s continue {create}"
        );
        if create == 2 {
            let quota = u64::from(r.cpus) * SECOND;
            call += &format!(" {POOL} 1 CPUQuotaPerSecUSec t {quota}");
        }
        if create > 0 {
            let count = 1
                + usize::from(r.project_cpus.is_some())
                + bounds(r).iter().filter(|v| v.0.is_some()).count();
            call += &format!(" {project} {count} CPUWeight t 100");
            if let Some(n) = r.project_cpus {
                call += &format!(" CPUQuotaPerSecUSec t {}", u64::from(n) * SECOND);
            }
            for (value, property, _) in bounds(r) {
                if let Some(n) = value {
                    call += &format!(" {property} t {n}");
                }
            }
        }
        let spec = Spec {
            program: "/usr/bin/busctl".into(),
            args: call.split_ascii_whitespace().map(Into::into).collect(),
            cwd: "/".into(),
            env: vec![
                (
                    "XDG_RUNTIME_DIR".into(),
                    format!("/run/user/{}", rustix::process::getuid().as_raw()),
                ),
                ("LC_ALL".into(), "C".into()),
            ],
            stdin: vec![],
            hold_stdin: false,
            merged: false,
            timeout: Duration::from_secs(3),
        };
        let exit = process::run(spec, cancel.clone(), |_| {}, |_| true).await?;
        if exit.end == End::Exited(0) {
            for _ in 0..100 {
                if group()? == child.join(&scope) {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            return Err(Failure::invalid(
                "systemd did not start the resource scope in time",
            ));
        }
        why = format!(
            "cannot start systemd user scope ({:?}): {}",
            exit.end,
            crate::scrub::redact(exit.stderr.trim())
        );
        // Only retry refused transactions, never a timeout or unknown outcome.
        if exit.end != End::Exited(1)
            || !(why.contains("was already loaded") || why.contains("has 'stop' job queued"))
        {
            break;
        }
    }
    Err(Failure::invalid(why))
}

#[test]
fn a_swap_cap_must_be_in_the_kernel() {
    let pool = std::env::temp_dir().join(format!("oms-swap-{}", std::process::id()));
    let project = pool.join("project.slice");
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&pool).unwrap();
    fs::create_dir(&project).unwrap();
    for (file, text) in [
        (pool.join("cpu.max"), "200000 100000"),
        (project.join("cpu.max"), "max 100000"),
        (project.join("cpu.weight"), "100"),
    ] {
        fs::write(file, text).unwrap();
    }
    let unset: Resources = toml::from_str("cpus = 2").unwrap();
    let off: Resources = toml::from_str("cpus = 2\nmemory_swap_max_mib = 0").unwrap();
    // No swap accounting: fine unless a cap was asked for.
    assert!(verify(&project, unset).is_ok());
    assert!(verify(&project, off).is_err());
    for (text, without, with) in [("max", true, false), ("0", false, true)] {
        fs::write(project.join("memory.swap.max"), text).unwrap();
        assert_eq!(verify(&project, unset).is_ok(), without, "{text}");
        assert_eq!(verify(&project, off).is_ok(), with, "{text}");
    }
    fs::remove_dir_all(pool).unwrap();
}

#[test]
fn only_whole_cpu_budgets() {
    assert_eq!(parse_budget("400000 100000\n").unwrap(), Some(4));
    assert_eq!(parse_budget("max 100000").unwrap(), None);
    for bad in ["", "max 0", "0 1", "1 0", "1 2", "65536 1", "2 1 0"] {
        assert!(parse_budget(bad).is_err(), "{bad}");
    }
}
