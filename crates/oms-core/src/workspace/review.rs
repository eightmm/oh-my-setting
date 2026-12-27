//! A review names its immutable endpoints, what Git attached and which files
//! still need inspection. A worker's success never proves it read those files.
use super::{
    Base, MAX_DIFF, commit_tree, git, git_full, plain, private, readable, root, secret_note, tree,
    unquote,
};
use crate::{
    cache, scrub,
    store::{REVIEW_BYTES, REVIEW_FILES, Store},
    types::{Action, Failure, FailureKind, Result, RunRecord, RunStatus},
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
    pub anchor: Option<Anchor>,
}

/// No findings or worker text here. Even an independent reviewer can
/// prioritize a changed range without inheriting a previous conclusion.
pub(crate) struct Anchor {
    key: String,
    base: String,
    common: String,
    target: String,
}

impl Anchor {
    pub fn record(&self, store: &Store, run: &RunRecord) -> Result<()> {
        let data = format!("{} {} {} {}", run.id, self.base, self.common, self.target);
        store.remember(
            "review-range",
            &[&self.key, run.session.as_deref().unwrap_or_default()],
            &data,
        )
    }
}

impl Review {
    pub fn save_files(&self, store: &Store, id: &str) -> Result<()> {
        let files = scrub::redact(&self.files);
        // A replacement can grow, or a multiline pattern can consume the
        // next row. Redaction never adds a tab or newline. Git quotes both
        // inside paths, so every such byte here is structural.
        if let std::borrow::Cow::Owned(text) = &files {
            let separators = |s: &str| s.matches(['\t', '\n']).count();
            if text.len() > REVIEW_BYTES || separators(text) != separators(&self.files) {
                return Err(Failure::invalid(
                    "cannot preserve the review file list after redaction; narrow the range",
                ));
            }
        }
        store.put(id, "review.txt", &files)
    }

    pub async fn prioritize(&mut self, store: &Store, session: Option<&str>) {
        let (Some(anchor), Some(target)) = (&self.anchor, &self.target) else {
            return;
        };
        let Some(previous) =
            store.recall("review-range", &[&anchor.key, session.unwrap_or_default()])
        else {
            return;
        };
        let mut fields = previous.split(' ');
        let (Some(id), Some(base), Some(common), Some(old), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return;
        };
        if !crate::store::plain_id(id)
            || !matches!(old.len(), 40 | 64)
            || !old.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return;
        }
        let Ok(Some(prior)) = store.known(id) else {
            return;
        };
        if prior.action != Action::Review
            || prior.status != RunStatus::Succeeded
            || prior.session.as_deref() != session
        {
            return;
        }
        let repo = &target.repo;
        let new = anchor.target.as_str();
        let reset = base != anchor.base
            || common != anchor.common
            || (old != new
                && git(repo, &["merge-base", "--is-ancestor", old, new], &[])
                    .await
                    .is_err());
        let focus = if reset {
            format!("Review the whole range again. The base or history changed since {id}.")
        } else if old == new {
            return;
        } else {
            let args = [
                "diff",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                old,
                new,
            ];
            let Ok(delta) = git(repo, &args, &[]).await else {
                return;
            };
            let changed: HashSet<_> = delta.lines().collect();
            let visible = || {
                self.files
                    .lines()
                    .filter(|l| !l.starts_with("private\t"))
                    .map(|line| line.split_once("\t@@ ").map_or(line, |(names, _)| names))
                    .filter_map(|l| l.rsplit_once('\t').map(|(_, name)| name))
            };
            let mut paths = Vec::new();
            let mut count = 0;
            for path in visible().filter(|n| changed.contains(n)) {
                count += 1;
                if paths.len() == 20 {
                    paths.pop(); // keep the tail visible too
                }
                paths.push(path);
            }
            if paths.is_empty() {
                return;
            }
            let stem = |name: &str| {
                Path::new(name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let stems: Vec<_> = paths
                .iter()
                .map(|name| stem(name))
                .filter(|s| s.len() >= 3)
                .collect();
            let related: Vec<_> = visible()
                .filter(|n| !changed.contains(n) && stems.iter().any(|s| n.contains(s)))
                .take(8)
                .collect();
            let mut summary =
                format!("Since {id}, prioritize changed hunks of {old}..{new} and their callers. ");
            let list = paths.join(", ");
            if count > paths.len() || list.len() > 1400 {
                summary.push_str(&format!(
                    "{count} changed paths; list cut. Last: {}. ",
                    scrub::head(paths.last().unwrap(), 320)
                ));
            }
            summary.push_str(&format!("Candidate paths: {}", scrub::head(&list, 1400)));
            if !related.is_empty() {
                summary.push_str(&format!(". Related by name: {}", related.join(", ")));
            }
            summary.truncate(scrub::head(&summary, 2048).len());
            summary
        };
        self.scope.push_str(&format!(", {}", scrub::redact(&focus)));
        self.text = Some(format!("{focus}\n{}", self.text.take().unwrap_or_default()));
    }
}

/// Only coordinate pairs, never arbitrary text after a hunk header. Per
/// file this is evidence of supplied lines, not proof the worker read them.
fn coordinates(diff: &str) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            files.push(String::new());
        } else if let Some(current) = files.last_mut() {
            if let Some((range, _)) = line.strip_prefix("@@ ").and_then(|s| s.split_once(" @@"))
                && range
                    .bytes()
                    .all(|c| c.is_ascii_digit() || b"-+, ".contains(&c))
            {
                current.push_str(" @@ ");
                current.push_str(range);
            } else if line.starts_with("Binary files ") {
                *current = "binary".into();
            }
        }
    }
    files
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
    let commit = async |name: &str| super::commit(&root, name).await;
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
            if let Some(common) = &common {
                input.anchor = Some(Anchor {
                    key: cache::name("range", &[&root.to_string_lossy(), range]),
                    base: from.clone(),
                    common: common.clone(),
                    target: to.clone(),
                });
            }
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
    let mut seen = HashSet::new();
    hidden.retain(|name| seen.insert(*name));
    let excluded_path = |line: &str| line.split('\t').skip(1).any(|name| seen.contains(name));
    let mut skip: Vec<OsString> = vec!["--".into()];
    for name in &hidden {
        let mut spec = OsString::from(":(top,literal,exclude)");
        spec.push(unquote(name));
        skip.push(spec);
    }
    let range: Vec<OsString> = range.iter().map(OsString::from).collect();
    let show = async |format: &str| -> Result<String> {
        let what = [
            "diff",
            format,
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            // A submodule's own changes would show its files, secrets and all.
            "--submodule=short",
        ];
        // Live paths may change after screening. Ask the same Git process
        // for its path list, with the exact quoting used by --name-status.
        let flags = if upto.is_none() {
            [&what[..], &["--raw"]].concat()
        } else {
            plain(&what)
        };
        let mut args: Vec<OsString> = flags.into_iter().map(Into::into).collect();
        args.extend(range.iter().chain(&skip).cloned());
        let (mut output, _) = git_full(&root, &args, &[], Vec::new()).await?;
        if upto.is_none() {
            // One raw record per change, then the patch or stat. Compare
            // status and *all* paths, including both sides of a rename.
            let changed =
                || Failure::invalid("review paths changed after screening; retry the review");
            let mut rest = output.as_str();
            for name in names.lines().filter(|line| !excluded_path(line)) {
                let (line, tail) = rest.split_once('\n').ok_or_else(changed)?;
                if !line.starts_with(':') || line.splitn(5, ' ').nth(4) != Some(name) {
                    return Err(changed());
                }
                rest = tail;
            }
            if rest.starts_with(':') {
                return Err(changed());
            }
            let rest = rest.strip_prefix('\n').unwrap_or(rest);
            output.drain(..output.len() - rest.len());
        }
        Ok(output)
    };
    let shown = show("--patch").await;
    let huge = matches!(&shown, Err(e) if e.kind == FailureKind::MalformedOutput);
    let mut diff = if huge { String::new() } else { shown? };
    // Keep edits beyond the prompt cutoff distinct for live review admission; one
    // that cannot be read counts as new each time.
    let full = match huge {
        true => Some(crate::cache::name("diff", &[&crate::now().to_string()])),
        false => (diff.len() > MAX_DIFF).then(|| crate::cache::name("diff", &[&diff])),
    };
    let mut ranges;
    let mut cutoff = String::new();
    if full.is_some() {
        let stat = show("--stat=1000").await?;
        let preview = scrub::head(&stat, 16 * 1024);
        let truncated = if preview.len() < stat.len() {
            " (cut)"
        } else {
            ""
        };
        let cut = scrub::head(&diff, MAX_DIFF.saturating_sub(preview.len())).len();
        // The last started file may end after the cut. Never count it as fully attached.
        ranges = coordinates(&diff[..cut]);
        ranges.pop();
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
    } else {
        ranges = coordinates(&diff);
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
    text.push_str(&secret_note(&hidden));

    // Keep file evidence outside the prompt and the run record. It remains
    // available after the temporary checkout and original refs are gone.
    let mut shown = 0;
    let mut count = 0;
    let mut excluded = 0;
    let mut record = |status: &str, line: &str| {
        count += 1;
        excluded += usize::from(status == "private");
        input.files.push_str(&format!("{status}\t{line}\n"));
    };
    let mut ranges = ranges.into_iter();
    for line in names.lines() {
        if excluded_path(line) {
            record("private", line);
        } else if line.starts_with("U\t") {
            record("unreviewed", line);
        } else if let Some(mut hunks) = ranges.next() {
            // Git emits a deletion and an addition for a single T in
            // --name-status. Neither half belongs to the following path.
            if line.starts_with("T\t") {
                let Some(other) = ranges.next() else {
                    record("unreviewed", line);
                    continue;
                };
                if other == "binary" {
                    hunks = other;
                } else if hunks != "binary" {
                    hunks.push_str(&other);
                }
            }
            if hunks == "binary" {
                record("binary", line);
            } else {
                shown += 1;
                if hunks.is_empty() {
                    record("diff", line);
                } else {
                    record("diff", &format!("{line}\t{}", hunks.trim_start()));
                }
            }
        } else {
            record("unreviewed", line);
        }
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
    if input.files.len() > REVIEW_BYTES || count > REVIEW_FILES {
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
            let omitted = count - shown - excluded;
            input.scope += &format!(
                ", diff incomplete. Outside the supplied diff: {omitted} {}; private exclusions: {excluded}.",
                unit(omitted)
            );
            if omitted > 0 {
                text = format!(
                    "Diff incomplete. Treat {omitted} {} as unreviewed unless inspected separately. State the limits of your review.\n{text}",
                    unit(omitted)
                );
            }
        }
    }
    input.text = (!text.trim().is_empty()).then_some(text);
    input.full = full;
    Ok(input)
}
