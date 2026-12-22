//! A search in a log of the user's own project, where its program wrote it. The user
//! names the one file that is read; nothing is ever written to it.
use super::{CHUNK_SIZE, Match, SCAN_CAP, search_with_bounds};
use crate::{
    projects,
    store::Part,
    types::{Failure, FailureKind, Result},
};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use serde::Serialize;
use std::{
    fs,
    hash::{DefaultHasher, Hasher},
    io::ErrorKind,
    os::unix::fs::{FileExt, MetadataExt},
    path::{Component, Path},
};

#[cfg(test)]
mod tests;

/// Words that the names of logs have, and those of keys and settings lack.
const WORDS: [&str; 9] = [
    "log", "logs", "out", "output", "err", "error", "errors", "stdout", "stderr",
];

#[derive(Debug, Serialize)]
pub struct LogPage {
    /// Bytes of the log when this page was read.
    pub size: u64,
    /// Where the part that was searched begins and ends.
    pub from: u64,
    pub to: u64,
    /// Whether the log has more than that part, so that no match here is not yet none.
    pub partial: bool,
    pub matches: Vec<Match>,
    /// Goes on at `to` with the same query, as long as the log was only added to; none at
    /// its end.
    pub next: Option<String>,
}

/// One page of a log that is named by its path from the top of the project, or of the
/// linked worktree, that holds `cwd`.
pub fn search_project_log(
    cwd: &Path,
    log: &Path,
    query: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<LogPage> {
    // Use the same redaction as a managed run without opening or creating the run store.
    crate::config::Config::load(&crate::config::Paths::from_env()?)?.hide_account_keys();
    let (main, linked) = projects::place(&cwd.canonicalize()?);
    let user = rustix::process::geteuid().as_raw();
    let file = open(&linked.unwrap_or(main), log, user)?;
    let size = file.metadata()?.len();
    page(&file, size, query, cursor, limit, SCAN_CAP)
}

/// Opens a regular file of `user` below `root`, under no hidden name. Each name is
/// looked up in the folder opened before it and never through a link, so nothing that
/// takes its place meanwhile leads out of the project.
fn open(root: &Path, log: &Path, user: u32) -> Result<fs::File> {
    let refused = |why: &str| Failure::invalid(format!("{log:?}: {why}"));
    let failed = |e: rustix::io::Errno| {
        let e = std::io::Error::from(e);
        let kind = match e.kind() {
            ErrorKind::PermissionDenied => FailureKind::PermissionDenied,
            _ => FailureKind::InvalidRequest,
        };
        Failure::new(kind, format!("{log:?} in {root:?}: {e}"))
    };
    let mut names = Vec::new();
    for part in log.components() {
        match part {
            Component::Normal(name) => names.push(name),
            Component::CurDir => {}
            _ => {
                return Err(refused(
                    "give its path from the project's top, without `..`",
                ));
            }
        }
    }
    let hidden = |name: &&std::ffi::OsStr| name.as_encoded_bytes().starts_with(b".");
    if names.iter().any(hidden) {
        let why = "hidden names are not read, as Git's data and private settings have them";
        return Err(refused(why));
    }
    let last = names.last().map(|name| name.to_string_lossy());
    let last = last.unwrap_or_default().to_lowercase();
    let mut words = last.split(|c: char| !c.is_ascii_alphanumeric());
    if !words.any(|word| WORDS.contains(&word)) {
        let known = WORDS.join(", ");
        let why = format!("only a log is read, whose name has one of the words {known}");
        return Err(refused(&why));
    }

    if crate::workspace::is_private(&last) {
        return Err(refused("the name suggests a private file"));
    }
    let file =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let folder = file | OFlags::DIRECTORY;
    let mut at = rustix::fs::open(root, folder, Mode::empty()).map_err(failed)?;
    for (left, name) in (0..names.len()).rev().zip(names) {
        let (kind, flags, what) = match left {
            0 => (FileType::RegularFile, file, "regular file"),
            _ => (FileType::Directory, folder, "folder"),
        };
        // Before it is opened: that alone would let go a writer that waits at a pipe.
        let found = rustix::fs::statat(&at, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failed)?;
        let found = FileType::from_raw_mode(found.st_mode);
        if found == FileType::Symlink {
            return Err(refused(&format!(
                "{name:?} is a link, and none is followed"
            )));
        }
        if found != kind {
            return Err(refused(&format!("{name:?} is no {what}")));
        }
        at = rustix::fs::openat(&at, name, flags, Mode::empty()).map_err(failed)?;
    }
    let file = fs::File::from(at);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(refused("it is no regular file"));
    }
    if meta.uid() != user {
        let why = format!("{log:?}: it belongs to another user");
        return Err(Failure::new(FailureKind::PermissionDenied, why));
    }
    if meta.nlink() > 1 {
        return Err(refused(
            "it has a second name, a hard link, that may be a private one",
        ));
    }
    Ok(file)
}

/// `size` is the log's when it was opened: what comes after is for a later page.
fn page(
    file: &fs::File,
    size: u64,
    query: &str,
    cursor: Option<&str>,
    limit: usize,
    cap: u64,
) -> Result<LogPage> {
    let from = cursor.map_or(Ok(0), |cursor| resume(file, query, cursor))?;
    let before = mark(file, size)?;
    let part = Part {
        at: 0,
        skip: 0,
        size,
        file: file.try_clone()?,
    };
    let found = search_with_bounds(vec![part], query, from, limit, cap, CHUNK_SIZE, true);
    // Asked first, since a log that was cut short has failed that read too.
    let after = mark(file, size)?;
    let Some(mark) = after.filter(|_| after == before) else {
        return Err(again(
            "the log was truncated or rewritten during the search",
        ));
    };
    let found = found?;
    let to = found.next.unwrap_or(size);
    Ok(LogPage {
        size,
        from,
        to,
        partial: from > 0 || to < size,
        matches: found.matches,
        next: found
            .next
            .map(|offset| write_cursor(offset, size, mark, query)),
    })
}

fn again(why: &str) -> Failure {
    Failure::invalid(format!(
        "{why}; search it again from the start, without a cursor"
    ))
}

/// What stays the same in a log that is only added to: where it is kept, and both ends
/// of its first `size` bytes. None if it has fewer by now.
fn mark(file: &fs::File, size: u64) -> Result<Option<u64>> {
    let meta = file.metadata()?;
    if meta.len() < size {
        return Ok(None);
    }
    let mut hash = DefaultHasher::new();
    hash.write_u64(meta.dev());
    hash.write_u64(meta.ino());
    let mut bytes = [0; 4096];
    let bytes = &mut bytes[..size.min(4096) as usize];
    for at in [0, size - bytes.len() as u64] {
        file.read_exact_at(bytes, at)?;
        hash.write(bytes);
    }
    Ok(Some(hash.finish()))
}

/// The query is only part of the check, so that the cursor does not show it.
fn write_cursor(offset: u64, size: u64, mark: u64, query: &str) -> String {
    let mut hash = DefaultHasher::new();
    for number in [offset, size, mark] {
        hash.write_u64(number);
    }
    hash.write(query.as_bytes());
    format!("{offset}-{size}-{:016x}", hash.finish())
}

/// Where a cursor goes on, if the log is still the one it was given out for, and so is
/// the query: what another one matches before that place would be missed.
fn resume(file: &fs::File, query: &str, cursor: &str) -> Result<u64> {
    let mut numbers = cursor.split('-').map_while(|n| n.parse().ok());
    let (Some(offset), Some(size)) = (numbers.next(), numbers.next()) else {
        return Err(Failure::invalid("this is no cursor of an earlier page"));
    };
    match mark(file, size)? {
        // Written anew it is the same, or a digit was lost in copying it.
        Some(mark) if write_cursor(offset, size, mark, query) == cursor => Ok(offset),
        Some(_) => Err(again(
            "the cursor is not of this exact query on this log, \
             or the log was replaced or rewritten since that page",
        )),
        None => Err(again(
            "the log is shorter than at that page, so it was truncated or replaced",
        )),
    }
}
