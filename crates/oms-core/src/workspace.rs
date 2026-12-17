//! Git access. A write worker gets a disposable worktree holding a snapshot of
//! the caller's current files; its result is a patch the caller may apply.
use crate::{
    process::{self, Spec},
    types::{Failure, FailureKind, Result},
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_DIFF: usize = 200 * 1024;

async fn git(cwd: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String> {
    let mut vars: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| matches!(k.as_str(), "PATH" | "HOME" | "XDG_CONFIG_HOME" | "LANG"))
        .collect();
    vars.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
    vars.extend(
        env.iter()
            .map(|(k, v)| (k.to_string(), v.display().to_string())),
    );
    // Repository hooks and filters of an untrusted tree have no say here.
    let mut full: Vec<OsString> = [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ]
    .map(Into::into)
    .into();
    full.extend(args.iter().map(OsString::from));
    let (code, out, err) = process::capture(Spec {
        program: "git".into(),
        args: full,
        env: vars,
        cwd: cwd.into(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(120),
    })
    .await?;
    if code == 0 {
        Ok(out)
    } else {
        Err(Failure::new(
            FailureKind::InvalidRequest,
            format!("git {}: {}", args.first().unwrap_or(&""), err.trim()),
        ))
    }
}

pub async fn root(cwd: &Path) -> Option<PathBuf> {
    let out = git(cwd, &["rev-parse", "--show-toplevel"], &[])
        .await
        .ok()?;
    Some(PathBuf::from(out.trim_end()))
}

/// The uncommitted change of a repository, for a reviewer that has no shell.
pub async fn diff(cwd: &Path) -> Option<String> {
    let root = root(cwd).await?;
    let head = git(&root, &["rev-parse", "--verify", "-q", "HEAD"], &[]).await;
    let base = if head.is_ok() { "HEAD" } else { "--cached" };
    let args = ["diff", "--no-ext-diff", "--no-textconv", "--no-color", base];
    let mut text = git(&root, &args, &[]).await.ok()?;
    let new = git(&root, &["ls-files", "--others", "--exclude-standard"], &[])
        .await
        .ok()?;
    if text.len() > MAX_DIFF {
        let cut = crate::scrub::head(&text, MAX_DIFF).len();
        let rest = text.len() - cut;
        text.truncate(cut);
        text.push_str(&format!(
            "\n[diff cut: {rest} more bytes; read the files]\n"
        ));
    }
    if !new.is_empty() {
        text.push_str("\nUntracked files (read them directly):\n");
        text.push_str(crate::scrub::head(&new, 8 * 1024));
    }
    (!text.trim().is_empty()).then_some(text)
}

pub struct Checkout {
    repo: PathBuf,
    base: String,
    pub path: PathBuf,
    /// Same place inside the copy as the caller's directory in the repository.
    pub cwd: PathBuf,
}

impl Checkout {
    /// Commits the working files, tracked and untracked, to an unreferenced
    /// object through a private index. The caller's index and refs stay as is.
    pub async fn create(cwd: &Path, at: &Path) -> Result<Self> {
        let repo = root(cwd).await.ok_or_else(|| {
            Failure::invalid("write and verify runs need a git repository to isolate changes in")
        })?;
        let index = at.with_extension("index");
        let env = [("GIT_INDEX_FILE", index.as_path())];
        let snapshot = async {
            let head = git(&repo, &["rev-parse", "--verify", "HEAD"], &[]).await?;
            git(&repo, &["read-tree", "HEAD"], &env).await?;
            git(&repo, &["add", "-A", "."], &env).await?;
            let tree = git(&repo, &["write-tree"], &env).await?;
            let args = [
                "-c",
                "user.name=oms-v2",
                "-c",
                "user.email=oms-v2@localhost",
                "-c",
                "commit.gpgSign=false",
                "commit-tree",
                tree.trim(),
                "-p",
                head.trim(),
                "-m",
                "oms-v2 worker snapshot",
            ];
            git(&repo, &args, &[]).await
        }
        .await;
        let _ = std::fs::remove_file(&index);
        let base = snapshot?.trim().to_string();
        let at_text = at.display().to_string();
        git(
            &repo,
            &["worktree", "add", "--quiet", "--detach", &at_text, &base],
            &[],
        )
        .await?;
        let inner = std::fs::canonicalize(cwd)
            .ok()
            .and_then(|c| c.strip_prefix(&repo).map(Path::to_path_buf).ok())
            .unwrap_or_default();
        Ok(Self {
            cwd: at.join(inner),
            repo,
            base,
            path: at.into(),
        })
    }

    /// Takes over a copy left by a dead owner; its HEAD is still the snapshot.
    pub async fn reopen(cwd: &Path, at: &Path) -> Option<Self> {
        let repo = root(cwd).await?;
        let base = git(at, &["rev-parse", "HEAD"], &[]).await.ok()?;
        Some(Self {
            repo,
            base: base.trim().into(),
            path: at.into(),
            cwd: at.into(),
        })
    }

    /// Lists the changed files and, if there are any, has Git itself write the
    /// patch: its bytes must survive line endings and encodings unchanged.
    pub async fn change(&self, patch: &Path) -> Result<Vec<String>> {
        git(&self.path, &["add", "-A", "."], &[]).await?;
        let names = ["diff", "--cached", "--name-status", &self.base];
        let files = git(&self.path, &names, &[]).await?;
        if !files.is_empty() {
            let output = format!("--output={}", patch.display());
            // Every option here overrides a user setting that would make a
            // patch `git apply` refuses.
            let args = [
                "diff",
                "--cached",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--submodule=short",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "-U3",
                &output,
                &self.base,
            ];
            git(&self.path, &args, &[]).await?;
        }
        Ok(files.lines().map(Into::into).collect())
    }

    pub async fn remove(self) {
        let path = self.path.display().to_string();
        let args = ["worktree", "remove", "--force", &path];
        if git(&self.repo, &args, &[]).await.is_err() {
            let _ = std::fs::remove_dir_all(&self.path);
            let _ = git(&self.repo, &["worktree", "prune"], &[]).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, script: &str) -> String {
        let out = std::process::Command::new("sh")
            .args(["-ec", script])
            .current_dir(dir)
            .output();
        let out = out.unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    #[tokio::test]
    async fn a_worker_copy_has_dirty_files_and_returns_an_applicable_patch() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            git config diff.noprefix true; git config diff.context 0
            printf 'x\\r\\ny\\r\\n' > crlf; printf 'caf\\351\\n' > latin1
            echo one > a; echo s > sub/s; echo skip > .gitignore; git add .; git commit -qm i
            echo two > a; echo new > fresh; echo x > skip; git add fresh",
        );
        let before = sh(
            &repo,
            "git status --porcelain; git stash list; git for-each-ref",
        );

        let copy = Checkout::create(&repo.join("sub"), &tmp.join("copy"))
            .await
            .unwrap();
        assert!(copy.cwd.ends_with("sub"));
        let read = |f: &str| std::fs::read_to_string(copy.path.join(f)).ok();
        assert_eq!(read("a").as_deref(), Some("two\n"));
        assert_eq!(read("fresh").as_deref(), Some("new\n"));
        assert_eq!(read("skip"), None, "ignored files stay out");
        let patch = tmp.join("p");
        assert!(copy.change(&patch).await.unwrap().is_empty());

        std::fs::write(copy.path.join("a"), "three\n").unwrap();
        std::fs::write(copy.path.join("made"), "m\n").unwrap();
        std::fs::write(copy.path.join("crlf"), "x\r\nz\r\n").unwrap();
        std::fs::write(copy.path.join("latin1"), b"caf\xe9 \xe8\n").unwrap();
        std::fs::write(copy.path.join("long"), vec![b'l'; 5 << 20]).unwrap();
        let files = copy.change(&patch).await.unwrap();
        assert_eq!(
            files,
            ["M\ta", "M\tcrlf", "M\tlatin1", "A\tlong", "A\tmade"]
        );
        assert_eq!(std::fs::read_to_string(repo.join("a")).unwrap(), "two\n");
        copy.remove().await;
        assert_eq!(
            sh(
                &repo,
                "git status --porcelain; git stash list; git for-each-ref"
            ),
            before
        );
        assert_eq!(sh(&repo, "git worktree list | wc -l").trim(), "1");

        sh(&repo, "git apply ../p; grep -q three a; grep -q m made");
        let bytes = |f: &str| std::fs::read(repo.join(f)).unwrap();
        assert_eq!(bytes("crlf"), b"x\r\nz\r\n");
        assert_eq!(bytes("latin1"), b"caf\xe9 \xe8\n");
        assert_eq!(bytes("long").len(), 5 << 20);
        assert!(diff(&repo).await.unwrap().contains("three"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
