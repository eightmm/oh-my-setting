//! An OS boundary for the commands of a worker whose CLI brings none: bwrap, on
//! Linux. It mirrors Claude's sandbox with no domain allowed and Codex's
//! workspace-write: no network, the copy writable but not its link to the
//! repository, a private /tmp, and the rest readable except the credentials
//! Claude hides by default, and those of Kubernetes and Docker.
use crate::process::{self, Spec};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

/// Folders of the home directory that Claude's sandbox hides by default; a
/// worker without network has no use for cluster and registry logins either.
const HIDDEN: &[&str] = &[
    ".ssh",
    ".aws",
    ".config/gcloud",
    ".azure",
    ".gnupg",
    ".kube",
    ".docker",
];

/// The home directory the worker gets.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

/// The credential folders of `home`, which workers may not read.
pub fn hidden(home: Option<&Path>) -> Vec<PathBuf> {
    home.map_or_else(Vec::new, |home| {
        HIDDEN.iter().map(|name| home.join(name)).collect()
    })
}

/// The command that runs a program inside the boundary for `copy`, up to its `--`.
pub fn wrap(bwrap: &Path, copy: &Path, home: Option<&Path>) -> Vec<String> {
    let at = |path: &Path| path.display().to_string();
    let mut args = vec![at(bwrap)];
    let mut add = |words: &[&str]| args.extend(words.iter().map(|w| w.to_string()));
    add(&["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
    add(&["--tmpfs", "/tmp", "--bind", &at(copy), &at(copy)]);
    // A copy is a Git worktree: its `.git` names the caller's repository.
    let link = copy.join(".git");
    if link.exists() {
        add(&["--ro-bind", &at(&link), &at(&link)]);
    }
    // An empty folder over each; one that does not exist cannot be read anyway.
    for dir in hidden(home).iter().filter(|dir| dir.is_dir()) {
        add(&["--tmpfs", &at(dir)]);
    }
    add(&[
        "--unshare-net",
        "--unshare-pid",
        "--die-with-parent",
        "--new-session",
    ]);
    add(&["--setenv", "TMPDIR", "/tmp", "--"]);
    args
}

/// Where bwrap is, if it can make the boundary here; why not otherwise. Starts
/// it once in a scratch directory, and calls no model.
pub async fn check(scratch: &Path) -> Result<PathBuf, String> {
    if !cfg!(target_os = "linux") {
        return Err("write runs need bwrap, which is Linux only".into());
    }
    let bwrap = crate::provider::find_program(None, "bwrap")
        .ok_or("write runs need bwrap, which is not installed")?;
    let dir = scratch.join(format!("sandbox-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("sandbox check: {e}"))?;
    let mut args = wrap(&bwrap, &dir, home().as_deref());
    let program = PathBuf::from(args.remove(0));
    args.extend(["/bin/sh", "-c", "echo ok >\"$0/made\""].map(String::from));
    args.push(dir.display().to_string());
    let spec = Spec {
        program,
        args: args.into_iter().map(OsString::from).collect(),
        env: process::helper_env(&[]),
        merged: false,
        cwd: dir.clone(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(10),
    };
    let ran = process::capture(spec).await;
    let made = std::fs::read_to_string(dir.join("made")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    match ran {
        Ok((0, ..)) if made == "ok\n" => Ok(bwrap),
        Ok((_, _, err)) => {
            let why = err.lines().next().unwrap_or("it failed").trim().to_string();
            Err(format!(
                "write runs need bwrap, which does not work here: {why}"
            ))
        }
        Err(e) => Err(format!(
            "write runs need bwrap, which does not work here: {e}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boundary itself, where bwrap works on this host.
    #[tokio::test]
    async fn only_the_copy_is_writable_and_there_is_no_network_nor_credentials() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("sandbox-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (copy, outside, home) = (base.join("copy"), base.join("outside"), base.join("home"));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        for dir in hidden(Some(&home)) {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("secret"), "private\n").unwrap();
        }
        std::fs::write(home.join("notes"), "public\n").unwrap();
        let bwrap = match check(&base).await {
            Ok(bwrap) => bwrap,
            Err(why) => {
                eprintln!("skipped: {why}");
                return;
            }
        };
        std::fs::write(copy.join(".git"), "gitdir: elsewhere\n").unwrap();
        let script = r#"echo in >"$0/in"
            echo out >"$1/out" 2>/dev/null && echo wrote-outside
            echo x >>"$0/.git" 2>/dev/null && echo wrote-link
            echo tmp >/tmp/t && cat /tmp/t
            grep -c : /proc/net/dev
            cat "$2/notes" "$2"/.*/secret "$2"/.config/*/secret 2>/dev/null"#;
        let mut args = wrap(&bwrap, &copy, Some(&home));
        let program = args.remove(0);
        // This checkout can lie under /tmp, which the boundary replaces: the
        // test folder is shown as one elsewhere would be, read-only.
        let tmp = args.iter().position(|a| a == "/tmp").unwrap() + 1;
        let shown = base.display().to_string();
        args.splice(tmp..tmp, ["--ro-bind".into(), shown.clone(), shown]);
        let out = std::process::Command::new(program)
            .args(args)
            .args(["/bin/sh", "-c", script])
            .arg(&copy)
            .arg(&outside)
            .arg(&home)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(std::fs::read_to_string(copy.join("in")).unwrap(), "in\n");
        assert!(
            !outside.join("out").exists() && !text.contains("wrote-outside"),
            "{text}"
        );
        assert!(!text.contains("wrote-link"), "{text}");
        assert_eq!(
            std::fs::read_to_string(copy.join(".git")).unwrap(),
            "gitdir: elsewhere\n"
        );
        // A private /tmp, only the loopback device, and no credentials.
        let lines = text.lines().collect::<Vec<_>>();
        assert_eq!(lines, ["tmp", "1", "public"], "{text}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
