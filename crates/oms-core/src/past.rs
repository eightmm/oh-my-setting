//! What turns and patches changed in a repository, for somebody who only looks.
//! [`crate::history`] ends what was kept long enough as it lists, and writes to show; here
//! nothing is written, neither to the state of OMS nor to Git.
use crate::{
    history::Entry,
    patches::Patch,
    store::Store,
    types::Result,
    workspace::{self, PATCH, PLAIN_NAMES, git, git_with},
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

/// Git would ask the server of a partial clone for what it lacks.
const ALONE: [(&str, &str); 1] = [("GIT_NO_LAZY_FETCH", "1")];

/// Notes which of them Git has cleaned up, as the repository at `root` has it.
pub async fn look_up(root: &Path, entries: &mut [&mut Entry]) -> Result<()> {
    let names = entries.iter().flat_map(|e| [&e.before, &e.after]);
    let names: String = names.map(|tree| format!("{tree}\n")).collect();
    let env = ALONE.map(|(name, value)| (name, Path::new(value)));
    let args = ["cat-file", "--batch-check"];
    let found = git_with(root, &args, &env, names.into_bytes()).await?;
    let found: Vec<bool> = found.lines().map(|l| !l.ends_with(" missing")).collect();
    for (entry, trees) in entries.iter_mut().zip(found.chunks(2)) {
        entry.gone = trees.contains(&false);
    }
    Ok(())
}

/// What a change did to the files, with at most `limit` bytes of its text.
pub async fn diff(root: &Path, change: &Entry, limit: usize) -> Result<Patch> {
    let env = ALONE.map(|(name, value)| (name, Path::new(value)));
    // Unlike `git diff` this looks at no file and no index. The counts come first, then an
    // empty line, which no name can hold.
    let how = ["diff-tree", "-r", "--no-renames", "--numstat", "--patch"];
    let trees = [&*change.before, &change.after];
    let args = [&PLAIN_NAMES[..], &how, &PATCH, &trees].concat();
    let out = git(root, &args, &env).await?;
    let (counts, text) = out.split_once("\n\n").unwrap_or((&out, ""));
    let mut end = text.len();
    if end > limit {
        let line = text.as_bytes()[..limit].iter().rposition(|b| *b == b'\n');
        end = line.map_or(0, |at| at + 1);
    }
    let cut = (text.len() - end) as u64;
    let files = workspace::numstat(counts).collect();
    let tree = Some(change.after.clone());
    Ok(Patch::of(files, text[..end].into(), cut, tree))
}
