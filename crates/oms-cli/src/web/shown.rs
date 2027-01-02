//! Pictures and PDFs for a page: those of a project that a text names, and those that a
//! conversation holds or is to get. A page says no path. It asks by the name that a file was given
//! here when the text was shown, and a file outside the project is given none.
//!
//! An answer may also link a text report directly in the project's artifacts directory.
//! Reading it requires terminal access.
use super::{
    Server, act,
    api::{self, Query, reading},
    files, hex,
    http::{self, Out, Refusal, Reply, told},
    login::{Door, Known},
    picture::{self, Kind},
    random,
};
use hyper::{
    HeaderMap, Request, Response, StatusCode,
    body::Incoming,
    header::{self, HeaderValue},
};
use oms_core::{store::write_atomic, types::Failure, workspace};
use rustix::fs::{self as at, Mode, OFlags};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File, Metadata},
    io::{Cursor, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

/// Files of one text that are looked for, and given.
const LOOKED: usize = 100;
const GIVEN: usize = 12;
/// Files that have a name here at once; the oldest lose theirs.
const NAMES: usize = 4096;
/// Pictures and PDFs that are read at once, and how long one waits for its turn.
const PLACES: usize = 4;
const TURN: Duration = Duration::from_secs(15);
const KINDS: [&str; 5] = [".pdf", ".png", ".jpg", ".jpeg", ".webp"];
/// Bytes of a picture for a conversation: Pi makes a larger one smaller, and changes the words
/// that it came with. And how many are kept for how long: one that was not
/// delivered may be sent again.
pub const PICTURE: usize = 3 * 1024 * 1024;
const PICTURES: usize = 200;
const DAYS: Duration = Duration::from_secs(7 * 24 * 3600);
/// Bytes of another file for a conversation, and how many are kept, for as long.
const ATTACHMENT: usize = 8 * 1024 * 1024;
const ATTACHMENTS: usize = 64;
/// Where the reports are that an answer may link, the bytes of one, and of a name of one.
const REPORTS: &str = "artifacts";
const REPORT: u64 = 2 * 1024 * 1024;
const DOWNLOAD: u64 = 32 * 1024 * 1024;
const REPORT_NAME: usize = 200;

pub struct Shown {
    names: Mutex<Names>,
    /// For those that are read at once. A page asks for all of its pictures together, and each
    /// waits for its turn.
    places: Arc<Semaphore>,
    /// Pictures for conversations.
    dir: PathBuf,
    /// Other files have no download endpoint. Serialize eviction and creation.
    attached: PathBuf,
    saving: Mutex<()>,
    /// Apart from `names`: no other endpoint knows a report.
    reports: Mutex<Names>,
}

#[derive(Default)]
struct Names {
    by: HashMap<String, Place>,
    of: HashMap<Place, String>,
    old: VecDeque<String>,
}

/// A project, and a file by its place in it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Place {
    root: PathBuf,
    path: PathBuf,
}

impl Names {
    fn give(&mut self, place: Place) -> Option<String> {
        if let Some(name) = self.of.get(&place) {
            return Some(name.clone());
        }
        let name = hex(&random::<16>().ok()?);
        if self.old.len() >= NAMES
            && let Some(old) = self.old.pop_front()
            && let Some(place) = self.by.remove(&old)
        {
            self.of.remove(&place);
        }
        self.old.push_back(name.clone());
        self.of.insert(place.clone(), name.clone());
        self.by.insert(name.clone(), place);
        Some(name)
    }
}

/// The kind of a report by its name, if that is a plain one: nothing hidden, no directory,
/// nothing that is encoded or may be private.
fn report_kind(name: &str) -> Option<&'static str> {
    let sign = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    let (stem, kind) = name.rsplit_once('.')?;
    let kind = match kind {
        s if s.eq_ignore_ascii_case("pdb") || s.eq_ignore_ascii_case("ent") => "pdb",
        s if s.eq_ignore_ascii_case("cif") || s.eq_ignore_ascii_case("mmcif") => "cif",
        "md" | "txt" | "tsv" | "json" | "jsonl" | "toml" | "yaml" | "yml" | "py" | "rs" | "ts"
        | "css" | "sql" | "c" | "cpp" | "cu" => "text",
        "zip" | "npz" | "xlsx" | "docx" | "pptx" => "archive",
        _ => ["html", "csv", "xyz", "mol", "sdf", "js"]
            .into_iter()
            .find(|k| *k == kind)?,
    };
    (!stem.is_empty()
        && name.len() <= REPORT_NAME
        && !name.starts_with('.')
        && name.chars().all(sign)
        && !workspace::is_private(name)
        && !workspace::is_private(stem))
    .then_some(kind)
}

/// The names of the reports that a text links, once each.
fn links(text: &str) -> Vec<(&str, &'static str)> {
    let mut all: Vec<(&str, &str)> = Vec::new();
    for (at, prefix) in text.match_indices("artifacts/") {
        let before = &text[..at];
        let after = &text[at + prefix.len()..];
        let name = if before.ends_with("](") {
            let Some(end) = after.bytes().take(REPORT_NAME + 1).position(|b| b == b')') else {
                continue;
            };
            &after[..end]
        } else {
            if before
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace() && !"`'\"([*".contains(c))
            {
                continue;
            }
            let stop = |c: char| c.is_whitespace() || "`'\")],;*".contains(c);
            let len = after
                .char_indices()
                .take(REPORT_NAME + 2)
                .find(|(_, c)| stop(*c))
                .map_or(after.len(), |(i, _)| i);
            if len > REPORT_NAME + 1 {
                continue;
            }
            let word = after[..len].strip_suffix('.').unwrap_or(&after[..len]);
            // A Korean particle follows the name without a space.
            let end = word.rfind('.').and_then(|dot| {
                let particle = word[dot..].find(|c: char| !c.is_ascii())?;
                Some(dot + particle)
            });
            &word[..end.unwrap_or(word.len())]
        };
        let Some(kind) = report_kind(name) else {
            continue;
        };
        if !all.iter().any(|(had, _)| *had == name) {
            all.push((name, kind));
        }
        if all.len() == GIVEN {
            break;
        }
    }
    for (at, prefix) in text.match_indices("](docs/") {
        if all.len() == GIVEN {
            break;
        }
        let rest = &text[at + prefix.len()..];
        let Some(end) = rest
            .bytes()
            .take(2 * REPORT_NAME + 1)
            .position(|b| b == b')')
        else {
            continue;
        };
        let href = &rest[..end];
        let name = href.split_once('#').map_or(href, |(path, _)| path);
        if name.ends_with(".md")
            && report_kind(name).is_some()
            && !all.contains(&(name, "markdown"))
        {
            all.push((name, "markdown"));
        }
    }
    all
}

/// The text of a report. No link is followed anywhere on the way to it, and it must be a file of
/// this user that has no other name. It is given whole or not at all.
fn report_bytes(place: &Place, download: bool) -> Result<Vec<u8>, Refusal> {
    let limit = if download { DOWNLOAD } else { REPORT };
    let gone = || Refusal::missing("this report cannot be shown");
    let large = || {
        let why = if download {
            "the download is larger than 32 MiB"
        } else {
            "above 2 MiB; use Download instead"
        };
        Refusal::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", why)
    };
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let dir = flags | OFlags::DIRECTORY;
    let mut fd = at::open("/", dir, Mode::empty()).map_err(|_| gone())?;
    for part in place.root.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(part) => {
                fd = at::openat(&fd, part, dir, Mode::empty()).map_err(|_| gone())?;
            }
            _ => return Err(gone()),
        }
    }
    let fd = at::openat(&fd, &place.path, flags, Mode::empty()).map_err(|_| gone())?;
    let mut file = File::from(fd);
    let meta = file.metadata().map_err(|_| gone())?;
    let me = rustix::process::getuid().as_raw();
    if !meta.is_file() || meta.uid() != me || meta.nlink() != 1 {
        return Err(gone());
    }
    if meta.len() > limit {
        return Err(large());
    }
    let mut bytes = Vec::new();
    let read = (&mut file).take(limit + 1).read_to_end(&mut bytes);
    read.map_err(|_| gone())?;
    let now = file.metadata().map_err(|_| gone())?;
    let of = |m: &Metadata| {
        (
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    if of(&now) != of(&meta) || bytes.len() as u64 != meta.len() {
        return Err(Refusal::busy("the report is being written; try again"));
    }
    Ok(bytes)
}

fn report_text(bytes: Vec<u8>) -> Result<String, Refusal> {
    let text =
        String::from_utf8(bytes).map_err(|_| Refusal::bad("the report is not UTF-8 text"))?;
    if text.contains('\0') || oms_core::scrub::redact(&text) != text {
        return Err(Refusal::bad(
            "this report may contain private or binary data",
        ));
    }
    Ok(text)
}

/// What in a text may be the name of such a file, once each. With a quote or a bracket around it
/// a name can have spaces.
fn names(text: &str) -> Vec<&str> {
    let small = text.to_ascii_lowercase();
    let mut all = Vec::new();
    for (at, _) in small.match_indices('.') {
        let Some(kind) = KINDS.iter().find(|k| small[at..].starts_with(**k)) else {
            continue;
        };
        let end = at + kind.len();
        let mut next = text[end..].chars();
        let after = next.next();
        let more = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '/');
        if after.is_some_and(more) || (after == Some('.') && next.next().is_some_and(more)) {
            continue;
        }
        let line = &text[text[..at].rfind('\n').map_or(0, |n| n + 1)..end];
        let open = match after {
            Some(')') => Some('('),
            Some(c @ ('`' | '"' | '\'')) => Some(c),
            _ => None,
        };
        let quoted = open.and_then(|c| line.rfind(c).map(|n| &line[n + 1..]));
        let ends = |c: char| c.is_whitespace() || "`\"'()[]<>|=,;:*".contains(c);
        let word = line.rfind(ends).map_or(line, |n| {
            &line[n + line[n..].chars().next().map_or(1, char::len_utf8)..]
        });
        for name in quoted.into_iter().chain([word]) {
            if name.len() > kind.len() && !all.contains(&name) {
                all.push(name);
            }
        }
        if all.len() >= LOOKED {
            break;
        }
    }
    all
}

/// Where a file of the project is below its root, wherever links lead, if it may hold no secret.
fn inside(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    let path = path.strip_prefix(root).ok()?;
    (!workspace::is_private(path.to_str()?)).then(|| path.into())
}

/// Opens it there. By then something else may stand at that place: no link is followed, and
/// nothing but a regular file is opened.
fn open(place: &Place) -> Option<(File, Metadata)> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let mut fd = at::open(&place.root, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    for part in &place.path {
        fd = at::openat(&fd, part, flags, Mode::empty()).ok()?;
    }
    let file = File::from(fd);
    let meta = file.metadata().ok()?;
    meta.is_file().then_some((file, meta))
}

fn kind(file: &mut File) -> std::io::Result<Option<Kind>> {
    let size = file.metadata()?.len();
    picture::kind(file, size)
}

impl Shown {
    pub fn new(dir: &Path) -> Self {
        let shown = Self {
            names: Mutex::default(),
            places: Arc::new(Semaphore::new(PLACES)),
            dir: dir.join("pictures"),
            attached: dir.join("attachments"),
            saving: Mutex::new(()),
            reports: Mutex::default(),
        };
        let _ = clear(&shown.dir, PICTURES, plain);
        let _ = clear(&shown.attached, ATTACHMENTS, attachment_name);
        shown
    }

    pub async fn turn(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        let place = timeout(TURN, self.places.clone().acquire_owned()).await;
        place.map_or_else(
            |_| Err(Refusal::busy("too many pictures are read already")),
            |p| p.map_err(http::no_place),
        )
    }

    fn name(&self, place: Place) -> Option<String> {
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        names.give(place)
    }

    /// The reports that an answer links, each with a name here. No file is looked at.
    pub fn linked(&self, text: &str, project: &Path) -> Vec<Value> {
        let linked = links(text);
        if !project.is_absolute() || linked.is_empty() {
            return Vec::new();
        }
        let mut reports = self.reports.lock().unwrap_or_else(|e| e.into_inner());
        linked
            .into_iter()
            .filter_map(|(name, kind)| {
                let folder = if kind == "markdown" { "docs" } else { REPORTS };
                let (root, path) = (project.join(folder), name.into());
                let id = reports.give(Place { root, path })?;
                Some(json!({"kind": kind, "id": id, "name": name}))
            })
            .collect()
    }

    /// The report that has this name here, as it is now.
    fn artifact(&self, id: &str) -> Result<(Place, &'static str), Refusal> {
        let place = {
            let reports = self.reports.lock().unwrap_or_else(|e| e.into_inner());
            reports.by.get(id).cloned()
        };
        let gone =
            || Refusal::missing("this report is not known here any more; load the page again");
        let place = place.ok_or_else(gone)?;
        let name = place.path.to_str().ok_or_else(gone)?;
        let kind = report_kind(name).ok_or_else(gone)?;
        let kind = if place.root.ends_with("docs") {
            "markdown"
        } else {
            kind
        };
        Ok((place, kind))
    }

    fn download(&self, id: &str) -> Result<(String, Vec<u8>), Refusal> {
        let (place, kind) = self.artifact(id)?;
        let bytes = report_bytes(&place, true)?;
        let bytes = if kind == "archive" {
            if !bytes.starts_with(b"PK\x03\x04") && !bytes.starts_with(b"PK\x05\x06") {
                return Err(Refusal::bad("not a ZIP-based file"));
            }
            bytes
        } else {
            report_text(bytes)?.into_bytes()
        };
        Ok((
            files::saved_as(&place.path.to_string_lossy(), picture::FILE),
            bytes,
        ))
    }

    fn report(&self, id: &str) -> Result<Value, Refusal> {
        let (place, kind) = self.artifact(id)?;
        if kind == "archive" {
            return Err(Refusal::bad("use Download for this file"));
        }
        let name = place.path.to_string_lossy();
        let text = report_text(report_bytes(&place, false)?)?;
        Ok(json!({"name": name, "kind": kind, "text": text}))
    }

    /// The pictures and PDFs of the project at `root` that a text from `dir` names. It reads the
    /// beginning of each, so not on the loop.
    pub fn named(&self, text: &str, dir: &Path, root: &Path) -> Vec<Value> {
        let Ok(root) = root.canonicalize() else {
            return Vec::new();
        };
        let mut all: Vec<(Place, Value)> = Vec::new();
        for name in names(text) {
            let found = [dir, &root].iter().find_map(|d| {
                let path = inside(&root, &d.join(name))?;
                let root = root.clone();
                let place = Place { root, path };
                open(&place).map(|opened| (place, opened))
            });
            let Some((place, (mut file, meta))) = found else {
                continue;
            };
            if all.iter().any(|(had, _)| *had == place) {
                continue;
            }
            let Ok(Some(kind)) = kind(&mut file) else {
                continue;
            };
            let Some(id) = self.name(place.clone()) else {
                break;
            };
            // Echo only an exact artifact reference already present in the message. The
            // browser matches it to a receipt; never expose the resolved path of a symlink.
            let link = name.strip_prefix("artifacts/").filter(|tail| {
                name.len() <= 1024
                    && tail
                        .split('/')
                        .all(|s| !s.is_empty() && !s.starts_with('.'))
                    && !tail.contains(['?', '#', '\\'])
            });
            let name = place.path.file_name().unwrap_or_default();
            let mut said = json!({
                "id": id,
                "name": name.to_string_lossy(),
                "size": meta.len(),
                "kind": kind.word(),
                // A browser keeps the picture of an address, and this may be made anew.
                "at": meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000,
            });
            if let Some(tail) = link {
                said["link"] = json!(format!("artifacts/{tail}"));
            }
            if link.is_some() || place.path.parent() == Some(Path::new(REPORTS)) {
                said["artifact"] = json!(true);
            }
            if let Kind::Picture { width, height, .. } = kind {
                (said["width"], said["height"]) = (width.into(), height.into());
            }
            all.push((place, said));
            if all.len() == GIVEN {
                break;
            }
        }
        all.into_iter().map(|(_, said)| said).collect()
    }

    /// Keeps a picture for a conversation, and gives its name there.
    fn keep(&self, bytes: &[u8]) -> Result<Value, Refusal> {
        let kind = picture::kind(&mut Cursor::new(bytes), bytes.len() as u64);
        let Some(Kind::Picture {
            mime,
            width,
            height,
        }) = kind.map_err(Failure::from)?
        else {
            let why = "this is no PNG, JPEG or WebP picture that can be shown";
            return Err(Refusal::bad(why));
        };
        let mut dir = fs::DirBuilder::new();
        let made = dir.recursive(true).mode(0o700).create(&self.dir);
        made.map_err(Failure::from)?;
        clear(&self.dir, PICTURES - 1, plain).map_err(Failure::from)?;
        let id = hex(&random::<16>().map_err(Refusal::from)?);
        let id = format!("{id}.{}", mime.trim_start_matches("image/"));
        write_atomic(&self.dir.join(&id), bytes).map_err(Refusal::from)?;
        Ok(json!({"id": id, "width": width, "height": height}))
    }

    fn read(&self, id: &str) -> Option<Vec<u8>> {
        plain(id).then(|| fs::read(self.dir.join(id)).ok())?
    }

    /// Whether this picture for a conversation is still here.
    pub fn holds(&self, id: &str) -> bool {
        self.dir.join(id).is_file()
    }

    /// Keeps another file for a conversation, and gives its name there.
    fn store(&self, bytes: &[u8]) -> Result<Value, Refusal> {
        let _guard = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let dir = &self.attached;
        if let Err(e) = fs::DirBuilder::new().mode(0o700).create(dir)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(Failure::from(e).into());
        }
        let failed = |e: rustix::io::Errno| Refusal::from(Failure::from(std::io::Error::from(e)));
        // Not through a link, and what is made goes into what was opened.
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = at::open(dir, flags, Mode::empty()).map_err(failed)?;
        if at::fstat(&fd).map_err(failed)?.st_mode & 0o077 != 0 {
            return Err(Refusal::bad("the attachments directory must be private"));
        }
        clear(dir, ATTACHMENTS - 1, attachment_name).map_err(Failure::from)?;
        let id = format!("{}.bin", hex(&random::<16>().map_err(Refusal::from)?));
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = at::openat(&fd, &id, flags, Mode::RUSR | Mode::WUSR).map_err(failed)?;
        let mut file = File::from(file);
        if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_data()) {
            let _ = at::unlinkat(&fd, &id, at::AtFlags::empty());
            return Err(Failure::from(e).into());
        }
        Ok(json!({"id": id}))
    }

    pub(super) fn picture_path(&self, id: &str) -> Option<String> {
        plain(id).then(|| self.upload_path(&self.dir, id, PICTURE))?
    }

    /// Where another file for a conversation is, if it is still here: below `~` if it is there.
    pub fn attachment(&self, id: &str) -> Option<String> {
        attachment_name(id).then(|| self.upload_path(&self.attached, id, ATTACHMENT))?
    }

    fn upload_path(&self, root: &Path, id: &str, limit: usize) -> Option<String> {
        let place = Place {
            root: root.to_owned(),
            path: id.into(),
        };
        let (_, meta) = open(&place)?;
        let made = meta.modified().ok()?;
        if meta.nlink() != 1
            || meta.mode() & 0o177 != 0
            || !(1..=limit as u64).contains(&meta.len())
            || made.elapsed().is_ok_and(|d| d > DAYS)
        {
            return None;
        }
        let path = place.root.join(&place.path);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let home = home.filter(|h| h.is_absolute() && h.parent().is_some());
        let below = home.and_then(|h| Some(Path::new("~").join(path.strip_prefix(h).ok()?)));
        below.unwrap_or(path).to_str().map(Into::into)
    }
}

/// Lets go of those that nobody sends any more, and of the oldest beyond `most`.
fn clear(dir: &Path, most: usize, ours: fn(&str) -> bool) -> std::io::Result<()> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::Error::other("invalid attachment directory"));
    }
    let mut all = Vec::new();
    for (n, entry) in fs::read_dir(dir)?.enumerate() {
        if n >= 2 * PICTURES {
            return Err(std::io::Error::other(
                "too many files in the attachment directory",
            ));
        }
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(ours) && entry.file_type()?.is_file() {
            all.push((entry.metadata()?.modified()?, entry.path()));
        }
    }
    all.sort();
    let over = all.len().saturating_sub(most);
    let now = SystemTime::now();
    let old = |at: SystemTime| now.duration_since(at).is_ok_and(|d| d > DAYS);
    for (n, (at, path)) in all.into_iter().enumerate() {
        if (n < over || old(at))
            && let Err(e) = fs::remove_file(path)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Whether it can be the name of another file for a conversation.
pub fn attachment_name(id: &str) -> bool {
    let digit = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    id.strip_suffix(".bin")
        .is_some_and(|name| name.len() == 32 && name.bytes().all(digit))
}

/// Whether it can be the name of a picture for a conversation.
pub fn plain(id: &str) -> bool {
    let known = |kind: &str| matches!(kind, "png" | "jpeg" | "webp");
    id.split_once('.').is_some_and(|(name, kind)| {
        let digit = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        name.len() == 32 && name.bytes().all(digit) && known(kind)
    })
}

/// The bytes of a file that was given a name here.
pub async fn send(
    server: &Arc<Server>,
    id: &str,
    query: &Query<'_>,
    headers: &HeaderMap,
    empty: bool,
) -> Result<Reply, Refusal> {
    query.only(&["at"])?;
    let place = {
        let names = server.shown.names.lock().unwrap_or_else(|e| e.into_inner());
        names.by.get(id).cloned()
    };
    let gone = || Refusal::missing("this file is not known here any more; load the page again");
    let place = place.ok_or_else(gone)?;
    let turn = server.shown.turn().await?;
    let body = reading(server, move |_| {
        let (mut file, meta) = open(&place).ok_or_else(gone)?;
        let kind = kind(&mut file).map_err(Failure::from)?;
        let mime = kind.ok_or_else(gone)?.mime();
        let was = (meta.len(), meta.mtime(), meta.mtime_nsec());
        Ok(files::Body {
            size: meta.len(),
            file,
            tag: None,
            mime,
            name: place.path.to_string_lossy().into(),
            holds: Box::new(move |m| (m.len(), m.mtime(), m.mtime_nsec()) == was),
        })
    });
    files::reply(turn, body.await?, headers, empty)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    id: String,
    #[serde(default)]
    download: bool,
}

/// The text of a report, for who may act and has the terminal.
pub async fn report(
    server: &Arc<Server>,
    door: Door,
    known: &Known,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    let _place = act::begin(server, door, known, request.headers())?;
    super::console::authorised(server, known)?;
    let body = api::body(request, 256).await?;
    let Ok(Asked { id, download }) = serde_json::from_slice(&body) else {
        return Err(Refusal::bad("expected {\"id\": ID}"));
    };
    if download {
        // A slow client must keep its permit until the bytes are gone.
        struct Download {
            bytes: Vec<u8>,
            _turn: OwnedSemaphorePermit,
        }
        impl AsRef<[u8]> for Download {
            fn as_ref(&self) -> &[u8] {
                &self.bytes
            }
        }
        let turn = server
            .downloads
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::busy("too many downloads"))?;
        let (save, bytes) = reading(server, move |server| server.shown.download(&id)).await?;
        super::console::authorised(server, known)?;
        let mut reply = Response::new(Out::Text(hyper::body::Bytes::from_owner(Download {
            bytes,
            _turn: turn,
        })));
        reply.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(picture::FILE),
        );
        reply.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&save).map_err(|_| Refusal::bad("invalid file name"))?,
        );
        return Ok(reply);
    }
    let said = reading(server, move |server| server.shown.report(&id)).await?;
    super::console::authorised(server, known)?;
    Ok(told(StatusCode::OK, said))
}

/// A picture for a conversation, as the page that sent it shows it.
pub async fn pending(server: &Arc<Server>, id: &str, empty: bool) -> Result<Reply, Refusal> {
    let id = id.to_string();
    let bytes = reading(server, move |server| Ok(server.shown.read(&id))).await?;
    whole(bytes, empty).ok_or_else(|| Refusal::missing("this picture is no longer here"))
}

/// The bytes of a picture as an answer, if they are one.
pub fn whole(bytes: Option<Vec<u8>>, empty: bool) -> Option<Reply> {
    let bytes = bytes?;
    let kind = picture::kind(&mut Cursor::new(&bytes), bytes.len() as u64);
    let kind = kind
        .ok()
        .flatten()
        .filter(|k| matches!(k, Kind::Picture { .. }))?;
    let bytes = if empty { Vec::new() } else { bytes };
    let mut reply = Response::new(Out::Text(bytes.into()));
    let mime = HeaderValue::from_static(kind.mime());
    reply.headers_mut().insert(header::CONTENT_TYPE, mime);
    Some(reply)
}

/// Takes a picture that a page is to give to a conversation.
pub async fn take(
    server: &Arc<Server>,
    door: Door,
    known: &Known,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    let _place = act::begin(server, door, known, request.headers())?;
    let bytes = api::sent(request, PICTURE, "image/", api::PICTURE_WAIT).await?;
    let kept = reading(server, move |server| server.shown.keep(&bytes)).await?;
    Ok(told(StatusCode::OK, kept))
}

/// Takes another file that a page is to give to a conversation.
pub async fn attach(
    server: &Arc<Server>,
    door: Door,
    known: &Known,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    let _place = act::begin(server, door, known, request.headers())?;
    let kind = "application/octet-stream";
    let bytes = api::sent(request, ATTACHMENT, kind, api::PICTURE_WAIT).await?;
    if bytes.is_empty() {
        return Err(Refusal::bad("the file is empty"));
    }
    let kept = reading(server, move |server| server.shown.store(&bytes)).await?;
    Ok(told(StatusCode::OK, kept))
}

#[cfg(test)]
mod tests {
    use super::{REPORT, Shown, hex, links, names, random};
    use std::{
        fs,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
    };

    /// A directory of its own, by its real place.
    fn temp() -> PathBuf {
        let name = format!("oms-report-{}", hex(&random::<8>().unwrap()));
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn only_plain_links_name_reports() {
        assert_eq!(
            links(
                "[a](docs/web.md#heading) [b](docs/web.md) [x](docs/../private.md) [y](docs/key.rs) [z](docs/.hidden.md)"
            ),
            vec![("web.md", "markdown")]
        );
        let text = "[a](artifacts/a.html) [b](artifacts/\u{d45c}_1-b.csv) \
            [again](artifacts/a.html) artifacts/bare.csv [x](/mnt/data/x.csv) \
            [old](sandbox:/mnt/data/old.csv) [absolute](/artifacts/x.csv) \
            [h](artifacts/.h.csv) [d](artifacts/d/e.csv) \
            [u](artifacts/../e.csv) [p](artifacts/a%2eb.csv) \
            [s](artifacts/a b.csv) [t](artifacts/a.pdf) \
            [c](artifacts/a.CSV) [k](artifacts/secrets.csv) \
            [q](artifacts/a.csv?x) [n](artifacts/.csv) \
            [o](artifacts/open.csv";
        assert_eq!(
            links(text),
            [
                ("a.html", "html"),
                ("\u{d45c}_1-b.csv", "csv"),
                ("bare.csv", "csv")
            ]
        );
        assert_eq!(
            links(
                "artifacts/chain.PDB [model](artifacts/input.mmCIF) artifacts/cell.CIF artifacts/file.ent"
            ),
            [
                ("chain.PDB", "pdb"),
                ("input.mmCIF", "cif"),
                ("cell.CIF", "cif"),
                ("file.ent", "pdb")
            ]
        );
        for kind in ["js", "mol", "xyz", "sdf", "pdb", "cif"] {
            let name = format!("sample.{kind}");
            assert_eq!(
                links(&format!("[open](artifacts/{name})")),
                [(name.as_str(), kind)]
            );
            assert!(links(&format!("[no](artifacts/../{name})")).is_empty());
        }
        assert_eq!(
            links("`artifacts/run.json` artifacts/list.txt. artifacts/data.zip"),
            [
                ("run.json", "text"),
                ("list.txt", "text"),
                ("data.zip", "archive")
            ]
        );
        assert!(links("../artifacts/no.txt /artifacts/no.txt https://example.org/artifacts/no.csv artifacts/.env artifacts/b.txt/other").is_empty());
        let long = format!("[l](artifacts/{}.csv)", "a".repeat(300));
        assert!(links(&long).is_empty());
    }

    #[test]
    fn a_report_is_found_before_a_particle_and_in_bold_words() {
        let text = "artifacts/\u{d45c}.csv\u{c640} **artifacts/a.html**\u{c5d0}, \
                    artifacts/b.html\u{c785}\u{b2c8}\u{b2e4}. artifacts/c.\u{d45c}";
        let all = [
            ("\u{d45c}.csv", "csv"),
            ("a.html", "html"),
            ("b.html", "html"),
        ];
        assert_eq!(links(text), all);
    }

    #[test]
    fn a_report_is_read_whole_or_not_at_all() {
        let dir = temp();
        let root = dir.join("artifacts");
        fs::create_dir(&root).unwrap();
        let shown = Shown::new(&dir);
        let id = |shown: &Shown, name: &str| {
            let all = shown.linked(&format!("[r](artifacts/{name})"), &dir);
            all[0]["id"].as_str().unwrap().to_string()
        };
        let docs = dir.join("docs");
        fs::create_dir(&docs).unwrap();
        fs::write(docs.join("web.md"), "## Socket").unwrap();
        let receipt = &shown.linked("[socket](docs/web.md#socket)", &dir)[0];
        let doc = receipt["id"].as_str().unwrap();
        assert_ne!(doc, id(&shown, "web.md"));
        let page = shown.report(doc).ok().unwrap();
        assert_eq!(page["kind"], "markdown");
        assert_eq!(page["text"], "## Socket");
        fs::remove_file(docs.join("web.md")).unwrap();
        symlink(root.join("web.md"), docs.join("web.md")).unwrap();
        fs::write(root.join("web.md"), "not the document").unwrap();
        assert!(shown.report(doc).is_err());
        // It has a name before there is a file, which is not looked at then.
        let a = id(&shown, "a.csv");
        assert!(shown.report(&a).is_err());
        fs::write(root.join("a.csv"), "x,y\n").unwrap();
        assert_eq!(shown.report(&a).ok().unwrap()["text"], "x,y\n");
        assert_eq!(id(&shown, "a.csv"), a);
        // The other endpoints do not know it.
        assert!(shown.names.lock().unwrap().by.is_empty());
        assert!(shown.report("0").is_err());

        symlink(root.join("a.csv"), root.join("link.csv")).unwrap();
        fs::create_dir(root.join("dir.csv")).unwrap();
        fs::write(root.join("bytes.csv"), [0xff]).unwrap();
        fs::write(root.join("binary.csv"), [0]).unwrap();
        fs::write(
            root.join("private.html"),
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
        )
        .unwrap();
        fs::write(root.join("large.csv"), vec![b'a'; REPORT as usize + 1]).unwrap();
        for name in [
            "link.csv",
            "dir.csv",
            "bytes.csv",
            "binary.csv",
            "private.html",
            "large.csv",
            "none.csv",
        ] {
            assert!(shown.report(&id(&shown, name)).is_err(), "{name}");
            if name != "large.csv" {
                assert!(shown.download(&id(&shown, name)).is_err());
            }
        }
        let archive = id(&shown, "results.zip");
        fs::write(root.join("results.zip"), "not a zip").unwrap();
        assert!(shown.download(&archive).is_err());
        let bytes = b"PK\x05\x06\0\0";
        fs::write(root.join("results.zip"), bytes).unwrap();
        assert!(shown.report(&archive).is_err());
        assert_eq!(shown.download(&archive).ok().unwrap().1, bytes);
        fs::hard_link(root.join("a.csv"), root.join("other.csv")).unwrap();
        assert!(shown.report(&a).is_err());
        fs::remove_file(root.join("other.csv")).unwrap();
        assert!(shown.report(&a).is_ok());

        let other = dir.join("other");
        fs::create_dir_all(other.join("artifacts")).unwrap();
        fs::write(other.join("artifacts/a.csv"), "other").unwrap();
        let link = "[r](artifacts/a.csv)";
        assert!(shown.linked(link, Path::new(".")).is_empty());
        let second = shown.linked(link, &other);
        let b = second[0]["id"].as_str().unwrap();
        assert_ne!(a, b);
        assert_eq!(shown.report(b).ok().unwrap()["text"], "other");
        // Replacing the directory with a link cannot redirect an outstanding receipt.
        fs::rename(&root, dir.join("old")).unwrap();
        symlink(other.join("artifacts"), &root).unwrap();
        assert!(shown.report(&a).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_are_found_in_words_quotes_and_links() {
        let text = "Saved `my plots/a b.png`, see [it](out/c.PDF) and path: d.jpg.\n\
                    not e.png.bak, f.pngx, https://x/y or .png; \"g.webp\" \u{b05d}h.jpeg\u{b97c}";
        assert_eq!(
            names(text),
            [
                "my plots/a b.png",
                "b.png",
                "out/c.PDF",
                "d.jpg",
                "g.webp",
                "\u{b05d}h.jpeg"
            ]
        );
    }
}
