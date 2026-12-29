//! What turns and patches changed in a repository, for somebody who only looks.
//! [`crate::history`] ends what was kept long enough as it lists, and writes to show; here
//! nothing is written, neither to the state of OMS nor to Git.
use crate::{
    history::Entry,
    patches::{Patch, Reader},
    store::Store,
    types::Result,
    workspace::{PATCH, PLAIN_NAMES, alone, git_pour, git_with},
};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Lists of so many repositories, and none larger than any that OMS writes.
const MOST: usize = 500;
const LARGEST: u64 = 8 * 1024 * 1024;

/// The changes that are kept of one repository, or of one linked worktree.
pub struct Past {
    /// Tells it from the others, whose changes can have the same ids.
    pub key: String,
    pub root: PathBuf,
    /// Newest first.
    pub entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Saved {
    root: PathBuf,
    entries: Vec<Entry>,
}

/// One that cannot be read is left out.
pub fn all(store: &Store) -> Vec<Past> {
    let read = |path: PathBuf| {
        let meta = fs::symlink_metadata(&path).ok()?;
        let fits = meta.is_file() && meta.len() <= LARGEST;
        let saved = fits.then(|| fs::read(&path).ok()).flatten()?;
        let Saved { root, mut entries } = serde_json::from_slice(&saved).ok()?;
        entries.reverse();
        for e in &mut entries {
            // Whoever changes something next ends that.
            e.kept_until = e.kept_until.filter(|end| *end > crate::now());
        }
        let key = path.file_stem()?.to_str()?.to_string();
        Some(Past { key, root, entries })
    };
    let files = fs::read_dir(store.history()).into_iter().flatten();
    let files = files.filter_map(|e| Some(e.ok()?.path()));
    let lists = files.filter(|p| p.extension().is_some_and(|x| x == "json"));
    lists.take(MOST).filter_map(read).collect()
}

/// Notes which of them Git has cleaned up, as the repository at `root` has it.
pub async fn look_up(root: &Path, entries: &mut [&mut Entry]) -> Result<()> {
    if entries.is_empty() {
        // There may be no repository to ask.
        return Ok(());
    }
    let names = entries.iter().flat_map(|e| [&e.before, &e.after]);
    let names: String = names.map(|tree| format!("{tree}\n")).collect();
    let args = ["cat-file", "--batch-check"];
    let found = git_with(root, &args, &alone(), names.into_bytes()).await?;
    let found: Vec<bool> = found.lines().map(|l| !l.ends_with(" missing")).collect();
    for (entry, trees) in entries.iter_mut().zip(found.chunks(2)) {
        entry.gone = trees.contains(&false);
    }
    Ok(())
}

/// What a change did to the files, with at most `limit` bytes of its text.
pub async fn diff(root: &Path, change: &Entry, limit: usize) -> Result<Patch> {
    // Unlike `git diff` this looks at no file and no index.
    let how = ["diff-tree", "-r", "--no-renames", "--patch"];
    let trees = [&*change.before, &change.after];
    let args = [&PLAIN_NAMES[..], &how, &PATCH, &trees].concat();
    let mut seen = Reader::new(limit);
    git_pour(root, &args, &alone(), |bytes| seen.push(bytes)).await?;
    Ok(seen.done(Some(change.after.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace;
    use serde_json::json;
    use std::process::Command;

    #[tokio::test]
    async fn a_change_is_read_to_its_limit_however_large_it_is() {
        let dir = std::env::temp_dir().join(format!("oms-past-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tree = || {
            let script = "git init -q; git add -A; git write-tree";
            let mut sh = Command::new("sh");
            let out = sh.args(["-ec", script]).current_dir(&dir).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let mut change: Entry = serde_json::from_value(json!({"id": "c1", "at": 1,
            "session": null, "label": "", "kind": "turn", "of": null, "before": tree(),
            "after": "", "files": [], "total": 0, "left_out": []}))
        .unwrap();
        // One line that is too long for a helper's output, and more in all than that may have.
        fs::write(dir.join("a"), "small\n").unwrap();
        fs::write(dir.join("b"), "x".repeat(5 << 20)).unwrap();
        let line = "y".repeat(99) + "\n";
        fs::write(dir.join("c"), line.repeat(180_000)).unwrap();
        fs::write(dir.join("d"), line.repeat(180_000)).unwrap();
        change.after = tree();
        let read = async |limit| diff(&dir, &change, limit).await.unwrap();
        let whole = read(usize::MAX).await;
        let few = read(6 << 20).await;
        let none = read(64 << 10).await;
        fs::remove_dir_all(&dir).unwrap();
        let counts = |patch: &Patch| -> Vec<_> {
            let of = |f: &workspace::Changed| (f.path.clone(), f.added, f.deleted);
            patch.files.iter().map(of).collect()
        };
        let made = |name: &str, lines| (name.to_string(), Some(lines), Some(0));
        let all = [
            made("a", 1),
            made("b", 1),
            made("c", 180_000),
            made("d", 180_000),
        ];
        for patch in [&whole, &few, &none] {
            assert_eq!(counts(patch), all);
            assert_eq!(patch.text.len() as u64 + patch.cut, whole.text.len() as u64);
            assert!(whole.text.starts_with(&patch.text) && patch.text.ends_with('\n'));
        }
        assert_eq!(whole.cut, 0);
        assert!(few.text.contains("+yyy") && few.text.len() > (6 << 20) - 200);
        assert!(none.text.contains("+small\n") && !none.text.contains("+x"));
    }
}
