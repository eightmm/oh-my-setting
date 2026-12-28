//! A small index of locations cited during this request. Only the path and
//! line number are reusable. A worker cannot put instructions in this index.
use super::{Call, Manager, lock};
use crate::types::{Action, Mode, RunRecord, RunStatus, Verdict};
use crate::workspace;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

const MAX_CITATIONS: usize = 8;

#[derive(Clone)]
pub(super) struct Survey {
    run: String,
    request: String,
    cwd: String,
    session: String,
    locations: Vec<(String, Version)>,
}

#[derive(Clone, PartialEq)]
struct Version {
    device: u64,
    inode: u64,
    changed: SystemTime,
}

// Reject aliases before checking private names: e.g. .docker/./config.json.
fn ordinary(file: &str) -> bool {
    file.split('/')
        .all(|part| !matches!(part, "" | "." | ".." | ".git"))
        && !workspace::is_private(file)
}

fn version(cwd: &Path, place: &str) -> Option<Version> {
    let (file, line) = place.rsplit_once(':')?;
    if place.len() > 256 || line.parse::<u32>().ok()? == 0 || !ordinary(file) {
        return None;
    }
    let mut path = cwd.to_path_buf();
    let mut metadata = None;
    for name in file.split('/') {
        path.push(name);
        let stat = path.symlink_metadata().ok()?;
        if stat.is_symlink() {
            return None;
        }
        metadata = Some(stat);
    }
    stamp(&metadata?)
}

fn stamp(m: &std::fs::Metadata) -> Option<Version> {
    let changed = SystemTime::UNIX_EPOCH.checked_add(Duration::new(
        m.ctime().try_into().ok()?,
        m.ctime_nsec().try_into().ok()?,
    ))?;
    m.is_file().then_some(Version {
        device: m.dev(),
        inode: m.ino(),
        changed,
    })
}

// A Git copy may omit ignored files or convert their contents. Check each
// candidate file once. Retain only the line count, never the contents.
fn checked_lines(cwd: &Path, worker: &Path, file: &str, source: &Version) -> Option<usize> {
    use rustix::fs::{Mode, OFlags, open, openat};
    const MAX: u64 = 64 << 10;
    let bytes = |dir: &Path, original: Option<&Version>| {
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        let mut fd = open(dir, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
        for part in file.split('/') {
            fd = openat(&fd, part, flags, Mode::empty()).ok()?;
        }
        let f = std::fs::File::from(fd);
        let meta = f.metadata().ok()?;
        let expected = stamp(&meta)?;
        // In place, a prefix proves the existence of early lines. For
        // a separate copy, compare both files in full or omit the hint.
        if original.is_some_and(|v| v != &expected) || (worker != cwd && meta.len() > MAX) {
            return None;
        }
        let len = meta.len().min(MAX);
        let mut data = Vec::with_capacity(len as usize);
        (&f).take(len).read_to_end(&mut data).ok()?;
        (data.len() as u64 == len && stamp(&f.metadata().ok()?)? == expected).then_some(data)
    };
    let copy = if worker == cwd {
        None
    } else {
        Some(bytes(worker, None)?)
    };
    let data = bytes(cwd, Some(source))?;
    if copy.is_some_and(|other| other != data) || data.contains(&0) {
        return None;
    }
    Some(std::str::from_utf8(&data).ok()?.lines().count())
}

// Explicit code references only. Never propagate text from an earlier
// opinion or ask a language server to index the project for a small edit.
fn symbols(task: &str) -> Vec<&str> {
    static CODE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"`([A-Za-z_]\w{1,79})`|\b([A-Za-z_]\w{1,79})\(").expect("static pattern")
    });
    CODE.captures_iter(task)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)).map(|s| s.as_str()))
        .take(8)
        .collect()
}

fn mentions(line: &str, names: &[&str]) -> bool {
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| names.contains(&word))
}

/// Point to changed definitions, callers and tests in the diff already
/// attached for review. Use new-side line numbers only. If Git omits a
/// name or quotes it, leave that file to the normal review.
pub(super) fn changed_references(task: &str, diff: &str) -> Option<String> {
    if !task.contains(['`', '('])
        || diff
            .lines()
            .filter(|line| line.starts_with("diff --git "))
            .nth(1)
            .is_none()
    {
        return None;
    }
    let names = symbols(task);
    if names.is_empty() {
        return None;
    }
    let mut found = Vec::new();
    for file in diff
        .split("\ndiff --git ")
        .skip(usize::from(!diff.starts_with("diff --git ")))
    {
        let mut lines = file.lines();
        let Some(path) = lines
            .by_ref()
            .take(10)
            // A symlink's target is not a source line. Both new-file and
            // index headers carry the mode before the new-side path.
            .take_while(|s| !s.ends_with(" 120000"))
            .find_map(|s| s.strip_prefix("+++ b/"))
        else {
            continue;
        };
        if path.len() > 128
            || !ordinary(path)
            || !path
                .chars()
                .all(|c| c.is_alphanumeric() || "_./+-".contains(c))
        {
            continue;
        }
        let mut number = None;
        for line in lines {
            if line.starts_with("@@ ") {
                number = line
                    .split_whitespace()
                    .nth(2)
                    .and_then(|n| n.strip_prefix('+')?.split(',').next()?.parse::<u32>().ok());
            } else if let Some(n) = number
                && line.starts_with(['+', ' '])
            {
                if line.starts_with('+') && mentions(line, &names) {
                    found.push(format!("{path}:{n}"));
                    break;
                }
                number = n.checked_add(1);
            }
        }
        if found.len() == 6 {
            break;
        }
    }
    (found.len() >= 2).then(|| found.join(", "))
}

impl Manager {
    /// The report is untrusted. Validate the same path once for both the
    /// displayed evidence and the narrower set available to later workers.
    pub(super) fn report_locations(
        &self,
        run: &mut RunRecord,
        text: &str,
        began: Option<SystemTime>,
    ) {
        let cwd = Path::new(&run.cwd);
        let mut checked = Vec::new();
        for m in super::PLACE.find_iter(text).take(128) {
            let raw = m.as_str();
            let place = raw.trim_start_matches("./");
            // Normalize the display, not the worker prompt. The citation
            // pilot found no search savings from forwarding more aliases.
            if let Some((_, _, canonical)) = checked.iter_mut().find(|(p, _, _)| *p == place) {
                *canonical |= raw == place;
            } else if let Some(v) = version(cwd, place) {
                checked.push((place, v, raw == place));
                if checked.len() == 20 {
                    break;
                }
            }
        }
        run.evidence = checked.iter().map(|(p, _, _)| (*p).to_owned()).collect();
        let (Some(request), Some(session), Some(began)) = (&run.request_root, &run.session, began)
        else {
            return;
        };
        if session.is_empty()
            || session.len() > 256
            || run.cwd.len() > 4096
            || run.mode != Mode::ReadOnly
            || !matches!(run.action, Action::Ask | Action::Review)
        {
            return;
        }
        let locations: Vec<_> = checked
            .into_iter()
            .filter(|(_, v, canonical)| *canonical && v.changed <= began)
            .take(MAX_CITATIONS)
            .map(|(p, v, _)| (p.to_owned(), v))
            .collect();
        if locations.is_empty() {
            return;
        }
        let mut index = lock(&self.locations);
        if index.len() >= 32 {
            index.pop_front();
        }
        index.push_back(Survey {
            run: run.id.clone(),
            request: request.clone(),
            cwd: run.cwd.clone(),
            session: session.clone(),
            locations,
        });
    }

    // Keep independent opinions, reviews, verifications, group members and
    // follow-ups with their own context free of prior conclusions.
    pub(super) async fn relevant_locations(
        &self,
        call: &Call<'_>,
        worker: &Path,
    ) -> Option<Vec<String>> {
        let req = call.req;
        let root = req.request_root.as_ref()?;
        let session = req.session.as_ref()?;
        if req.action != Action::Delegate
            || req.continue_run.is_some()
            || lock(&self.live).get(call.id)?.run.group.is_some()
        {
            return None;
        }
        let surveys: Vec<_> = lock(&self.locations)
            .iter()
            .rev()
            .filter(|s| &s.request == root && &s.session == session && s.cwd == req.cwd)
            .take(8)
            .cloned()
            .collect();
        if surveys.is_empty() {
            return None;
        }
        let mut cited = Vec::new();
        let mut files = std::collections::HashMap::new();
        let cwd = Path::new(&req.cwd);
        let words = |c: char| !c.is_alphanumeric() && !"_./+-".contains(c);
        let wanted = req
            .task
            .split(words)
            // The citation grammar ends at an extension. Accept a sentence
            // period or a current-directory prefix, never suffix-match paths.
            .map(|w| w.strip_prefix("./").unwrap_or(w).trim_end_matches('.'))
            .filter(|w| w.contains('.'))
            .take(64)
            .collect::<Vec<_>>();
        let names = symbols(&req.task);
        if wanted.is_empty() && names.is_empty() {
            return None;
        }
        // A location supplied by the caller needs neither a second copy nor
        // an endorsement. Compare entire citations, not path/line prefixes.
        let supplied: Vec<_> = super::PLACE
            .find_iter(&req.task)
            .take(128)
            .map(|m| m.as_str().trim_start_matches("./"))
            .collect();
        for mut survey in surveys {
            survey
                .locations
                .retain(|(p, _)| !supplied.contains(&p.as_str()) && !cited.contains(p));
            let by_path = |place: &str| {
                place
                    .rsplit_once(':')
                    .is_some_and(|(file, _)| wanted.contains(&file))
            };
            if survey.locations.is_empty()
                || names.is_empty() && !survey.locations.iter().any(|(place, _)| by_path(place))
            {
                continue;
            }
            // This decision may have changed in another session.
            let Ok(run) = self.get(&survey.run) else {
                continue;
            };
            if run.status != RunStatus::Succeeded
                || run.verdict != Some(Verdict::Accepted)
                || (run.local_only && !call.choice.model.on_this_host())
            {
                continue;
            }
            // Scan an accepted report once, not once per citation. Check
            // metadata only for relevant locations we haven't already kept.
            let mut linked = [false; MAX_CITATIONS];
            if !names.is_empty() {
                for line in run.summary.lines().filter(|line| mentions(line, &names)) {
                    for m in super::PLACE.find_iter(line) {
                        if let Some(i) = survey.locations.iter().position(|(s, _)| s == m.as_str())
                        {
                            linked[i] = true;
                        }
                    }
                }
            }
            for ((place, stamp), by_symbol) in survey.locations.iter().zip(linked) {
                if (by_path(place) || by_symbol) && version(cwd, place).as_ref() == Some(stamp) {
                    let (name, _) = place.rsplit_once(':')?;
                    if files.len() == 6 && !files.contains_key(name) {
                        continue;
                    }
                    let (seen, _) = files
                        .entry(name.to_owned())
                        .or_insert_with(|| (stamp.clone(), None));
                    if seen != stamp {
                        return None; // changed between two checks of the same file
                    }
                    cited.push(place.clone());
                    if cited.len() == MAX_CITATIONS {
                        break;
                    }
                }
            }
            if cited.len() == MAX_CITATIONS {
                break;
            }
        }
        if cited.is_empty() {
            return None;
        }
        let (cwd, worker) = (cwd.to_owned(), worker.to_owned());
        crate::blocking(move || {
            for (file, (stamp, count)) in &mut files {
                *count = checked_lines(&cwd, &worker, file, stamp);
            }
            cited.retain(|place| {
                let Some((file, line)) = place.rsplit_once(':') else {
                    return false;
                };
                let Some((_, Some(count))) = files.get(file) else {
                    return false;
                };
                line.parse::<usize>().is_ok_and(|n| n <= *count)
            });
            cited.truncate(6);
            Ok((!cited.is_empty()).then_some(cited))
        })
        .await
        .ok()?
    }
}
