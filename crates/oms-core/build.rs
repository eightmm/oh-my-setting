//! The commit this build came from, so that an installed binary and a running core
//! can be told apart from a newer one. `OMS_REVISION` overrides it; outside this
//! repository's Git it is "unknown".
use std::{path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=OMS_REVISION");
    let given = std::env::var("OMS_REVISION").ok().filter(|r| !r.is_empty());
    let revision = given.or_else(git).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=OMS_REVISION={revision}");
}

fn ask(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    out.status.success().then(|| text.trim().to_string())
}

fn git() -> Option<String> {
    // A copy of the sources inside another repository is not that repository's commit.
    let top = std::fs::canonicalize(ask(&["rev-parse", "--show-toplevel"])?).ok()?;
    let ours = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).ok()?;
    if top != ours {
        return None;
    }
    // A missing file would make Cargo run this on every build. In a worktree `.git` is a file.
    let mut watched = vec!["HEAD".to_string(), "logs/HEAD".into(), "packed-refs".into()];
    watched.extend(ask(&["symbolic-ref", "-q", "HEAD"]));
    for name in watched {
        if let Some(path) = ask(&["rev-parse", "--git-path", &name])
            && Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    ask(&["rev-parse", "--short=12", "HEAD"])
}
