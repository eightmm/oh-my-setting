//! A boundary for a worker whose CLI brings none, built from an allowlist: what
//! is not named here does not exist for it. Its commands run under bwrap, on
//! Linux: the system folders and the toolchains of the home directory
//! read-only, the copy writable but not its `.git`, an empty home, `/tmp` and
//! `/run`, no network, a filter that refuses sockets other than the network's,
//! new user namespaces and the kernel's key store, and only the environment
//! named here. Its own file tools read only the
//! same folders. Needs bwrap 0.5 or later, for `--clearenv`.
use crate::process::{self, Spec};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

/// Folders of a Linux system that commands need.
const SYSTEM: &[&str] = &[
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc", "/opt",
];
/// Toolchains in the home directory: programs and caches, without the logins
/// beside them, such as `~/.cargo/credentials.toml`.
const TOOLCHAINS: &[&str] = &[
    ".cargo/bin",
    ".cargo/registry",
    ".cargo/git",
    ".rustup",
    // Not `~/.nvm` itself, which can hold an `.npmrc`.
    ".nvm/versions",
    ".local/bin",
    ".local/share/pnpm",
];
/// The environment commands keep, besides `HOME` and `TMPDIR`, which the
/// boundary sets. Keys and logins, even those `pass_env` gives the worker, stay out.
const ENV: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "TERM",
    "TZ",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "NVM_DIR",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
];

/// The home directory the worker gets.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

/// What a worker may read besides its own folder, where it exists: the system,
/// the toolchains of `home`, and `extra` from the config (absolute, or under
/// `~/`) unless `refused`.
pub fn readable(home: Option<&Path>, extra: &[String]) -> Vec<PathBuf> {
    let system = SYSTEM.iter().map(PathBuf::from);
    let tools = home
        .into_iter()
        .flat_map(|home| TOOLCHAINS.iter().map(move |t| home.join(t)));
    let extra = extra.iter().filter_map(|p| shared(p, home).ok().flatten());
    let mut all: Vec<PathBuf> = system.chain(tools).chain(extra).collect();
    all.retain(|p| p.exists());
    all.dedup();
    all
}

/// Logins in the home directory, which no `sandbox_read` entry shows, even one
/// that names them.
const LOGINS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".netrc",
    ".aws",
    ".config/gh",
    ".pi",
    ".codex",
    ".claude",
    ".config/oms",
];

/// The logins there are, for the sandbox of a CLI whose commands see the rest of the home
/// directory. Of Claude's own folder only the file, as its commands need the others; so for
/// a second account of it or of Codex.
pub fn logins(home: &Path) -> Vec<PathBuf> {
    let named = LOGINS.iter().filter(|l| **l != ".claude");
    let folders = std::fs::read_dir(home).into_iter().flatten().flatten();
    let files = folders.flat_map(|d| [".credentials.json", "auth.json"].map(|f| d.path().join(f)));
    let all = named.map(|l| home.join(l)).chain(files);
    all.filter(|p| p.exists()).collect()
}

/// Where a `sandbox_read` entry is: None if it names nothing; why not, if it
/// would show the home directory whole, a login, or the host's live state.
fn shared(entry: &str, home: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let path = match entry.strip_prefix("~/").or((entry == "~").then_some("")) {
        Some(rest) => home.map(|home| home.join(rest)),
        None => Some(PathBuf::from(entry)).filter(|p| p.is_absolute()),
    };
    // Checked where it really is, shown where it is named, as its programs name it.
    let Some((named, path)) = path.and_then(|p| Some((p.clone(), std::fs::canonicalize(p).ok()?)))
    else {
        return Ok(None);
    };
    let home = home.and_then(|h| std::fs::canonicalize(h).ok());
    if let Some(home) = &home {
        if home.starts_with(&path) {
            return Err("it holds the whole home directory".into());
        }
        for login in LOGINS {
            let at = home.join(login);
            let real = std::fs::canonicalize(&at).unwrap_or_else(|_| at.clone());
            let near = |p: &Path| path.starts_with(p) || p.starts_with(&path);
            if near(&at) || near(&real) {
                return Err(format!("it holds or is in ~/{login}, a login"));
            }
        }
    }
    let live = ["/run", "/proc", "/sys", "/dev"]
        .iter()
        .any(|p| path.starts_with(p));
    if live || path == Path::new("/tmp") {
        return Err("it holds the live state of this computer".into());
    }
    Ok(Some(named))
}

/// The `sandbox_read` entries left out, each with why.
pub fn refused(extra: &[String], home: Option<&Path>) -> Vec<String> {
    let why = |e: &String| shared(e, home).err().map(|why| format!("{e}: {why}"));
    extra.iter().filter_map(why).collect()
}

/// Files under the toolchains that a worker never sees: npm's own settings in a
/// Node of `~/.nvm`, which can hold a registry's key.
pub fn hidden(home: Option<&Path>) -> Vec<PathBuf> {
    let Some(nodes) = home.and_then(|h| std::fs::read_dir(h.join(".nvm/versions/node")).ok())
    else {
        return Vec::new();
    };
    let files = nodes.flatten().map(|node| node.path().join("etc/npmrc"));
    files.filter(|f| f.exists()).collect()
}

/// Git's folders for a worktree copy, its own and the repository's: its `.git`
/// file names the first, and `commondir` there the second.
fn repository(copy: &Path) -> Option<(PathBuf, PathBuf)> {
    let text = std::fs::read_to_string(copy.join(".git")).ok()?;
    let own = std::fs::canonicalize(copy.join(text.strip_prefix("gitdir:")?.trim())).ok()?;
    let common = std::fs::read_to_string(own.join("commondir"))
        .map(|c| own.join(c.trim()))
        .unwrap_or_else(|_| own.clone());
    Some((own, std::fs::canonicalize(common).ok()?))
}

/// What Git reads in a repository for `status`, `diff` and `log`; the rest of
/// its folder, such as keys of other tools and their sockets, stays out.
const GIT_READS: &[&str] = &["HEAD", "objects", "refs", "packed-refs", "shallow", "info"];

/// Mounts that show a copy's commands what Git needs of the repository,
/// read-only, with its settings cut to what reading needs: a remote's address, a
/// credential helper or an included file can hold a key. None if the settings
/// cannot be cut.
fn git_view(copy: &Path) -> Option<Vec<(PathBuf, PathBuf)>> {
    let (own, common) = repository(copy)?;
    let reads = GIT_READS.iter().map(|name| common.join(name));
    let mut binds: Vec<(PathBuf, PathBuf)> = std::iter::once(own.clone())
        .chain(reads)
        .filter(|path| path.exists())
        .map(|path| (path.clone(), path))
        .collect();
    let settings = [
        (common.join("config"), "oms-config"),
        (common.join("config.worktree"), "oms-config.common-worktree"),
        (own.join("config.worktree"), "oms-config.worktree"),
    ];
    for (file, shown) in settings {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        // Kept beside the copy's own Git files, which go when the copy does.
        let shown = own.join(shown);
        std::fs::write(&shown, reading_settings(&text)).ok()?;
        binds.push((shown, file));
    }
    Some(binds)
}

/// Whether a command finds the files of `copy` at the path of `repo`.
pub fn placed(copy: &Path, repo: &Path, readable: &[PathBuf]) -> bool {
    !in_place(copy, repo, readable, readable).is_empty()
}

/// What stands at the top of a copy, each with its place in the repository, so that a
/// command that names a file there gets the copy's. Not a place that `held` has; a folder
/// with one inside is shown by what it holds. Nothing if the repository is shown itself.
fn in_place(
    copy: &Path,
    repo: &Path,
    held: &[PathBuf],
    readable: &[PathBuf],
) -> Vec<(PathBuf, PathBuf)> {
    // Each is a mount and three arguments.
    const MOST: usize = 256;
    let mut places = Vec::new();
    if readable.iter().any(|shown| repo.starts_with(shown)) {
        return places;
    }
    let mut folders = vec![(copy.to_path_buf(), repo.to_path_buf())];
    while let Some((from, to)) = folders.pop() {
        for entry in std::fs::read_dir(from).into_iter().flatten().flatten() {
            let (from, to) = (entry.path(), to.join(entry.file_name()));
            if from == copy.join(".git") || to.to_str().is_none() {
                continue;
            }
            if !held.iter().any(|h| h.starts_with(&to)) {
                places.push((from, to));
            } else if !held.contains(&to) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push((from, to));
            }
            // Some of them would pass for all.
            if places.len() > MOST {
                return Vec::new();
            }
        }
    }
    if places.is_empty() {
        return places;
    }
    // Git there reads the copy's state too, not that of a repository above.
    let git = repo.join(".git");
    match repository(copy) {
        Some((own, common)) if common == git => {
            let state = ["index", "HEAD"].map(|name| (own.join(name), git.join(name)));
            places.extend(state.into_iter().filter(|(from, _)| from.exists()));
        }
        Some(_) => places.push((copy.join(".git"), git)),
        None => {}
    }
    places
}

/// The `[core]` and `[extensions]` sections of a Git config, which say how to
/// read the repository; every other section, and anything before the first, goes.
fn reading_settings(config: &str) -> String {
    let mut keep = false;
    let mut out = String::new();
    for line in config.lines() {
        if let Some(header) = line.trim_start().strip_prefix('[') {
            let name = header
                .split([']', ' ', '"', '.'])
                .next()
                .unwrap_or_default();
            keep = ["core", "extensions"]
                .iter()
                .any(|k| name.eq_ignore_ascii_case(k));
        }
        if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The variable that gives a worker the command from `wrap`.
pub const SANDBOX_ENV: &str = "OMS_SANDBOX";

/// Whether a shell runs code that the variable `name` gives at its start; no
/// worker gets one, as Pi's shell starts the boundary's commands from outside it.
pub fn starts_code(name: &str) -> bool {
    name == "BASH_ENV" || name == "ENV" || name.starts_with("BASH_FUNC_")
}

/// The environment commands keep, from this process's.
pub fn env() -> Vec<(String, String)> {
    let env = std::env::vars().filter(|(name, value)| {
        ENV.contains(&name.as_str())
            || name.starts_with("LC_")
            || crate::resources::hint(name, value)
    });
    env.map(process::absolute_path).collect()
}

/// What runs before bwrap, with an empty environment, so no file or function
/// that one names runs at the start: closes every file it was handed beyond the
/// standard three, as a parent can leak them, then gives bwrap the filter as
/// file 3. Bash, because dash cannot name a file above 9; no redirection, whose
/// saved copy of stderr the loop would close.
const HAND_OVER: &str = r#"for f in /proc/self/fd/*; do n=${f##*/}; [ "$n" -gt 2 ] && [ -L "$f" ] && eval "exec $n<&-"; done
exec 3<"$0" && exec "$@""#;

/// The command that runs a program inside the boundary for `copy`, up to its
/// `--`: a shell that hands bwrap the `filter` file, then bwrap. With `repo`, the
/// repository it is a copy of, its files are also at their place there.
pub fn wrap(
    bwrap: &Path,
    filter: &Path,
    copy: &Path,
    repo: Option<&Path>,
    home: &Path,
    readable: &[PathBuf],
    env: &[(String, String)],
) -> Vec<String> {
    let at = |path: &Path| path.display().to_string();
    // A mount hides what lies below it, so parents go first.
    let mut mounts: Vec<(PathBuf, Vec<String>)> = Vec::new();
    let mut mount = |dest: &Path, words: Vec<String>| mounts.push((dest.into(), words));
    let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    mount(Path::new("/dev"), words(&["--dev", "/dev"]));
    mount(Path::new("/proc"), words(&["--proc", "/proc"]));
    for dir in [Path::new("/tmp"), Path::new("/run"), home] {
        mount(dir, vec!["--tmpfs".into(), at(dir)]);
    }
    for path in readable {
        // A merged /usr has /bin and the like as links into it.
        let link = SYSTEM
            .iter()
            .any(|s| Path::new(s) == path)
            .then(|| std::fs::read_link(path));
        match link {
            Some(Ok(to)) => mount(path, vec!["--symlink".into(), at(&to), at(path)]),
            _ => mount(path, vec!["--ro-bind".into(), at(path), at(path)]),
        }
    }
    // A copy reached through a link, as where the home directory is one, is
    // shown at both of its paths, and commands start in it.
    let real = std::fs::canonicalize(copy).unwrap_or_else(|_| copy.to_path_buf());
    for place in [real.as_path(), copy]
        .into_iter()
        .take(1 + usize::from(real != copy))
    {
        mount(place, vec!["--bind".into(), at(&real), at(place)]);
        // A copy is a Git worktree: its `.git` names the caller's repository.
        if real.join(".git").exists() {
            let link = place.join(".git");
            mount(
                &link,
                vec!["--ro-bind".into(), at(&real.join(".git")), at(&link)],
            );
        }
    }
    for (from, to) in git_view(&real).unwrap_or_default() {
        mount(&to, vec!["--ro-bind".into(), at(&from), at(&to)]);
    }
    // The host's TLS keys, where /etc is shown.
    let keys = Path::new("/etc/ssl/private");
    if readable.iter().any(|p| keys.starts_with(p)) && keys.exists() {
        mount(keys, vec!["--tmpfs".into(), at(keys)]);
    }
    for file in hidden(Some(home)) {
        mount(
            &file,
            vec!["--ro-bind".into(), "/dev/null".into(), at(&file)],
        );
    }
    if let Some(repo) = repo {
        let held: Vec<PathBuf> = mounts.iter().map(|(dest, _)| dest.clone()).collect();
        for (from, to) in in_place(&real, repo, &held, readable) {
            // A link stays one: mounted, it would show what it names on the host.
            let words = match std::fs::read_link(&from) {
                Ok(target) => vec!["--symlink".into(), at(&target), at(&to)],
                Err(_) => {
                    let git = to.starts_with(repo.join(".git"));
                    let bind = if git { "--ro-bind" } else { "--bind" };
                    vec![bind.into(), at(&from), at(&to)]
                }
            };
            mounts.push((to, words));
        }
    }
    mounts.sort_by_key(|(dest, _)| dest.components().count());
    let mut args = words(&["/usr/bin/env", "-i", "/bin/bash", "-c", HAND_OVER]);
    args.extend([at(filter), at(bwrap)]);
    args.extend(mounts.into_iter().flat_map(|(_, words)| words));
    args.extend(words(&[
        "--seccomp",
        "3",
        "--unshare-net",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
    ]));
    for (name, value) in env {
        args.extend(["--setenv".into(), name.clone(), value.clone()]);
    }
    args.extend(["--setenv".into(), "HOME".into(), at(home)]);
    args.extend(words(&["--setenv", "TMPDIR", "/tmp", "--chdir"]));
    args.extend([at(&real), "--".into()]);
    args
}

/// What the probe asks inside the boundary; it prints `sealed` only if all holds.
const PROBE: &str = r#"echo ok >"$0/made" || exit 1
if (echo x >"$1/out") 2>/dev/null; then echo "a folder outside the copy is writable"; exit 1; fi
if [ -n "$(ls -A /run 2>/dev/null)" ]; then echo "the host's /run is shown"; exit 1; fi
if [ "$(grep -c : /proc/net/dev)" != 1 ]; then echo "the network is shown"; exit 1; fi
if ! grep -q "^Seccomp:[[:space:]]*2" /proc/self/status; then echo "no filter is set"; exit 1; fi
echo sealed"#;

/// A seccomp program, as bwrap reads it. It refuses sockets other than the
/// network's (which bwrap empties): a Unix socket's path is not guarded by a
/// read-only folder, and vsock reaches the host past any namespace. It refuses
/// new user namespaces (which would lift the rest), the kernel's key store (a
/// session's keys), io_uring (which would go around this filter), BPF programs,
/// performance counters and userfaultfd, and kills a program of another
/// architecture, whose calls have other numbers. None where it is not written
/// for this architecture.
fn filter() -> Option<Vec<u8>> {
    struct Calls {
        arch: u32,
        socket: u32,
        unshare: u32,
        clone: u32,
        clone3: u32,
        refused: [u32; 7],
    }
    let calls = match std::env::consts::ARCH {
        // keyctl, add_key, request_key, io_uring_setup, bpf, perf_event_open, userfaultfd
        "x86_64" => Calls {
            arch: 0xc000_003e,
            socket: 41,
            unshare: 272,
            clone: 56,
            clone3: 435,
            refused: [250, 248, 249, 425, 321, 298, 323],
        },
        "aarch64" => Calls {
            arch: 0xc000_00b7,
            socket: 198,
            unshare: 97,
            clone: 220,
            clone3: 435,
            refused: [219, 217, 218, 425, 280, 241, 282],
        },
        _ => return None,
    };
    const LOAD: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
    const JEQ: u16 = 0x15;
    const JGE: u16 = 0x35;
    const JSET: u16 = 0x45;
    const RET: u16 = 0x06;
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0001; // SECCOMP_RET_ERRNO | EPERM
    // ENOSYS, on which C libraries fall back to `clone`, which is checked.
    const MISSING: u32 = 0x0005_0026;
    const KILL: u32 = 0x8000_0000;
    const NEW_USER: u32 = 0x1000_0000; // CLONE_NEWUSER
    const ARG0: u32 = 16; // the low half of the first argument
    // (code, jump if true, jump if false, value); jumps count the steps skipped.
    // Each rule ends in a return, so none jumps past another.
    let mut rules: Vec<(u16, u8, u8, u32)> = Vec::new();
    for nr in calls.refused {
        rules.extend([(JEQ, 0, 1, nr), (RET, 0, 0, DENY)]);
    }
    rules.extend([(JEQ, 0, 1, calls.clone3), (RET, 0, 0, MISSING)]);
    for nr in [calls.unshare, calls.clone] {
        rules.extend([
            (JEQ, 0, 4, nr),
            (LOAD, 0, 0, ARG0),
            (JSET, 0, 1, NEW_USER),
            (RET, 0, 0, DENY),
            (RET, 0, 0, ALLOW),
        ]);
    }
    rules.extend([
        (JEQ, 0, 6, calls.socket),
        (LOAD, 0, 0, ARG0),
        (JEQ, 3, 0, 2),  // AF_INET
        (JEQ, 2, 0, 10), // AF_INET6
        (JEQ, 1, 0, 16), // AF_NETLINK
        (RET, 0, 0, DENY),
        (RET, 0, 0, ALLOW),
    ]);
    let n = u8::try_from(rules.len()).ok()?;
    let mut program = vec![
        (LOAD, 0, 0, 4), // the architecture
        (JEQ, 0, n + 3, calls.arch),
        (LOAD, 0, 0, 0),              // the call
        (JGE, n + 1, 0, 0x4000_0000), // x32
    ];
    program.extend(rules);
    program.extend([(RET, 0, 0, ALLOW), (RET, 0, 0, KILL)]);
    let mut bytes = Vec::new();
    for (code, yes, no, value) in program {
        bytes.extend(code.to_ne_bytes());
        bytes.extend([yes, no]);
        bytes.extend(value.to_ne_bytes());
    }
    Some(bytes)
}

/// The file of `filter` in `state`, written if it is not there as it should be.
pub fn filter_file(state: &Path) -> Result<PathBuf, String> {
    let bytes = filter().ok_or("write runs need an x86_64 or aarch64 computer")?;
    let file = state.join("sandbox-filter.bpf");
    if std::fs::read(&file).ok().as_ref() != Some(&bytes) {
        std::fs::create_dir_all(state).map_err(|e| format!("sandbox filter: {e}"))?;
        crate::store::write_atomic(&file, &bytes).map_err(|e| format!("sandbox filter: {e}"))?;
    }
    Ok(file)
}

/// Where bwrap is, if it can make the boundary here; why not otherwise. Runs
/// the real boundary once in a scratch directory, and calls no model.
pub async fn check(
    scratch: &Path,
    home: Option<&Path>,
    extra: &[String],
) -> Result<PathBuf, String> {
    if !cfg!(target_os = "linux") {
        return Err("write runs need bwrap, which is Linux only".into());
    }
    let home = home.ok_or("write runs need HOME to be an absolute path")?;
    let bwrap = crate::provider::find_program(None, "bwrap")
        .ok_or("write runs need bwrap, which is not installed")?;
    let filter = filter_file(scratch)?;
    seal(bwrap, &filter, scratch, home, extra).await
}

async fn seal(
    bwrap: PathBuf,
    filter: &Path,
    scratch: &Path,
    home: &Path,
    extra: &[String],
) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = scratch.join(format!("sandbox-check-{}-{nanos}", std::process::id()));
    // Where the state folder is reached through a link, as on clusters.
    let dir = std::fs::canonicalize(scratch)
        .map_or(dir.clone(), |s| s.join(dir.file_name().unwrap_or_default()));
    let (copy, outside) = (dir.join("copy"), dir.join("outside"));
    for d in [&copy, &outside] {
        std::fs::create_dir_all(d).map_err(|e| format!("sandbox check: {e}"))?;
    }
    let readable = readable(Some(home), extra);
    let mut args = wrap(&bwrap, filter, &copy, None, home, &readable, &env());
    let program = PathBuf::from(args.remove(0));
    args.extend(["/bin/sh", "-c", PROBE].map(String::from));
    args.extend([&copy, &outside].map(|d| d.display().to_string()));
    let spec = Spec {
        program,
        args: args.into_iter().map(OsString::from).collect(),
        env: process::helper_env(&[]),
        merged: false,
        cwd: copy.clone(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(10),
    };
    let ran = process::capture(spec).await;
    let made = std::fs::read_to_string(copy.join("made")).unwrap_or_default();
    let escaped = outside.join("out").exists();
    let _ = std::fs::remove_dir_all(&dir);
    let why = match ran {
        Ok((0, out, _)) if out.trim() == "sealed" && made == "ok\n" && !escaped => {
            return Ok(bwrap);
        }
        Ok((_, out, err)) => {
            let line = |text: &str| text.lines().next().map(|l| l.trim().to_string());
            line(&out)
                .filter(|l| !l.is_empty())
                .or(line(&err))
                .unwrap_or("it failed".into())
        }
        Err(e) => e.to_string(),
    };
    Err(format!(
        "write runs need bwrap, which does not work here: {why}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Fails where bwrap must work but does not; otherwise says why it skipped.
    fn required(why: &str) {
        assert!(
            std::env::var_os("OMS_REQUIRE_BWRAP").is_none(),
            "bwrap is required: {why}"
        );
        eprintln!("skipped: {why}");
    }

    fn scratch(name: &str) -> PathBuf {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::canonicalize(base).unwrap()
    }

    /// The boundary itself, where bwrap works on this host.
    #[tokio::test]
    async fn only_the_copy_and_toolchains_exist_with_no_network_socket_or_key() {
        // Both bind here and connect inside the sandbox need a short Unix socket
        // path, even when the checkout (or TMPDIR) is deeply nested.
        use std::os::unix::fs::DirBuilderExt;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = Path::new("/tmp").join(format!("oms-socket-{}-{stamp}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&base)
            .unwrap();
        let base = std::fs::canonicalize(base).unwrap();
        let (copy, outside, home) = (base.join("copy"), base.join("outside"), base.join("home"));
        for dir in [
            &copy,
            &outside,
            &home.join(".cargo/bin"),
            &home.join(".ssh"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let secrets = [".ssh/id_test", ".cargo/credentials.toml", "notes"];
        for file in secrets {
            std::fs::write(home.join(file), "private\n").unwrap();
        }
        std::fs::write(home.join(".cargo/bin/tool"), "tool\n").unwrap();
        std::fs::create_dir_all(home.join(".venv")).unwrap();
        std::fs::write(home.join(".venv/python"), "venv\n").unwrap();
        std::fs::create_dir_all(home.join(".nvm/versions/node/v1/etc")).unwrap();
        std::fs::write(home.join(".nvm/versions/node/v1/etc/npmrc"), "private\n").unwrap();
        let bwrap = match check(&base, Some(&home), &[]).await {
            Ok(bwrap) => bwrap,
            Err(why) => {
                let _ = std::fs::remove_dir_all(&base);
                return required(&why);
            }
        };
        // A socket of the host, as a desktop session or a container daemon has,
        // outside what is shown and inside a folder that is.
        let socket = base.join("host.sock");
        let _listening = UnixListener::bind(&socket).unwrap();
        let _shown = UnixListener::bind(home.join(".venv/shown.sock")).unwrap();
        std::fs::write(copy.join(".git"), "gitdir: elsewhere\n").unwrap();
        let script = r#"echo in >"$0/in"
            echo out >"$1/out" 2>/dev/null && echo wrote-outside
            echo x >>"$0/.git" 2>/dev/null && echo wrote-link
            echo tmp >/tmp/t && cat /tmp/t
            grep -c : /proc/net/dev
            cat "$2/.cargo/bin/tool" "$2/.venv/python"
            cat "$2/notes" "$2/.ssh/id_test" "$2/.cargo/credentials.toml" 2>/dev/null
            cat "$2/.nvm/versions/node/v1/etc/npmrc"
            [ -e "$3" ] && echo socket-shown
            ls -A /run
            python3 -c "$4" "$2/.venv/shown.sock"
            ls /proc/self/fd | tr '\n' ' '
            echo
            env | cut -d= -f1 | sort | tr '\n' ' '
            echo
            [ -d /etc/ssl/private ] && stat -f -c "tls %T" /etc/ssl/private"#;
        // A socket, the session's keys and what the filter refuses besides, as
        // a program asks for them; what it allows still works.
        let ask = r#"import ctypes, platform, socket, subprocess, sys
try:
    socket.socket(socket.AF_UNIX).connect(sys.argv[1])
    print("connected")
except OSError as e:
    print("socket", e.errno)
libc = ctypes.CDLL(None, use_errno=True)
nr = {"x86_64": (250, 321, 298, 323), "aarch64": (219, 280, 241, 282)}[platform.machine()]
def call(n, *args):
    return f"{libc.syscall(n, *args)} {ctypes.get_errno()}"
print("keys", call(nr[0], 0, -3, 0))
def family(f, kind=socket.SOCK_STREAM):
    try:
        socket.socket(f, kind).close()
        return "ok"
    except OSError as e:
        return str(e.errno)
socket.socketpair()
print("families", family(socket.AF_INET), family(socket.AF_NETLINK, socket.SOCK_RAW), family(40))
print("users", libc.unshare(0x10000000), ctypes.get_errno(), call(435, 0, 0))
print("others", call(nr[1], 0, 0, 0), call(nr[2], 0, 0, 0, 0, 0), call(nr[3], 0))
print("spawn", subprocess.run(["true"]).returncode)"#;
        // A folder from `sandbox_read`; a relative one means nothing.
        let extra = ["~/.venv".to_string(), "relative".to_string()];
        let readable = readable(Some(&home), &extra);
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())];
        let filter = filter_file(&base).unwrap();
        let args = wrap(&bwrap, &filter, &copy, None, &home, &readable, &env);
        // Started by a parent that leaks files to its children, as a Git hook can.
        // It also names a file for Bash to run at its start.
        let startup = base.join("startup");
        std::fs::write(&startup, format!("echo ran >{}/started\n", base.display())).unwrap();
        let leaky = "exec 7</dev/null 12</dev/null; export BASH_ENV=\"$0\"; exec \"$@\"";
        let leaky = ["-c", leaky, &startup.display().to_string()];
        let out = std::process::Command::new("/bin/bash")
            .args(leaky)
            .args(args)
            .args(["/bin/sh", "-c", script])
            .args([&copy, &outside, &home, &socket])
            .arg(ask)
            .env("SECRET_TOKEN", "private")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(std::fs::read_to_string(copy.join("in")).unwrap(), "in\n");
        assert!(!outside.join("out").exists(), "{text}");
        assert_eq!(
            std::fs::read_to_string(copy.join(".git")).unwrap(),
            "gitdir: elsewhere\n"
        );
        // A private /tmp, only the loopback device, the toolchain and nothing
        // else of home, no socket, and only the environment named.
        // No socket of the host can be reached, no key is there, and no file
        // is inherited beyond the three standard ones (`ls` opens the fourth).
        let lines = text.lines().collect::<Vec<_>>();
        // The host's TLS keys, where it has a folder for them, are an empty one.
        let tls = Path::new("/etc/ssl/private")
            .is_dir()
            .then_some("tls tmpfs");
        assert_eq!(
            lines,
            [
                "tmp",
                "1",
                "tool",
                "venv",
                "socket 1",
                "keys -1 1",
                "families ok ok 1",
                "users -1 1 -1 38",
                "others -1 1 -1 1 -1 1",
                "spawn 0",
                "0 1 2 3 ",
                "HOME PATH PWD TMPDIR ",
            ]
            .into_iter()
            .chain(tls)
            .collect::<Vec<_>>(),
            "{text}"
        );
        assert!(!base.join("started").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A copy's commands read its repository, but not a key in its settings.
    #[tokio::test]
    async fn git_works_in_a_copy_without_showing_a_key_in_the_repository_settings() {
        let base = scratch("sandbox-git");
        let (repo, copy, home) = (base.join("repo"), base.join("copy"), base.join("home"));
        std::fs::create_dir_all(&home).unwrap();
        let bwrap = match check(&base, Some(&home), &[]).await {
            Ok(bwrap) => bwrap,
            Err(why) => return required(&why),
        };
        let key = format!("{}{}", "ghp_", "Z".repeat(36));
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
                .arg(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--object-format=sha256"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-qm", "first"]);
        let url = format!("https://x:{key}@example.invalid/r.git");
        git(&repo, &["remote", "add", "origin", &url]);
        git(
            &repo,
            &["config", "credential.helper", &format!("!echo {key}")],
        );
        git(&repo, &["config", "extensions.worktreeConfig", "true"]);
        git(
            &repo,
            &["worktree", "add", "-q", "--detach", copy.to_str().unwrap()],
        );
        git(
            &copy,
            &["config", "--worktree", "remote.origin.pushurl", &url],
        );
        // Other tools keep keys and sockets in a repository's folder.
        std::fs::create_dir_all(repo.join(".git/git-crypt/keys")).unwrap();
        std::fs::write(repo.join(".git/git-crypt/keys/default"), &key).unwrap();
        // A socket's path has a short limit; a link is not counted.
        let short = std::env::temp_dir().join(format!("oms-git-{}", std::process::id()));
        let _ = std::fs::remove_file(&short);
        std::os::unix::fs::symlink(repo.join(".git"), &short).unwrap();
        let _daemon = UnixListener::bind(short.join("fsmonitor--daemon.ipc")).unwrap();
        std::fs::remove_file(&short).unwrap();
        std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
        // A worker can leave a link to a login.
        std::fs::write(home.join("login"), &key).unwrap();
        std::os::unix::fs::symlink(&home, copy.join("link")).unwrap();
        std::fs::create_dir(copy.join("data")).unwrap();
        std::fs::write(repo.join("ignored"), "original\n").unwrap();
        std::fs::write(copy.join(".gitignore"), "deep\n.gitignore\n").unwrap();
        for (dir, name) in [(&copy, "own"), (&repo, "shown/kept")] {
            let file = dir.join("deep").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("{name}\n")).unwrap();
        }
        let extra = [repo.join("deep/shown").display().to_string()];
        let script = r#"cat "$3/a.txt" "$3/ignored" "$3/link/login" "$0/link/login" 2>/dev/null
            touch "$3/data/new" && ls "$0/data" && rm -r "$0/data/new"
            cat "$3/deep/own" "$3/deep/shown/kept"
            cd "$0" && rmdir data 2>/dev/null; rm link || exit 1
            git -C "$3" status --short
            git status --short
            git log --oneline | wc -l
            git diff --stat | tail -1
            git config extensions.objectformat
            grep -rl "$1" "$2" 2>/dev/null | head -3
            ls "$2/git-crypt" "$2/fsmonitor--daemon.ipc" 2>/dev/null
            git remote"#;
        let readable = readable(Some(&home), &extra);
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())];
        let filter = filter_file(&base).unwrap();
        let mut args = wrap(&bwrap, &filter, &copy, Some(&repo), &home, &readable, &env);
        let program = args.remove(0);
        let out = std::process::Command::new(program)
            .args(args)
            .args(["/bin/sh", "-c", script])
            .arg(&copy)
            .arg(&key)
            .arg(repo.join(".git"))
            .arg(&repo)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let lines = text.lines().map(str::trim).collect::<Vec<_>>();
        assert_eq!(
            lines,
            [
                "changed",
                "new",
                "own",
                "shown/kept",
                "M a.txt",
                "?? link",
                "M a.txt",
                "1",
                "1 file changed, 1 insertion(+), 1 deletion(-)",
                "sha256"
            ],
            "{text}"
        );
        // Started from a worktree inside the repository, Git there is still the copy's.
        let inside = repo.join("trees/one");
        let at = inside.to_str().unwrap();
        git(&repo, &["worktree", "add", "-q", "--detach", at]);
        let mut args = wrap(
            &bwrap,
            &filter,
            &copy,
            Some(&inside),
            &home,
            &readable,
            &env,
        );
        let program = args.remove(0);
        let out = std::process::Command::new(program)
            .args(args)
            .args(["/usr/bin/git", "-C", at, "diff", "--name-only"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "a.txt\n", "{out:?}");
        // The repository itself keeps its settings.
        let kept = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        assert!(kept.contains(&url) && kept.contains("worktreeConfig"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sandbox_read_never_shows_the_home_directory_logins_or_live_state() {
        let base = scratch("sandbox-read");
        let home = base.join("home");
        for dir in ["data", ".config/gh", ".aws/sso"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        // A login reached through a link is one too.
        std::os::unix::fs::symlink(home.join(".aws"), home.join("data/aws")).unwrap();
        let home = Some(home.as_path());
        let base_text = base.display().to_string();
        let entries = [
            "/",
            "~",
            "~/",
            "~/data",
            "/run",
            "/tmp",
            "relative",
            &base_text,
            "~/.config",
            "~/.aws/sso",
            "~/data/aws",
        ];
        let entries = entries.map(String::from);
        let left_out = refused(&entries, home);
        assert_eq!(left_out.len(), 9, "{left_out:?}");
        assert!(
            left_out[6].ends_with("~/.config/gh, a login"),
            "{left_out:?}"
        );
        assert_eq!(
            readable(home, &entries).last(),
            Some(&base.join("home/data"))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_the_settings_for_reading_a_repository_are_kept() {
        let config = "x = 1\n[core]\n\tbare = false\n[remote \"origin\"]\n\turl = k\n[Extensions]\n\tobjectFormat = sha256\n[includeIf \"gitdir:/\"]\n\tpath = k\n[url \"k\"] insteadOf = y\n[core] x = 2\n";
        assert_eq!(
            reading_settings(config),
            "[core]\n\tbare = false\n[Extensions]\n\tobjectFormat = sha256\n[core] x = 2\n"
        );
    }

    /// A bwrap that runs the command but builds no boundary is not taken for one.
    #[tokio::test]
    async fn the_probe_refuses_a_boundary_that_does_not_hold() {
        let base = scratch("sandbox-noop");
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let noop = bin.join("bwrap");
        std::fs::write(
            &noop,
            "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
        )
        .unwrap();
        let mut mode = std::fs::metadata(&noop).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
        std::fs::set_permissions(&noop, mode).unwrap();
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let filter = filter_file(&base).unwrap();
        let why = seal(noop, &filter, &base, &home, &[]).await.unwrap_err();
        assert!(
            why.contains("a folder outside the copy is writable"),
            "{why}"
        );
        assert!(check(&base, None, &[]).await.unwrap_err().contains("HOME"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
