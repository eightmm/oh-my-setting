//! A private Pi profile for one run of a `pi-subagents` host that has no tools and
//! reaches only a model server on this computer.
use super::*;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

pub const VERSION: &str = "0.91.0";
const ENTRY: &str = "./bundle/index.js";
/// Pi reads one of these after the last `:` of `--model` as an effort.
const EFFORTS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// What a run takes from the model and the installation, all of it verified.
struct Host<'a> {
    provider: &'a str,
    name: &'a str,
    url: String,
    context: u64,
    files: Installed,
}

/// What a run starts from the installation.
pub struct Installed {
    npm: PathBuf,
    entry: PathBuf,
    child: PathBuf,
}

/// Why the installation cannot host a child. A run is refused with these words.
#[derive(Debug)]
pub enum Fault {
    /// Never installed, or removed again.
    Absent,
    /// It is there, but what it holds is not known.
    Unreadable(String),
    /// Not a profile of the installer, or a package that it did not record.
    Unowned(&'static str),
    /// The installer's, of this version instead of [`VERSION`].
    Version(String),
    /// Two valid pins are recorded while the installer upgrades its private copy.
    Interrupted,
    /// The installer's, but not whole.
    Damaged(&'static str),
    /// Our own extension is missing, which comes with OMS and not with the package.
    Host,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Absent => "pi-subagents is not installed",
            Self::Unreadable(why) => why,
            Self::Unowned(why) | Self::Damaged(why) => why,
            Self::Version(_) | Self::Interrupted => "the subagents packages are not the pinned one",
            Self::Host => "an extension of the child host is not installed",
        })
    }
}

/// Whether this model and installation can host a private child. Writes nothing.
pub(crate) fn check(paths: &Paths, model: &ModelInfo) -> crate::types::Result<()> {
    host(paths, model).map(drop)
}

/// Creates `dir`, which must not exist, in an existing private folder, writes the
/// profile there and says how to start the host. The caller starts it in `dir` with
/// a scrubbed environment and removes `dir`, after a failure too.
///
/// Send a single JSON object with no RPC `type`: a missing extension must not
/// turn a line of the prompt into a Pi command.
pub(crate) fn prepare(
    paths: &Paths,
    dir: &Path,
    model: &ModelInfo,
    prompt: &str,
) -> crate::types::Result<crate::provider::Command> {
    let host = host(paths, model)?;
    let home = text_path(dir)?;
    let npm = text_path(&host.files.npm)?;
    let private = dir.parent().is_some_and(|parent| {
        fs::symlink_metadata(parent)
            .is_ok_and(|m| m.is_dir() && m.permissions().mode() & 0o077 == 0)
    });
    if !private {
        return Err(refused("the run folder is not an existing private folder"));
    }
    // Not recursive: a folder, file or link already at `dir` is an error.
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    // The backend choice alone does not prove creation: a run can die before
    // prepare(), or be refused because a profile already exists.
    if let Err(e) = ownership_marker(dir).and_then(|path| fs::File::create_new(path).map(drop)) {
        let _ = fs::remove_dir(dir);
        return Err(e.into());
    }

    let settings = serde_json::json!({
        "subagents": {
            "modelScope": { "strict": true, "enforce": true, "allow": [model.id] },
        },
        "retry": { "enabled": false },
    });
    let models = serde_json::json!({
        "providers": {
            host.provider: {
                "baseUrl": host.url,
                "api": "openai-completions",
                // Pi wants a key; a local server gets this word and no credential.
                "apiKey": "local",
                "models": [{
                    "id": host.name,
                    "contextWindow": host.context,
                    "maxTokens": model.local_chat_max,
                    "reasoning": model.efforts.iter().any(|e| e != "off"),
                }],
            },
        },
    });
    for (name, value) in [("settings.json", settings), ("models.json", models)] {
        if let Err(error) =
            crate::store::write_atomic(&dir.join(name), value.to_string().as_bytes())
        {
            // Only after exclusive creation. Never remove a pre-existing profile.
            let _ = fs::remove_dir_all(dir);
            return Err(error);
        }
    }

    let mut args: Vec<OsString> = [
        "--mode",
        "rpc",
        "--offline",
        "--no-session",
        "--no-extensions",
        "--no-tools",
        "--no-context-files",
        "--no-skills",
        "--no-mcp",
        "--no-prompt-templates",
        "--no-approve",
        "--model",
        &model.id,
    ]
    .map(OsString::from)
    .into();
    for file in [host.files.entry, host.files.child] {
        args.extend(["-e".into(), file.into_os_string()]);
    }
    let env = [
        ("HOME", home),
        ("PI_CODING_AGENT_DIR", home),
        ("OMS_CHILD_NPM", npm),
        ("PI_OFFLINE", "1"),
        ("PI_SKIP_VERSION_CHECK", "1"),
    ];
    Ok(crate::provider::Command {
        args,
        stdin: serde_json::json!({"task":prompt, "model": model.id})
            .to_string()
            .into_bytes(),
        env: env.map(|(k, v)| (k.to_string(), v.to_string())).into(),
    })
}

fn ownership_marker(dir: &Path) -> std::io::Result<PathBuf> {
    let run = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .ok_or(std::io::ErrorKind::InvalidData)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(dir.join(format!(".oms-{}-{}-{}", run, meta.dev(), meta.ino())))
}

/// Only the per-run HOME, never the package profile. Refuse links, moves and
/// unknown directories, including profiles made before ownership was recorded.
pub(crate) fn cleanup(run: &Path) -> std::io::Result<bool> {
    if !fs::symlink_metadata(run)?.is_dir() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let dir = run.join("child");
    let marker = match ownership_marker(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    };
    if !fs::symlink_metadata(marker).is_ok_and(|m| m.is_file() && m.len() == 0) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    fs::remove_dir_all(dir)?;
    Ok(true)
}

fn host<'a>(paths: &Paths, model: &'a ModelInfo) -> crate::types::Result<Host<'a>> {
    if !model.on_this_host() {
        return Err(refused("the model does not run on this computer"));
    }
    let url = model
        .endpoint
        .as_deref()
        .and_then(local_url)
        .ok_or_else(|| refused("the endpoint is not a plain http loopback address"))?;
    let (provider, name) = split(&model.id)
        .ok_or_else(|| refused("the model is not one exact provider/model name"))?;
    let context = model
        .context_window
        .filter(|&n| n > 0)
        .ok_or_else(|| refused("the model's context window is unknown"))?;

    if model.local_chat_max.is_none_or(|n| n == 0 || n > context) {
        return Err(refused(
            "requires a local openai-completions model with a known output limit",
        ));
    }
    let files = installed(paths).map_err(|e| refused(&e.to_string()))?;
    Ok(Host {
        provider,
        name,
        url,
        context,
        files,
    })
}

/// Whether the installation can host a child, for a run and for `oms doctor`. It says
/// nothing of a model. Only files are read, each to a bound; nothing is started or written.
pub fn installed(paths: &Paths) -> std::result::Result<Installed, Fault> {
    let root = paths.data.join("subagents");
    match fs::symlink_metadata(&root) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(Fault::Unowned("expected an unlinked subagents directory")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Fault::Absent),
        Err(e) => return Err(unreadable(&root, &e.to_string())),
    }
    match read(&root.join(".oms-profile"), 256)? {
        Some(mark) if mark.trim_end() == "oms" => {}
        _ => return Err(Fault::Unowned("the subagents folder is not an OMS profile")),
    }
    let npm = root.join("npm");
    let package = npm.join("node_modules/pi-subagents");
    let manifest = read(&package.join("package.json"), 65536)?;
    // The whole file, so a second package is a mismatch.
    let record = read(&root.join("packages"), 256)?.unwrap_or_default();
    // Match the installer's ownership checks on the same bounded read, even for doctor.
    fn pin(line: &str) -> Option<&str> {
        let version = line.strip_prefix("npm:pi-subagents@")?;
        let mut parts = version.split('.');
        (parts.clone().count() == 3
            && parts.all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
        .then_some(version)
    }
    let mut pins = record.split_terminator('\n').map(pin);
    match (pins.next(), pins.next(), pins.next()) {
        (Some(Some(VERSION)), None, None) => {}
        (Some(Some(other)), None, None) => return Err(Fault::Version(other.into())),
        (Some(Some(_)), Some(Some(_)), None) => return Err(Fault::Interrupted),
        (None, _, _) if manifest.is_none() => return Err(Fault::Absent),
        (None, _, _) => {
            return Err(Fault::Unowned(
                "the pi-subagents there is not recorded as installed by OMS",
            ));
        }
        _ => {
            return Err(Fault::Unowned(
                "the subagents packages are not the pinned one",
            ));
        }
    }
    let Some(manifest) = manifest else {
        return Err(Fault::Damaged("the pi-subagents files are missing"));
    };
    let manifest: Value = serde_json::from_str(&manifest).unwrap_or_default();
    if manifest["name"] != "pi-subagents"
        || manifest["version"] != VERSION
        || manifest["pi"]["extensions"][0] != ENTRY
    {
        return Err(Fault::Damaged(
            "the installed pi-subagents is not the pinned one",
        ));
    }
    let entry = package.join("bundle/index.js");
    if open(&entry)?.is_none() {
        return Err(Fault::Damaged("child extension entry missing"));
    }
    let child = paths.data.join("pi/src/child.ts");
    if !paths.data.is_absolute() || open(&child)?.is_none() {
        return Err(Fault::Host);
    }
    Ok(Installed { npm, entry, child })
}

/// Check the opened file, not a previous observation. Never wait for a pipe writer.
fn open(path: &Path) -> std::result::Result<Option<fs::File>, Fault> {
    use rustix::fs::{Mode, OFlags};
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::NOCTTY;
    let file = rustix::fs::open(path, flags, Mode::empty())
        .map_err(std::io::Error::from)
        .and_then(|fd| {
            let file = fs::File::from(fd);
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::other("not a regular file"));
            }
            Ok(file)
        });
    match file {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(path, &e.to_string())),
    }
}

/// The text of a file of less than `most` bytes; the rest of a longer one could say anything.
pub fn read(path: &Path, most: u64) -> std::result::Result<Option<String>, Fault> {
    let Some(file) = open(path)? else {
        return Ok(None);
    };
    let mut text = String::new();
    match file.take(most).read_to_string(&mut text) {
        Ok(n) if (n as u64) < most => Ok(Some(text)),
        Ok(_) => Err(unreadable(path, "it is too long")),
        Err(e) => Err(unreadable(path, &e.to_string())),
    }
}

fn unreadable(path: &Path, why: &str) -> Fault {
    Fault::Unreadable(format!("cannot read {}: {why}", path.display()))
}

/// The address to write, for `http` to this computer with nothing that could carry a
/// key or be read two ways: no sign-in, query, fragment or escape.
fn local_url(url: &str) -> Option<String> {
    let safe = |c: char| c.is_ascii_alphanumeric() || "._~-/:[]".contains(c);
    if !url.starts_with("http://") || !url.chars().all(safe) {
        return None;
    }
    let at = address(url)?;
    let plain = !at.path.contains(['[', ']']) && !at.path.split('/').any(|s| s == "..");
    (at.loopback() && at.host != "localhost" && at.port != 0 && plain).then(|| at.shown())
}

/// `provider/model`, where the model's own name may hold further `/`. Nothing Pi
/// could match as a pattern or read as an option or an effort.
fn split(id: &str) -> Option<(&str, &str)> {
    let (provider, name) = id.split_once('/')?;
    let part = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-:".contains(c))
    };
    let effort = name
        .rsplit_once(':')
        .is_some_and(|(_, last)| EFFORTS.iter().any(|e| e.eq_ignore_ascii_case(last)));
    (part(provider) && !provider.contains(':') && name.split('/').all(part) && !effort)
        .then_some((provider, name))
}

fn text_path(path: &Path) -> crate::types::Result<&str> {
    path.to_str()
        .filter(|_| path.is_absolute())
        .ok_or_else(|| refused("a path is not absolute text"))
}

/// Only the correlated terminal response counts, never Pi's mirrored usage entry.
pub(crate) fn events(row: &Value, owner: &str, model: &str) -> Vec<Event> {
    let entry = &row["entry"];
    if text(row, "type") != "entry_appended"
        || text(entry, "type") != "custom"
        || text(entry, "customType") != "oms_child"
    {
        return vec![];
    }
    let row = &entry["data"];
    let reply = &row["reply"];
    let error = text(row, "error");
    if !error.is_empty() {
        // The package reports free-form errors, not a reliable retry category.
        // A child may already have run; never trigger fallback from this text.
        return vec![Event::Error(Failure::new(
            FailureKind::Unknown,
            format!("pi-subagents: {}", crate::scrub::redact(error)),
        ))];
    }
    let id = text(reply, "runId");
    let served = text(reply, "model").strip_suffix(":off");
    if text(reply, "ownerRunId") != owner
        || text(reply, "nodeId") != "leaf"
        || text(reply, "status") != "completed"
        || served != Some(model)
        || text(reply, "agent") != "delegate"
        || text(&reply["result"], "kind") != "text"
        || id.is_empty()
        || id.len() > 128
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || reply["usage"]["toolCalls"] != 0
        || reply["exitCode"] != 0
    {
        return vec![Event::Error(Failure::new(
            FailureKind::MalformedOutput,
            "unexpected child receipt",
        ))];
    }
    let mut events = vec![
        Event::Session(id.into()),
        Event::Served(served.unwrap_or_default().into()),
    ];
    if let Some(usage) = reply.get("usage") {
        events.push(Event::Usage(tokens(usage)));
    }
    events.push(Event::Text(text(&reply["result"], "text").into()));
    events.push(Event::Done(None));
    events
}

#[test]
fn cleanup_requires_the_original_private_directory_in_the_same_run() {
    let root = std::env::temp_dir().join(format!("oms-child-cleanup-{}", std::process::id()));
    let create = |dir: &Path| fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    create(&root);
    let first = root.join("a");
    let other = root.join("b");
    create(&first);
    create(&other);
    let dir = first.join("child");
    assert!(!cleanup(&first).unwrap());
    create(&dir);
    fs::write(dir.join("keep"), "user").unwrap();
    assert!(cleanup(&first).is_err());
    let mark = ownership_marker(&dir).unwrap();
    fs::write(&mark, "").unwrap();
    let moved = other.join("child");
    fs::rename(&dir, &moved).unwrap();
    assert!(cleanup(&other).is_err());
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    assert!(cleanup(&first).is_err());
    fs::remove_file(&dir).unwrap();
    create(&dir);
    fs::write(mark, "").unwrap();
    assert!(cleanup(&first).is_err());
    fs::remove_dir_all(&dir).unwrap();
    fs::rename(moved, &dir).unwrap();
    assert_eq!(fs::read_to_string(dir.join("keep")).unwrap(), "user");
    assert!(cleanup(&first).unwrap());
    assert!(!dir.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_the_matching_custom_entry_supplies_usage_and_result() {
    use serde_json::json;
    let parse = |row: &Value| events(row, "owner", "local/demo");
    let mut row = json!({"type":"entry_appended","entry":{"type":"custom","customType":"oms_child","data":{"reply":{
        "ownerRunId":"owner","nodeId":"leaf","runId":"abc-123","status":"completed","model":"local/demo:off",
        "agent":"delegate","exitCode":0,"result":{"kind":"text","text":"ok"},
        "usage":{"input":58,"cacheRead":54,"cacheWrite":2,"output":10,"toolCalls":0}
    }}}});
    assert!(
        matches!(parse(&row).as_slice(), [Event::Session(id), Event::Served(model), Event::Usage(u), Event::Text(answer), Event::Done(None)] if id=="abc-123" && model=="local/demo" && answer=="ok" && (u.input_tokens,u.cached_tokens,u.output_tokens)==(114,54,10))
    );
    for field in [
        "ownerRunId",
        "nodeId",
        "runId",
        "model",
        "status",
        "agent",
        "exitCode",
        "usage",
        "result",
    ] {
        let mut bad = row.clone();
        bad["entry"]["data"]["reply"][field] = Value::Null;
        assert!(
            matches!(parse(&bad).as_slice(), [Event::Error(_)]),
            "{field}"
        );
    }
    let mut used = row.clone();
    used["entry"]["data"]["reply"]["usage"]["toolCalls"] = json!(1);
    assert!(matches!(parse(&used).as_slice(), [Event::Error(_)]));
    row["entry"]["data"] = json!({"error":"rate limit after launch"});
    assert!(
        matches!(parse(&row).as_slice(), [Event::Error(e)] if !e.kind.allows_fallback() && e.message.contains("rate limit after launch"))
    );
    row["entry"]["type"] = json!("usage");
    assert!(parse(&row).is_empty());
}

fn refused(why: &str) -> crate::types::Failure {
    crate::types::Failure::invalid(format!("no private child host: {why}"))
}
