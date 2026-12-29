//! The commit this build came from, so that an installed binary and a running core
//! can be told apart from a newer one, with `+dirty` when its sources had changes.
//! `OMS_REVISION` overrides it; outside this repository's Git it is "unknown".
use std::{path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=OMS_REVISION");
    let given = std::env::var("OMS_REVISION").ok().filter(|r| !r.is_empty());
    let revision = given.or_else(git).unwrap_or_else(|| {
        // Git did not answer for a checkout that is one: a file that is never there makes the
        // next build ask again, or it would stay unknown until the build folder is removed.
        if Path::new("../../.git").exists() {
            println!("cargo:rerun-if-changed=../../.git/asked-again");
        }
        "unknown".into()
    });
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
    // A shared target may reuse a build script compiled in another worktree.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let ours = std::fs::canonicalize(Path::new(&manifest).join("../..")).ok()?;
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
    // What the binary is built from; Cargo scans a directory as a whole.
    let sources = ["crates", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"];
    for source in sources {
        println!("cargo:rerun-if-changed={}", top.join(source).display());
    }
    let commit = ask(&["rev-parse", "--short=12", "HEAD"])?;
    let top = top.to_str()?;
    let status = [&["-C", top, "status", "--porcelain", "--"][..], &sources].concat();
    let dirty = !ask(&status)?.is_empty();
    Some(if dirty {
        format!("{commit}+dirty")
    } else {
        commit
    })
}
