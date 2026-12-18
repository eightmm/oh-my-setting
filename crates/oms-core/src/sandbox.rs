//! A boundary for a worker whose CLI brings none, built from an allowlist: what
//! is not named here does not exist for it. Its commands run under bwrap, on
//! Linux: the system folders and the toolchains of the home directory
//! read-only, the copy writable but not its `.git`, an empty home, `/tmp` and
//! `/run` (so no socket of the host can be reached), no network, and only the
//! environment named here. Its own file tools read only the same folders.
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
    ".nvm",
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
/// the toolchains of `home`, and `extra` from the config (absolute, or under `~/`).
pub fn readable(home: Option<&Path>, extra: &[String]) -> Vec<PathBuf> {
    let system = SYSTEM.iter().map(PathBuf::from);
    let tools = home
        .into_iter()
        .flat_map(|home| TOOLCHAINS.iter().map(move |t| home.join(t)));
    let extra = extra.iter().filter_map(|p| match p.strip_prefix("~/") {
        Some(rest) => home.map(|home| home.join(rest)),
        None => Some(PathBuf::from(p)).filter(|p| p.is_absolute()),
    });
    let mut all: Vec<PathBuf> = system.chain(tools).chain(extra).collect();
    all.retain(|p| p.exists());
    all.dedup();
    all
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

/// Mounts that show a copy's commands the repository read-only, so that `git
/// status`, `diff` and `log` work, with its settings cut to what reading needs: a
/// remote's address, a credential helper or an included file can hold a key.
/// None if the settings cannot be cut.
fn git_view(copy: &Path) -> Option<Vec<(PathBuf, PathBuf)>> {
    let (own, common) = repository(copy)?;
    let mut binds = vec![(common.clone(), common.clone())];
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

/// The environment commands keep, from this process's.
pub fn env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(name, _)| ENV.contains(&name.as_str()) || name.starts_with("LC_"))
        .collect()
}

/// The command that runs a program inside the boundary for `copy`, up to its `--`.
pub fn wrap(
    bwrap: &Path,
    copy: &Path,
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
    mount(copy, vec!["--bind".into(), at(copy), at(copy)]);
    // A copy is a Git worktree: its `.git` names the caller's repository.
    let link = copy.join(".git");
    if link.exists() {
        mount(&link, vec!["--ro-bind".into(), at(&link), at(&link)]);
    }
    for (from, to) in git_view(copy).unwrap_or_default() {
        mount(&to, vec!["--ro-bind".into(), at(&from), at(&to)]);
    }
    mounts.sort_by_key(|(dest, _)| dest.components().count());
    let mut args = vec![at(bwrap)];
    args.extend(mounts.into_iter().flat_map(|(_, words)| words));
    args.extend(words(&[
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
    args.extend(words(&["--setenv", "TMPDIR", "/tmp", "--"]));
    args
}

/// What the probe asks inside the boundary; it prints `sealed` only if all holds.
const PROBE: &str = r#"echo ok >"$0/made" || exit 1
if (echo x >"$1/out") 2>/dev/null; then echo "a folder outside the copy is writable"; exit 1; fi
if [ -n "$(ls -A /run 2>/dev/null)" ]; then echo "the host's /run is shown"; exit 1; fi
if [ "$(grep -c : /proc/net/dev)" != 1 ]; then echo "the network is shown"; exit 1; fi
echo sealed"#;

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
    seal(bwrap, scratch, home, extra).await
}

async fn seal(
    bwrap: PathBuf,
    scratch: &Path,
    home: &Path,
    extra: &[String],
) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = scratch.join(format!("sandbox-check-{}-{nanos}", std::process::id()));
    let (copy, outside) = (dir.join("copy"), dir.join("outside"));
    for d in [&copy, &outside] {
        std::fs::create_dir_all(d).map_err(|e| format!("sandbox check: {e}"))?;
    }
    let readable = readable(Some(home), extra);
    let mut args = wrap(&bwrap, &copy, home, &readable, &env());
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
        let base = scratch("sandbox-test");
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
        // A socket of the host, as a desktop session or a container daemon has.
        let socket = base.join("host.sock");
        let _listening = UnixListener::bind(&socket).unwrap();
        let bwrap = match check(&base, Some(&home), &[]).await {
            Ok(bwrap) => bwrap,
            Err(why) => return required(&why),
        };
        std::fs::write(copy.join(".git"), "gitdir: elsewhere\n").unwrap();
        let script = r#"echo in >"$0/in"
            echo out >"$1/out" 2>/dev/null && echo wrote-outside
            echo x >>"$0/.git" 2>/dev/null && echo wrote-link
            echo tmp >/tmp/t && cat /tmp/t
            grep -c : /proc/net/dev
            cat "$2/.cargo/bin/tool" "$2/.venv/python"
            cat "$2/notes" "$2/.ssh/id_test" "$2/.cargo/credentials.toml" 2>/dev/null
            [ -e "$3" ] && echo socket-shown
            find / -path /proc -prune -o -type s -print 2>/dev/null
            ls -A /run
            env | cut -d= -f1 | sort | tr '\n' ' '"#;
        // A folder from `sandbox_read`; a relative one means nothing.
        let extra = ["~/.venv".to_string(), "relative".to_string()];
        let readable = readable(Some(&home), &extra);
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())];
        let mut args = wrap(&bwrap, &copy, &home, &readable, &env);
        let program = args.remove(0);
        let out = std::process::Command::new(program)
            .args(args)
            .args(["/bin/sh", "-c", script])
            .args([&copy, &outside, &home, &socket])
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
        let lines = text.lines().collect::<Vec<_>>();
        assert_eq!(
            lines,
            ["tmp", "1", "tool", "venv", "HOME PATH PWD TMPDIR "],
            "{text}"
        );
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
        std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
        let script = r#"cd "$0" || exit 1
            git status --short
            git log --oneline | wc -l
            git diff --stat | tail -1
            git config extensions.objectformat
            grep -rl "$1" "$2" 2>/dev/null | head -3
            git remote"#;
        let readable = readable(Some(&home), &[]);
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())];
        let mut args = wrap(&bwrap, &copy, &home, &readable, &env);
        let program = args.remove(0);
        let out = std::process::Command::new(program)
            .args(args)
            .args(["/bin/sh", "-c", script])
            .arg(&copy)
            .arg(&key)
            .arg(repo.join(".git"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let lines = text.lines().map(str::trim).collect::<Vec<_>>();
        assert_eq!(
            lines,
            [
                "M a.txt",
                "1",
                "1 file changed, 1 insertion(+), 1 deletion(-)",
                "sha256"
            ],
            "{text}"
        );
        // The repository itself keeps its settings.
        let kept = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        assert!(kept.contains(&url) && kept.contains("worktreeConfig"));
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
        let why = seal(noop, &base, &home, &[]).await.unwrap_err();
        assert!(
            why.contains("a folder outside the copy is writable"),
            "{why}"
        );
        assert!(check(&base, None, &[]).await.unwrap_err().contains("HOME"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
