//! A review names its immutable endpoints, what Git attached and which files
//! still need inspection. A worker's success never proves it read those files.
use super::{
    Base, MAX_DIFF, commit_tree, git, git_full, plain, private, readable, root, secret_note, tree,
    unquote,
};
use crate::{
    scrub,
    types::{Failure, FailureKind, Result},
};
use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(crate) struct Review {
    pub text: Option<String>,
    /// Distinguishes changes beyond a cut.
    pub full: Option<String>,
    /// An explicit range only. Commit/tree IDs survive a branch or FETCH_HEAD moving in a queue.
    pub pinned: Option<String>,
    pub target: Option<Target>,
    pub scope: String,
    pub files: String,
}

pub(crate) struct Target {
    pub repo: PathBuf,
    oid: String,
    tree: bool,
}

impl Target {
    pub async fn base(&self) -> Result<Base> {
        // A checkpoint can be a tree without a commit. Git worktrees need a commit.
        let commit = if self.tree {
            commit_tree(&self.repo, &self.oid, "", "1").await?
        } else {
            self.oid.clone()
        };
        Ok(Base {
            commit,
            ..Base::default()
        })
    }
}

/// The change under review, for a reviewer that has no shell: what is not
/// committed, everything since a commit or branch, `A..B`, or `A...B`: B since it
/// parted from A, as a pull request is seen.
pub async fn diff(cwd: &Path, base: Option<&str>) -> Result<Option<String>> {
    review_input(cwd, base).await.map(|input| input.text)
}

pub(crate) async fn review_input(cwd: &Path, base: Option<&str>) -> Result<Review> {
    let Some(root) = root(cwd).await else {
        return match base {
            Some(_) => Err(Failure::invalid("`base` needs a git repository")),
            None => Ok(Review::default()),
        };
    };
    let mut input = Review::default();
    let commit = async |name: &str| {
        let wanted = format!("{name}^{{commit}}");
        let args = ["rev-parse", "--verify", "-q", "--end-of-options", &wanted];
        let found = git(&root, &args, &[])
            .await
            .map_err(|_| Failure::invalid(format!("base `{name}` is not a commit or branch here")));
        found.map(|c| c.trim().to_string())
    };
    let parted = async |a: &str, b: &str, named_a: &str, named_b: &str| {
        let found = git(&root, &["merge-base", a, b], &[]).await;
        let none = || {
            Failure::invalid(format!(
                "`{named_a}` and `{named_b}` have no history in common"
            ))
        };
        found.map(|c| c.trim().to_string()).map_err(|_| none())
    };
    let reference;
    let from = match base {
        Some(range) if range.contains("..") => {
            let separator = if range.contains("...") { "..." } else { ".." };
            let (a, b) = range.split_once(separator).unwrap_or_default();
            let resolve = async |name: &str| match commit(name).await {
                Ok(id) => Ok((id, false)),
                Err(_) if separator == ".." => Ok((tree(&root, name).await?, true)),
                Err(e) => Err(e),
            };
            let (left, right) = tokio::try_join!(resolve(a), resolve(b))?;
            let (from, to) = (left.0, right.0);
            let common = if left.1 || right.1 {
                None
            } else if separator == "..." {
                Some(parted(&from, &to, a, b).await?)
            } else {
                // A..B compares two fixed states, even with unrelated histories.
                parted(&from, &to, a, b).await.ok()
            };
            reference = format!(
                "base {from}, target {to}, merge-base {}",
                common.as_deref().unwrap_or("unknown")
            );
            input.pinned = Some(format!("{from}{separator}{to}"));
            input.target = Some(Target {
                repo: root.clone(),
                oid: to,
                tree: right.1,
            });
            if separator == "..." {
                common.unwrap()
            } else {
                from
            }
        }
        Some(base) => {
            let head = commit("HEAD").await?;
            let base_id = commit(base).await?;
            let from = parted(&base_id, &head, base, "HEAD").await?;
            reference = format!("working tree at {head}, base {base_id}, merge-base {from}");
            from
        }
        None => {
            let head = commit("HEAD").await.unwrap_or_else(|_| "--cached".into());
            reference = format!("working tree at {head}");
            head
        }
    };
    let upto = input.target.as_ref().map(|target| target.oid.as_str());
    let range: Vec<&str> = [from.as_str()].into_iter().chain(upto).collect();
    // Names as Git quotes them, which keeps any name exact, renames with their source.
    let names = [&["diff", "--name-status", "--find-renames"][..], &range].concat();
    let names = git(&root, &names, &[]).await?;
    let new = match upto {
        Some(_) => String::new(),
        None => {
            let args = ["ls-files", "--others", "--exclude-standard"];
            git(&root, &args, &[]).await?
        }
    };
    let mut hidden: Vec<&str> = Vec::new();
    for line in names.lines() {
        // A renamed or copied secret is one under the new name too.
        let pair: Vec<&str> = line.split('\t').skip(1).collect();
        if pair.iter().any(|name| private(name)) {
            hidden.extend(pair);
        }
    }
    let untracked = new;
    let (secret_new, new): (Vec<&str>, Vec<&str>) = untracked.lines().partition(|n| private(n));
    hidden.extend(secret_new);
    let mut skip: Vec<OsString> = vec!["--".into()];
    for name in &hidden {
        let mut spec = OsString::from(":(top,literal,exclude)");
        spec.push(unquote(name));
        skip.push(spec);
    }
    let range: Vec<OsString> = range.iter().map(OsString::from).collect();
    let args = |what: &[&str]| -> Vec<OsString> {
        let mut all: Vec<OsString> = plain(what).into_iter().map(Into::into).collect();
        // A submodule's own changes would show its files, secrets and all.
        all.push("--submodule=short".into());
        all.extend(range.iter().cloned());
        all.extend(skip.iter().cloned());
        all
    };
    let show = [
        "diff",
        "--find-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
    ];
    let shown = git_full(&root, &args(&show), &[], Vec::new()).await;
    let huge = matches!(&shown, Err(e) if e.kind == FailureKind::MalformedOutput);
    let mut diff = if huge { String::new() } else { shown?.0 };
    // Keep edits beyond the prompt cutoff distinct for live review admission; one
    // that cannot be read counts as new each time.
    let full = match huge {
        true => Some(crate::cache::name("diff", &[&crate::now().to_string()])),
        false => (diff.len() > MAX_DIFF).then(|| crate::cache::name("diff", &[&diff])),
    };
    let mut attached = usize::MAX;
    let mut cutoff = String::new();
    if full.is_some() {
        let stat = args(&[&show[..], &["--stat=1000"]].concat());
        let stat = git_full(&root, &stat, &[], Vec::new()).await?.0;
        let preview = scrub::head(&stat, 16 * 1024);
        let truncated = if preview.len() < stat.len() {
            " (cut)"
        } else {
            ""
        };
        let cut = scrub::head(&diff, MAX_DIFF.saturating_sub(preview.len())).len();
        // The last started file may end after the cut. Never count it as fully attached.
        attached = diff[..cut]
            .lines()
            .filter(|l| l.starts_with("diff --git "))
            .count()
            .saturating_sub(1);
        cutoff = if huge {
            "diff too large to attach".into()
        } else {
            format!("diff cut after {cut} of {} bytes", diff.len())
        };
        let rest = match huge {
            true => "The diff is too large to attach; read the files.\n".into(),
            false => format!(
                "The diff is cut after {cut} of {} bytes; read the files for the rest.\n\n{}",
                diff.len(),
                &diff[..cut]
            ),
        };
        diff = format!("File summary{truncated} (`git diff --stat`):\n{preview}\n{rest}");
    }
    let mut text = String::new();
    if upto.is_none() {
        let status = git(
            &root,
            &plain(&["--no-optional-locks", "status", "--short"]),
            &[],
        )
        .await?;
        if !status.trim().is_empty() {
            let status = crate::scrub::head(&status, 8 * 1024);
            text.push_str(&format!("`git status --short`:\n{status}\n"));
        }
    }
    text.push_str(&diff);
    if !new.is_empty() {
        let new: Vec<String> = new.iter().map(|n| readable(n)).collect();
        text.push_str("\nUntracked files (read them directly):\n");
        text.push_str(crate::scrub::head(&(new.join("\n") + "\n"), 8 * 1024));
    }
    let mut seen = HashSet::new();
    hidden.retain(|name| seen.insert(*name));
    text.push_str(&secret_note(&hidden));

    // Keep file evidence outside the prompt and the run record. It remains
    // available after the temporary checkout and original refs are gone.
    let mut shown = 0;
    let mut count = 0;
    let mut record = |status: &str, line: &str| {
        count += 1;
        input.files.push_str(&format!("{status}\t{line}\n"));
    };
    for line in names.lines() {
        let status = if line.split('\t').skip(1).any(|name| seen.contains(name)) {
            "private"
        } else if shown < attached {
            shown += 1;
            "diff"
        } else {
            "unreviewed"
        };
        record(status, line);
    }
    for name in untracked.lines() {
        record(
            if seen.contains(name) {
                "private"
            } else {
                "untracked"
            },
            name,
        );
    }
    if input.files.len() > 32 << 20 || count > 100_000 {
        return Err(Failure::invalid(
            "review file list exceeds 100000 files or 32 MiB; narrow the range",
        ));
    }
    if count > 0 || input.target.is_some() {
        let unit = |n| if n == 1 { "file" } else { "files" };
        input.scope = format!("review scope: {reference}, {count} {}", unit(count));
        if input.target.is_none() {
            let id = crate::cache::name(
                "diff",
                &[&input.files, &text, full.as_deref().unwrap_or_default()],
            );
            input.scope += &format!(", snapshot {id} (live files may change)");
        }
        if count > shown {
            if !cutoff.is_empty() {
                input.scope += &format!(", {cutoff}");
            }
            let omitted = count - shown;
            input.scope += &format!(
                ", diff incomplete. Outside the supplied diff: {omitted} {}.",
                unit(omitted)
            );
            text = format!(
                "Diff incomplete. Treat {omitted} {} as unreviewed unless inspected separately. State the limits of your review.\n{text}",
                unit(omitted)
            );
        }
    }
    input.text = (!text.trim().is_empty()).then_some(text);
    input.full = full;
    Ok(input)
}
