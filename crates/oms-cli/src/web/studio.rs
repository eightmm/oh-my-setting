//! Terminal-granted project tools. Never accept a root, argv or shell command from a page.
use super::{
    act::{Done, refused},
    http::Refusal,
};
use hyper::StatusCode;
use oms_core::{process, scrub, store, workspace};
use rustix::fs::{self as at, Mode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    time::Duration,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    History {
        query: String,
        offset: usize,
        #[serde(default)]
        position: u64,
    },
    Marks {
        revision: Option<u64>,
        rows: Option<Vec<Mark>>,
    },
    Files {
        offset: usize,
        filter: String,
    },
    Read {
        path: String,
    },
    Save {
        path: String,
        stamp: String,
        text: String,
    },
    Stage {
        path: String,
        stamp: String,
    },
    Review {},
    Branch {
        head: String,
        name: String,
    },
    Commit {
        branch: String,
        head: String,
        tree: String,
        subject: String,
    },
    Pulls {},
    DraftPr {
        head: String,
        branch: String,
        base: String,
        title: String,
        body: String,
    },
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    id: String,
    stars: Vec<String>,
    pin: bool,
    seen: u64,
}
#[derive(Default, Deserialize, Serialize)]
struct Reading {
    revision: u64,
    rows: Vec<Mark>,
}
impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::History { .. } => "history",
            Self::Marks { .. } => "marks",
            Self::Files { .. } => "files",
            Self::Read { .. } => "read",
            Self::Save { .. } => "save",
            Self::Stage { .. } => "stage",
            Self::Review {} => "review",
            Self::Branch { .. } => "branch",
            Self::Commit { .. } => "commit",
            Self::Pulls {} => "pulls",
            Self::DraftPr { .. } => "draft_pr",
        }
    }
}
fn stale() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "changed",
        "The source changed; reload before continuing.",
    )
}
fn io(e: impl std::fmt::Display) -> Refusal {
    Refusal::bad(format!("Workspace: {e}"))
}
fn marks(path: &Path, expected: Option<u64>, rows: Option<&[Mark]>) -> Result<Value, Refusal> {
    let old: Reading = match File::open(path) {
        Ok(f) => serde_json::from_reader(f.take(65537)).map_err(io)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Reading::default(),
        Err(e) => return Err(io(e)),
    };
    let Some(rows) = rows else {
        return Ok(json!(old));
    };
    if Some(old.revision) != expected {
        return Err(stale());
    }
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    if rows.len() > 100
        || rows
            .iter()
            .any(|r| !valid(&r.id) || r.stars.len() > 50 || r.stars.iter().any(|s| !valid(s)))
    {
        return Err(Refusal::bad("invalid reading list"));
    }
    let saved = json!({"revision":old.revision.checked_add(1).ok_or_else(stale)?,"rows":rows});
    let data = serde_json::to_vec(&saved).map_err(io)?;
    if data.len() > 65536 {
        return Err(Refusal::bad("reading list too large"));
    }
    store::write_atomic(path, &data).map_err(refused)?;
    Ok(saved)
}
const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
fn directory(path: &Path) -> Result<File, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::bad("expected absolute project root"));
    }
    let mut dir = at::open("/", DIR, Mode::empty()).map_err(io)?;
    for part in path.components() {
        match part {
            Component::RootDir => (),
            Component::Normal(s) => dir = at::openat(&dir, s, DIR, Mode::empty()).map_err(io)?,
            _ => return Err(Refusal::bad("invalid path")),
        }
    }
    Ok(dir.into())
}
fn owned(dir: &File, name: &str) -> Result<File, Refusal> {
    let f = File::from(
        at::openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )
        .map_err(io)?,
    );
    let m = f.metadata().map_err(io)?;
    if !m.is_file() || m.uid() != rustix::process::getuid().as_raw() || m.nlink() != 1 {
        return Err(Refusal::bad("expected a single owned regular file"));
    }
    Ok(f)
}
fn history(root: &Path, query: &str, offset: usize, position: u64) -> Result<Value, Refusal> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || q.len() > 256 {
        return Err(Refusal::bad("enter a search term up to 256 bytes"));
    }
    let agent = std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi/agent")))
        .ok_or_else(|| Refusal::missing("Pi home unknown"))?;
    let safe = root
        .to_str()
        .ok_or_else(|| Refusal::bad("project path is not UTF-8"))?
        .trim_start_matches('/')
        .replace(['/', '\\', ':'], "-");
    let path = agent.join("sessions").join(format!("--{safe}--"));
    if !path.try_exists().map_err(io)? {
        return Ok(json!({"hits":[],"total":0,"skipped":0}));
    }
    let dir = directory(&path)?;
    let mut names = fs::read_dir(&path)
        .map_err(io)?
        .take(10001)
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect::<Vec<_>>();
    if names.len() > 10000 {
        return Err(Refusal::bad("more than 10000 session files"));
    }
    names.retain(|n| n.ends_with(".jsonl"));
    names.sort_unstable_by(|a, b| b.cmp(a));
    let mut hits = Vec::new();
    let mut skipped = 0;
    let mut next = offset;
    let mut budget = 32 * 1024 * 1024u64;
    let mut resume = 0;
    'files: for name in names.iter().skip(offset).take(64) {
        if hits.len() >= 100 {
            break;
        }
        let Ok(f) = owned(&dir, name) else {
            skipped += 1;
            next += 1;
            continue;
        };
        let mut reader = BufReader::new(f);
        let mut line = Vec::new();
        let Some(header) = reader
            .by_ref()
            .take(65536)
            .read_until(b'\n', &mut line)
            .ok()
            .filter(|_| line.last() == Some(&b'\n'))
            .and_then(|_| serde_json::from_slice::<Value>(&line).ok())
        else {
            skipped += 1;
            next += 1;
            continue;
        };
        if header["type"] != "session" || header["cwd"].as_str() != root.to_str() {
            skipped += 1;
            next += 1;
            continue;
        }
        let mut at = line.len() as u64;
        let mut skipping = false;
        if next == offset && position > at {
            reader.seek(SeekFrom::Start(position - 1)).map_err(io)?;
            let mut prev = [0];
            if reader.read_exact(&mut prev).is_err() {
                return Err(stale());
            }
            skipping = prev[0] != b'\n';
            at = position;
        }
        const MAX_RECORD: u64 = 2 * 1024 * 1024;
        loop {
            if hits.len() >= 100 || budget < MAX_RECORD {
                resume = at;
                break 'files;
            }
            line.clear();
            let Ok(n) = reader
                .by_ref()
                .take(MAX_RECORD)
                .read_until(b'\n', &mut line)
            else {
                skipped += 1;
                break;
            };
            if n == 0 {
                break;
            }
            budget -= n as u64;
            at += n as u64;
            if line.last() != Some(&b'\n') && n as u64 == MAX_RECORD {
                if !skipping {
                    skipped += 1;
                }
                skipping = true;
                continue;
            }
            if skipping {
                skipping = false;
                continue;
            }
            let Ok(e) = serde_json::from_slice::<Value>(&line) else {
                skipped += 1;
                continue;
            };
            let m = &e["message"];
            if e["type"] != "message" || !matches!(m["role"].as_str(), Some("user" | "assistant")) {
                continue;
            }
            let content = &m["content"];
            for text in content.as_str().into_iter().chain(
                content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v["type"] == "text")
                    .filter_map(|v| v["text"].as_str()),
            ) {
                let clean = scrub::redact(text);
                let Some(pos) = clean.to_lowercase().find(&q) else {
                    continue;
                };
                let mut folded = 0;
                let original = clean
                    .char_indices()
                    .find_map(|(i, c)| {
                        folded += c.to_lowercase().map(char::len_utf8).sum::<usize>();
                        (folded > pos).then_some(i)
                    })
                    .unwrap_or(0);
                let start = clean.floor_char_boundary(original.saturating_sub(150));
                hits.push(json!({"session":scrub::head(header["id"].as_str().unwrap_or("?"),128),"at":scrub::head(e["timestamp"].as_str().unwrap_or(""),40),"role":m["role"],"text":scrub::head(&clean[start..],700)}));
                break;
            }
        }
        next += 1;
    }
    Ok(json!({"hits":hits,"total":names.len(),"next":next,"position":resume,"skipped":skipped}))
}
fn allowed(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && !path.chars().any(char::is_control)
        && !workspace::is_private(path)
        && path.split('/').all(|p| {
            !p.is_empty() && !p.starts_with('.') && !matches!(p, "node_modules" | "target")
        })
}
fn version(m: &fs::Metadata) -> String {
    format!("{}:{}:{}:{}", m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
}
fn source(root: &Path, path: &str, save: Option<(&str, &str)>) -> Result<Value, Refusal> {
    if !allowed(path) {
        return Err(Refusal::bad("private or invalid file path"));
    }
    let full = root.join(path);
    let dir = directory(full.parent().ok_or_else(stale)?)?;
    let name = path.rsplit('/').next().ok_or_else(stale)?;
    let file = owned(&dir, name)?;
    let m = file.metadata().map_err(io)?;
    let stamp = version(&m);
    let mut text = String::new();
    file.take(49153).read_to_string(&mut text).map_err(io)?;
    if text.len() > 49152 || text.contains('\0') || scrub::redact(&text) != text {
        return Err(Refusal::bad(
            "only complete, non-sensitive UTF-8 text up to 48 KiB",
        ));
    }
    if let Some((expected, new)) = save {
        if expected != stamp {
            return Err(stale());
        }
        if new.len() > 49152
            || new.contains('\0')
            || scrub::redact(new) != new
            || m.mode() & 0o7000 != 0
        {
            return Err(Refusal::bad("unsafe replacement"));
        }
        let tmp = format!(".oms-edit-{}-{}", std::process::id(), m.ino());
        let mut out = File::from(
            at::openat(
                &dir,
                tmp.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(io)?,
        );
        let done = (|| {
            out.write_all(new.as_bytes()).map_err(io)?;
            out.set_permissions(m.permissions()).map_err(io)?;
            out.sync_all().map_err(io)?;
            if version(&owned(&dir, name)?.metadata().map_err(io)?) != stamp {
                return Err(stale());
            }
            at::renameat(&dir, tmp.as_str(), &dir, name).map_err(io)
        })();
        if done.is_err() {
            let _ = at::unlinkat(&dir, tmp.as_str(), at::AtFlags::empty());
        }
        done?;
        // The save stands even if its new version cannot be read.
        let stamp = out.metadata().ok().map(|m| version(&m));
        return Ok(json!({"result":"saved","stamp":stamp}));
    }
    Ok(json!({"text":text,"stamp":stamp}))
}
/// People read these: a name that is not English would come as `"\354\203\210"`.
const PLAIN_NAMES: [&str; 2] = ["-c", "core.quotePath=false"];
async fn git(root: &Path, args: &[&str]) -> Result<String, Refusal> {
    workspace::git(root, args, &[("GIT_NO_LAZY_FETCH", Path::new("1"))])
        .await
        .map_err(refused)
}
async fn cli(root: &Path, program: &str, args: &[&str]) -> Result<Value, Refusal> {
    let mut spec = process::Spec::helper(program, args.iter().copied(), Duration::from_secs(45));
    spec.cwd = root.into();
    spec.env.retain(|(name, _)| {
        matches!(
            name.as_str(),
            "PATH" | "HOME" | "XDG_CONFIG_HOME" | "LANG" | "GH_CONFIG_DIR"
        )
    });
    spec.env.extend([
        ("GH_PROMPT_DISABLED".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ]);
    let (code, out, err) = process::capture(spec).await.map_err(refused)?;
    let message = format!("{out}\n{err}");
    let message = scrub::redact(&message);
    if code != 0 {
        return Err(Refusal::bad(scrub::head(&message, 4096)));
    }
    Ok(json!({"result":"done","output":scrub::head(&message,32768)}))
}
async fn preview(root: &Path, staged: bool) -> Result<(String, bool), Refusal> {
    let mut args = PLAIN_NAMES.to_vec();
    args.extend(["diff", "--no-ext-diff", "--no-textconv", "--no-renames"]);
    if staged {
        args.push("--cached");
    }
    let mut names = args.clone();
    names.extend(["--name-only", "-z", "--"]);
    let paths = git(root, &names).await?;
    if paths
        .trim_end_matches('\n')
        .split_terminator('\0')
        .any(|p| !allowed(p))
    {
        return Ok((
            "Diff withheld: hidden or private paths changed.".into(),
            false,
        ));
    }
    args.push("--");
    let raw = git(root, &args).await?;
    let text = scrub::redact(&raw);
    let complete = raw.len() <= 131072
        && !raw.is_empty()
        && !raw.contains("Binary files ")
        && !raw.contains('\u{fffd}')
        && text == raw;
    Ok((scrub::head(&text, 131072).into(), complete))
}
async fn git_action(root: &Path, req: &Request) -> Result<Value, Refusal> {
    if workspace::root(root).await.as_deref() != Some(root) {
        return Err(Refusal::bad("registered Git worktree root required"));
    }
    let branch = git(root, &["branch", "--show-current"]).await?;
    let head = git(root, &["rev-parse", "--verify", "HEAD"]).await?;
    let current = |expected: &str| head.trim() == expected && !branch.trim().is_empty();
    let label =
        |s: &str| !s.trim().is_empty() && s.len() <= 200 && !s.chars().any(char::is_control);
    let valid = |s: &str| {
        label(s)
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"./_-".contains(&b))
    };
    match req {
        Request::Review {} => {
            let tree = git(root, &["write-tree"]).await?;
            let (diff, complete) = preview(root, true).await?;
            let args = [&PLAIN_NAMES[..], &["status", "--short", "--branch"]].concat();
            let status = git(root, &args).await?;
            let (work, _) = preview(root, false).await?;
            let safe = complete && git(root, &["write-tree"]).await? == tree;
            Ok(
                json!({"branch":branch.trim(),"head":head.trim(),"tree":safe.then_some(tree.trim()),"status":scrub::head(&scrub::redact(&status),32768),"diff":diff,"work":work}),
            )
        }
        Request::Branch { head, name }
            if current(head) && valid(name) && name.starts_with("oms/") =>
        {
            cli(root, "git", &["switch", "-c", name]).await
        }
        Request::Commit {
            branch: expected,
            head,
            tree,
            subject,
        } if current(head)
            && expected == branch.trim()
            && branch.trim().starts_with("oms/")
            && label(subject)
            && preview(root, true).await?.1
            && git(root, &["write-tree"]).await?.trim() == tree =>
        {
            cli(root, "git", &["commit", "-m", subject]).await
        }
        Request::Pulls {} => cli(root, "gh", &["pr", "list", "--limit", "30"]).await,
        Request::DraftPr {
            head,
            branch: from,
            base,
            title,
            body,
        } if current(head)
            && from == branch.trim()
            && valid(from)
            && valid(base)
            && label(title)
            && body.len() <= 8192 =>
        {
            cli(
                root,
                "gh",
                &[
                    "pr", "create", "--draft", "--head", from, "--base", base, "--title", title,
                    "--body", body,
                ],
            )
            .await
        }
        _ => Err(Refusal::bad(
            "check the branch, revision and input; create and commit only on oms/ branches, named in a-z, 0-9 and . _ / -",
        )),
    }
}
pub async fn run(root: &Path, marks_path: &Path, req: &Request) -> Done {
    let mut data = match req {
        Request::History {
            query,
            offset,
            position,
        } => history(root, query, *offset, *position)?,
        Request::Marks { revision, rows } => marks(marks_path, *revision, rows.as_deref())?,
        Request::Files { offset, filter } => {
            if filter.len() > 256 {
                return Err(Refusal::bad("shorten filter"));
            }
            let q = filter.to_lowercase();
            let list = git(
                root,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                    "--deduplicate",
                    "--",
                ],
            )
            .await?;
            let paths = list
                .trim_end_matches('\n')
                .split('\0')
                .filter(|s| allowed(s) && s.to_lowercase().contains(&q))
                .skip(*offset)
                .take(201)
                .collect::<Vec<_>>();
            json!({"paths":&paths[..paths.len().min(200)],"more":paths.len()>200})
        }
        Request::Read { path } | Request::Save { path, .. } | Request::Stage { path, .. } => {
            if !allowed(path)
                || git(
                    root,
                    &[
                        "--literal-pathspecs",
                        "ls-files",
                        "-z",
                        "--cached",
                        "--others",
                        "--exclude-standard",
                        "--",
                        path,
                    ],
                )
                .await?
                .trim_end_matches('\n')
                    != format!("{path}\0")
            {
                return Err(Refusal::missing("file not listed by Git"));
            }
            if let Request::Stage { stamp, .. } = req {
                if source(root, path, None)?["stamp"] != *stamp {
                    return Err(stale());
                }
                return cli(root, "git", &["--literal-pathspecs", "add", "--", path])
                    .await
                    .map(|body| (StatusCode::OK, body));
            }
            source(
                root,
                path,
                match req {
                    Request::Save { stamp, text, .. } => Some((stamp, text)),
                    _ => None,
                },
            )?
        }
        _ => git_action(root, req).await?,
    };
    if data["result"].is_null() {
        data["result"] = json!("ok")
    }
    Ok((StatusCode::OK, data))
}
