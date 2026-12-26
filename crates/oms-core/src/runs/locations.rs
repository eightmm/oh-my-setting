//! A small index of locations cited during this request. Only the path and
//! line number are reusable. A worker cannot put instructions in this index.
use super::{Call, Manager, lock};
use crate::types::{Action, Mode, RunRecord, RunStatus, Verdict};
use crate::workspace;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};
use std::time::{Duration, SystemTime};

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

fn version(cwd: &Path, place: &str) -> Option<Version> {
    let (file, line) = place.rsplit_once(':')?;
    if place.len() > 256 || line.parse::<u32>().ok()? == 0 || workspace::is_private(file) {
        return None;
    }
    let mut path = cwd.to_path_buf();
    let mut metadata = None;
    for part in Path::new(file).components() {
        let Component::Normal(name) = part else {
            return None;
        };
        if name == ".git" {
            return None;
        }
        path.push(name);
        let stat = path.symlink_metadata().ok()?;
        if stat.is_symlink() {
            return None;
        }
        metadata = Some(stat);
    }
    let m = metadata?;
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

impl Manager {
    pub(super) fn remember_locations(&self, run: &RunRecord, began: SystemTime) {
        let (Some(request), Some(session)) = (&run.request_root, &run.session) else {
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
        let cwd = Path::new(&run.cwd);
        let locations = run
            .evidence
            .iter()
            .take(8)
            .filter_map(|place| {
                // Exclude files changed during the investigation itself.
                let v = version(cwd, place)?;
                (v.changed <= began).then(|| (place.clone(), v))
            })
            .collect::<Vec<_>>();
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
    pub(super) fn relevant_locations(&self, call: &Call<'_>) -> Option<String> {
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
            .take(4)
            .cloned()
            .collect();
        if surveys.is_empty() {
            return None;
        }
        let mut cited = Vec::new();
        let cwd = Path::new(&req.cwd);
        let words = |c: char| !c.is_alphanumeric() && !"_./+-".contains(c);
        let wanted = req
            .task
            .split(words)
            .filter(|w| w.contains('.'))
            .take(64)
            .collect::<Vec<_>>();
        for survey in surveys {
            let matching = survey
                .locations
                .iter()
                .filter_map(|(place, stamp)| {
                    let (file, _) = place.rsplit_once(':')?;
                    (wanted.contains(&file) && version(cwd, place).as_ref() == Some(stamp))
                        .then_some(place)
                })
                .collect::<Vec<_>>();
            if matching.is_empty() {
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
            for place in matching {
                if !cited.contains(place) {
                    cited.push(place.clone());
                    if cited.len() == 6 {
                        break;
                    }
                }
            }
            if cited.len() == 6 {
                break;
            }
        }
        if cited.is_empty() {
            return None;
        }
        let names = cited.join(", ");
        Some(format!(
            "\n\nEarlier accepted reports cited these unchanged locations: {names}. \
             Start there if useful. Recheck before editing."
        ))
    }
}
