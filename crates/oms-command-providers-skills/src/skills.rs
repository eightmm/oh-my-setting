use crate::common::*;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(crate) fn name(value: &str, prefixed: bool) -> Result<&str> {
    if value.is_empty()
        || !value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !value
            .bytes()
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(error("skill names are lowercase kebab-case"));
    }
    if prefixed && !value.starts_with("oms-") {
        return Err(error(
            "harness-forged skills carry the oms- prefix (the frontmatter name must match)",
        ));
    }
    Ok(value)
}
pub(crate) fn frontmatter(text: &str) -> Result<BTreeMap<String, String>> {
    let lines: Vec<_> = text.lines().collect();
    if lines.first().map(|s| s.trim()) != Some("---") {
        return Err(error("missing frontmatter"));
    }
    let end = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, s)| **s == "---")
        .map(|(n, _)| n)
        .ok_or_else(|| error("unterminated frontmatter"))?;
    let mut meta = BTreeMap::new();
    let mut current = String::new();
    for line in &lines[1..end] {
        if !line.starts_with([' ', '\t'])
            && let Some((field, value)) = line.split_once(':')
        {
            if !field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                continue;
            }
            current = field.into();
            meta.insert(
                current.clone(),
                value.trim().trim_matches(['\'', '"']).to_owned(),
            );
        } else if line.starts_with([' ', '\t'])
            && current == "metadata"
            && let Some((field, value)) = line.trim().split_once(':')
        {
            meta.insert(
                format!("metadata.{}", field.trim()),
                value.trim().to_owned(),
            );
        } else if line.starts_with([' ', '\t'])
            && ["description", "when_to_use"].contains(&current.as_str())
        {
            let value = meta.entry(current.clone()).or_insert_with(String::new);
            if [">", "|", ">-", "|-"].contains(&value.as_str()) {
                value.clear();
            }
            if !value.is_empty() {
                value.push(' ');
            }
            value.push_str(line.trim());
        }
    }
    Ok(meta)
}

// Check the portable subset before using the legacy extractor. Reject constructs
// we cannot safely interpret rather than silently treating them as strings.
fn strict_frontmatter(text: &str) -> Result<()> {
    fn scalar(value: &str) -> bool {
        let value = value.trim();
        if value.starts_with('"') {
            return serde_json::from_str::<String>(value).is_ok();
        }
        if value.starts_with('\'') {
            return value.len() >= 2
                && value.ends_with('\'')
                && !value[1..value.len() - 1].replace("''", "").contains('\'');
        }
        !value.is_empty()
            && !value.starts_with(|c: char| "-?:,[]{}#&*!|>@`%".contains(c))
            && !value.contains(": ")
            && !value.ends_with(':')
            && !value.contains(" #")
            && !matches!(
                value.to_ascii_lowercase().as_str(),
                "true" | "false" | "null" | "~"
            )
            && value.parse::<f64>().is_err()
            && !["0x", "0o", "0b"]
                .iter()
                .any(|prefix| value.starts_with(prefix))
    }
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Err(error("missing frontmatter"));
    }
    let mut fields = BTreeSet::new();
    let mut metadata_keys = BTreeSet::new();
    let mut current = "";
    let mut block = false;
    let mut metadata_pending = false;
    let mut metadata_inline = false;
    for line in lines {
        if line == "---" {
            if metadata_pending {
                return Err(error("frontmatter metadata must be a map"));
            }
            return Ok(());
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with(' ') {
            if block {
                continue;
            }
            if current != "metadata" || metadata_inline || line.starts_with("   ") {
                return Err(error("invalid frontmatter indentation"));
            }
            let Some((key, value)) = line.trim().split_once(':') else {
                return Err(error("invalid frontmatter metadata"));
            };
            if !scalar(key) || !metadata_keys.insert(key) || !scalar(value) {
                return Err(error("frontmatter metadata must map strings to strings"));
            }
            metadata_pending = false;
            continue;
        }
        if metadata_pending {
            return Err(error("frontmatter metadata must be a map"));
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(error("invalid frontmatter field"));
        };
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || !fields.insert(key)
        {
            return Err(error("invalid or duplicate frontmatter field"));
        }
        current = key;
        let value = value.trim();
        block = matches!(value, ">" | ">-" | "|" | "|-");
        if key == "metadata" {
            if !value.is_empty() && value != "{}" {
                return Err(error("frontmatter metadata must be a map"));
            }
            metadata_pending = value.is_empty();
            metadata_inline = value == "{}";
        } else if !block && !scalar(value) {
            return Err(error("frontmatter field must be a YAML string"));
        }
    }
    Err(error("unterminated frontmatter"))
}
pub(crate) fn validate(
    raw: &[u8],
    directory: &str,
    strict: bool,
) -> Result<BTreeMap<String, String>> {
    if raw.len() > 256 * 1024 {
        return Err(error("SKILL.md exceeds the 256 KiB input budget"));
    }
    let text = std::str::from_utf8(raw).map_err(|_| error("SKILL.md is not UTF-8"))?;
    if strict {
        strict_frontmatter(text)?;
    }
    let meta = frontmatter(text)?;
    name(directory, false)?;
    if meta.get("name").map(String::as_str) != Some(directory) {
        return Err(error("name must match directory"));
    }
    let description = meta.get("description").map(String::as_str).unwrap_or("");
    if description.chars().count() < 40 {
        return Err(error("description too thin to route on"));
    }
    if text.lines().count() > 500 {
        return Err(error("over the 500-line body budget"));
    }
    for field in ["verify", "metadata.verify"] {
        if let Some(value) = meta.get(field)
            && !shlex::split(value).is_some_and(|v| !v.is_empty())
        {
            return Err(error("verify is not a parseable command"));
        }
    }
    if strict {
        if directory.len() > 64 || directory.contains("--") {
            return Err(error("name must be 1-64 chars with no consecutive hyphens"));
        }
        if description.chars().count() > 1024 {
            return Err(error("description exceeds the 1024-character budget"));
        }
        if meta
            .get("compatibility")
            .is_some_and(|s| s.chars().count() > 500)
        {
            return Err(error("compatibility exceeds the 500-character budget"));
        }
        for field in meta.keys() {
            if !field.starts_with("metadata.")
                && ![
                    "name",
                    "description",
                    "license",
                    "compatibility",
                    "metadata",
                    "allowed-tools",
                ]
                .contains(&field.as_str())
            {
                return Err(error(
                    "non-portable frontmatter field; put extensions under metadata",
                ));
            }
        }
    }
    if !clean(raw) {
        return Err(error(
            "sensitive content in project skill; scrub it before adding standing context",
        ));
    }
    Ok(meta)
}
pub(crate) fn validate_bundled(source: &Path, skill: &str) -> Result<()> {
    name(skill, true)?;
    let source = std::fs::canonicalize(source)?;
    let label = format!("custom-skills/{skill}");
    let relative = Path::new(&label);
    no_links(&source, relative)?;
    let directory = source.join(relative);
    let files = entries(&directory)?;
    let raw = &files
        .iter()
        .find(|(name, _, _)| name == "SKILL.md")
        .ok_or_else(|| error("bundle is missing SKILL.md"))?
        .1;
    validate(raw, skill, true)?;
    check_references(&directory, &label, Some(raw))
}
pub(crate) fn entries(root: &Path) -> Result<Vec<(String, Vec<u8>, bool)>> {
    use std::os::unix::fs::MetadataExt;
    let mut result = vec![];
    let mut total = 0;
    fn visit(
        root: &Path,
        path: &Path,
        result: &mut Vec<(String, Vec<u8>, bool)>,
        total: &mut usize,
        depth: usize,
        store: &Store,
    ) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        if depth > 64 {
            return Err(error("bundle directory depth exceeds budget"));
        }
        let mut children = std::fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        children.sort_by_key(|e| e.file_name());
        if children.len() > 288 {
            return Err(error("bundle directory has too many entries"));
        }
        for child in children {
            let file = child.path();
            let relative = file
                .strip_prefix(root)
                .map_err(|_| error("bundle outside root"))?
                .to_str()
                .ok_or_else(|| error("bundle paths must be UTF-8"))?
                .to_owned();
            let leaf = child.file_name();
            let leaf = leaf.to_str().ok_or_else(|| error("invalid bundle name"))?;
            if leaf == ".git" || leaf.starts_with(".oms-") {
                continue;
            }
            if relative.len() > 512 || relative.contains('\\') {
                return Err(error("bundle path exceeds budget or is unsafe"));
            }
            let lowered = relative.to_ascii_lowercase();
            if lowered.split('/').any(|p| {
                [
                    ".aws", ".ssh", ".env", ".netrc", ".npmrc", ".pypirc", ".pgpass",
                ]
                .contains(&p)
                    || p.starts_with(".env.")
                    || p.contains("credential")
                    || p.contains("secret")
                    || [".key", ".pem", ".p8", ".p12", ".pfx"]
                        .iter()
                        .any(|s| p.ends_with(s))
                    || ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"]
                        .iter()
                        .any(|s| p.starts_with(s))
            }) {
                return Err(error("bundle contains a sensitive path"));
            }
            let info = std::fs::symlink_metadata(&file)?;
            if info.file_type().is_symlink() {
                return Err(error("symlinks are not allowed in project skills"));
            }
            if info.is_dir() {
                visit(root, &file, result, total, depth + 1, store)?;
                continue;
            }
            if !info.is_file() || info.nlink() != 1 {
                return Err(error("bundle entries must be single-link regular files"));
            }
            let bytes = store.read(&file, 256 * 1024)?;
            *total += bytes.len();
            if *total > 2 * 1024 * 1024 || result.len() >= 256 {
                return Err(error("bundle exceeds the 2 MiB or 256-file budget"));
            }
            if !clean(&bytes) {
                return Err(error("bundle contains sensitive-looking content"));
            }
            result.push((relative, bytes, info.mode() & 0o100 != 0));
        }
        Ok(())
    }
    let info = std::fs::symlink_metadata(root)?;
    if !info.is_dir() || info.mode() & 0o170000 != 0o040000 {
        return Err(error("bundle source must be a real directory"));
    }
    let store = Store::open(root)?;
    visit(root, root, &mut result, &mut total, 0, &store)?;
    result.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}
pub(crate) fn bundle_digest(entries: &[(String, Vec<u8>, bool)]) -> String {
    let mut hash = Sha256::new();
    for (name, bytes, executable) in entries {
        hash.update((name.len() as u32).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update([u8::from(*executable)]);
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    format!("{:x}", hash.finalize())
}
fn admission(root: &Path, skill: &str, source: &str) -> Result<()> {
    let store = Store::open(root)?;
    let directory = root.join(".oms/skills").join(skill);
    let files = entries(&directory)?;
    let raw = read(&directory.join("SKILL.md"), 256 * 1024)?;
    let mut whole = Sha256::new();
    for (relative, bytes, _) in &files {
        whole.update(relative.as_bytes());
        whole.update([0]);
        whole.update(digest(bytes).as_bytes());
        whole.update(b"\n");
    }
    let mut row = json!({"schema":1,"name":skill,"source":source,"skill_sha256":digest(&raw),"files_sha256":format!("{:x}",whole.finalize()),"admitted_by":std::env::var("USER").unwrap_or_else(|_|"unknown".into()),"ts":timestamp()});
    if !clean(row.to_string().as_bytes()) {
        row["source"] = json!("(redacted)");
    }
    let path = root.join(".oms/skill-admissions.jsonl");
    let _guard = lock(&path)?;
    let old = optional(&path)?;
    let mut bytes = old.clone();
    bytes.extend_from_slice(row.to_string().as_bytes());
    bytes.push(b'\n');
    store.write_locked(&path, &bytes, false, Some(&old))
}
fn local_targets(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut result = BTreeMap::new();
    let base = root.join(".oms/skills");
    if base.is_dir() {
        for entry in std::fs::read_dir(base)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_dir() && self::name(&name, false).is_ok() {
                result.insert(name, entry.path());
            }
        }
    }
    Ok(result)
}
pub(crate) fn targets(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut result = local_targets(root)?;
    let store = root.join(".oms/skill-store");
    if store.is_dir() {
        for entry in std::fs::read_dir(store)? {
            let entry = entry?;
            let skill = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_dir() || name(&skill, false).is_err() {
                continue;
            }
            let raw = optional(&entry.path().join("lock.json"))?;
            if raw.is_empty() {
                continue;
            }
            let row = crate::lifecycle::load(root, &skill)?;
            let path = root.join(
                row["revision_path"]
                    .as_str()
                    .ok_or_else(|| error("invalid revision path"))?,
            );
            if result.insert(skill, path).is_some() {
                return Err(error("imported and local skills share a name"));
            }
        }
    }
    Ok(result)
}
fn owned(root: &Path, path: &Path) -> bool {
    std::fs::read_link(path).is_ok_and(|target| {
        let absolute = path.parent().unwrap_or(root).join(target);
        let mut normalized = PathBuf::new();
        for component in absolute.components() {
            match component {
                std::path::Component::ParentDir => {
                    normalized.pop();
                }
                std::path::Component::CurDir => (),
                part => normalized.push(part),
            }
        }
        let normalized = normalized.canonicalize().unwrap_or(normalized);
        normalized.starts_with(root.join(".oms/skills"))
            || normalized.starts_with(root.join(".oms/skill-store"))
    })
}

pub(crate) fn preflight(root: &Path, skill: &str) -> Result<()> {
    for base in [".agents/skills", ".claude/skills"] {
        no_links(root, Path::new(base))?;
        if let Some(top) = base.split('/').next()
            && let Ok(m) = std::fs::symlink_metadata(root.join(top))
            && !m.is_dir()
        {
            return Err(error("non-directory blocks project skill directory"));
        }
        if let Ok(m) = std::fs::symlink_metadata(root.join(base))
            && !m.is_dir()
        {
            return Err(error("non-directory blocks project skill directory"));
        }
        let path = root.join(base).join(skill);
        if std::fs::symlink_metadata(&path).is_ok() && !owned(root, &path) {
            return Err(error("foreign project skill entry blocks link"));
        }
    }
    Ok(())
}
pub(crate) fn link(root: &Path, ctx: &Context<'_>) -> Result<usize> {
    let targets = targets(root)?;
    let mut valid = BTreeMap::new();
    for (skill, path) in targets {
        if entries(&path)
            .and_then(|_| read(&path.join("SKILL.md"), 256 * 1024))
            .and_then(|raw| validate(&raw, &skill, false))
            .and_then(|_| check_references(&path, &skill, None))
            .is_ok()
        {
            preflight(root, &skill)?;
            valid.insert(skill, path);
        }
    }
    for base in [".agents/skills", ".claude/skills"] {
        no_links(root, Path::new(base))?;
        let directory = root.join(base);
        std::fs::create_dir_all(&directory)?;
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if owned(root, &entry.path())
                && !valid.contains_key(entry.file_name().to_string_lossy().as_ref())
            {
                std::fs::remove_file(entry.path())?;
            }
        }
        for (skill, target) in &valid {
            let destination = directory.join(skill);
            if owned(root, &destination) {
                if std::fs::read_link(&destination)? == *target {
                    continue;
                }
                std::fs::remove_file(&destination)?;
            }
            std::os::unix::fs::symlink(target, &destination)?;
            let args = vec![
                "--repo".into(),
                root.as_os_str().to_owned(),
                "apply".into(),
                "--path".into(),
                format!("{base}/{skill}").into(),
            ];
            crate::project::privacy(&args, ctx)?;
        }
    }
    Ok(valid.len())
}
fn check_add_target(root: &Path, skill: &str) -> Result<PathBuf> {
    preflight(root, skill)?;
    let destination = root.join(".oms/skills").join(skill);
    if std::fs::symlink_metadata(&destination).is_ok() {
        return Err(error("project skill already exists"));
    }
    Ok(destination)
}
fn add_locked(
    root: &Path,
    skill: &str,
    bytes: &[u8],
    source: &str,
    ctx: &Context<'_>,
) -> Result<PathBuf> {
    let destination = check_add_target(root, skill)?;
    validate(bytes, skill, true)?;
    check_references(&destination, &format!(".oms/skills/{skill}"), Some(bytes))?;
    let store = Store::open(root)?;
    no_links(root, Path::new(".oms/.gitignore"))?;
    store.write(&root.join(".oms/.gitignore"), b"*\n", true)?;
    store.write(&destination.join("SKILL.md"), bytes, true)?;
    admission(root, skill, source)?;
    link(root, ctx)?;
    Ok(destination)
}
/// Returns true when both provider discovery directories hold valid OMS-owned links to `expected_target`.
pub(crate) fn has_owned_links(root: &Path, skill: &str, expected_target: &Path) -> bool {
    [".agents/skills", ".claude/skills"].iter().all(|base| {
        let p = root.join(base).join(skill);
        owned(root, &p) && std::fs::read_link(&p).is_ok_and(|t| t == expected_target)
    })
}
/// Atomically installs missing template skills and repairs missing provider links under `.authority`.
pub(crate) fn ensure_template_skills(
    root: &Path,
    planned: &[(&str, PathBuf)],
    ctx: &Context<'_>,
) -> Result<()> {
    if planned.is_empty() {
        return Ok(());
    }
    let root = root.canonicalize()?;
    no_links(&root, Path::new(".oms/skills"))?;
    let _guard = lock(&root.join(".oms/skill-store/.authority"))?;
    let mut existing = targets(&root)?;
    let mut need_relink = false;
    for (skill_raw, source_file) in planned {
        let skill = name(skill_raw, true)?;
        let legacy = skill.strip_prefix("oms-").unwrap_or(skill);
        if let Some((active, target_path)) = existing
            .get(skill)
            .map(|p| (skill, p))
            .or_else(|| existing.get(legacy).map(|p| (legacy, p)))
        {
            if !has_owned_links(&root, active, target_path) {
                need_relink = true;
            }
        } else {
            let bytes = read(source_file, 256 * 1024)?;
            add_locked(
                &root,
                skill,
                &bytes,
                &source_file.display().to_string(),
                ctx,
            )?;
            existing = targets(&root)?;
            need_relink = false;
        }
    }
    if need_relink {
        link(&root, ctx)?;
    }
    Ok(())
}
pub(crate) fn run(raw: &[OsString], ctx: &Context<'_>) -> Result<Output> {
    let args = Args::parse(
        raw,
        &[
            "--repo",
            "--name",
            "--file",
            "--source",
            "--ref",
            "--subdir",
            "--expected-bundle-sha256",
            "--expected-current-sha256",
            "--to",
            "--suite",
            "--candidate",
        ],
        &["--json", "--apply", "--record", "--allow-host-commands"],
    )?;
    let command = args
        .positional
        .first()
        .map(String::as_str)
        .unwrap_or("help");
    let root = ctx.repo(args.get("--repo"))?;
    if [
        "preview", "import", "update", "rollback", "eval", "outdated",
    ]
    .contains(&command)
    {
        return crate::lifecycle::run(command, &args, &root, ctx);
    }
    if ["help", ""].contains(&command) {
        return Ok(Output::text(crate::usage("skill-forge")));
    }
    args.count(2)?;
    if ["add", "admit", "link", "remove"].contains(&command) {
        no_links(&root, Path::new(".oms/skills"))?;
    }
    let _guard = if ["add", "admit", "link", "remove"].contains(&command) {
        Some(lock(&root.join(".oms/skill-store/.authority"))?)
    } else {
        None
    };
    match command {
        "add" => {
            let skill = name(args.required("--name")?, true)?;
            let _ = check_add_target(&root, skill)?;
            let bytes = if let Some(file) = args.get("--file") {
                read(&ctx.path(file), 256 * 1024)?
            } else {
                let mut data = vec![];
                std::io::stdin()
                    .take(256 * 1024 + 1)
                    .read_to_end(&mut data)?;
                data
            };
            let destination = add_locked(
                &root,
                skill,
                &bytes,
                args.get("--file").unwrap_or("stdin"),
                ctx,
            )?;
            Ok(Output::text(format!(
                "skill-forge: added {skill} ({}/SKILL.md)\n",
                destination.display()
            )))
        }
        "admit" => {
            let skill = name(
                args.positional
                    .get(1)
                    .ok_or_else(|| error("admit requires a skill name"))?,
                false,
            )?;
            admission(&root, skill, args.get("--source").unwrap_or("admit"))?;
            Ok(Output::text(format!(
                "skill-forge: recorded admission of {skill}\n"
            )))
        }
        "link" => Ok(Output::text(format!(
            "skill-forge: {} skill(s) linked\n",
            link(&root, ctx)?
        ))),
        "show" => {
            let skill = name(
                args.positional
                    .get(1)
                    .ok_or_else(|| error("show requires exactly one name"))?,
                false,
            )?;
            let all = targets(&root)?;
            let path = all.get(skill).ok_or_else(|| error("no such skill"))?;
            Ok(Output {
                code: 0,
                out: read(&path.join("SKILL.md"), 256 * 1024)?,
                err: vec![],
            })
        }
        "remove" => {
            let skill = name(
                args.positional
                    .get(1)
                    .ok_or_else(|| error("remove requires exactly one name"))?,
                false,
            )?;
            let all = targets(&root)?;
            if !all.contains_key(skill) {
                return Err(error("no such skill"));
            }
            for base in [".agents/skills", ".claude/skills"] {
                let path = root.join(base).join(skill);
                if owned(&root, &path) {
                    std::fs::remove_file(path)?;
                }
            }
            let local = root.join(".oms/skills").join(skill);
            if local.is_dir() {
                no_links(&root, Path::new(&format!(".oms/skills/{skill}")))?;
                std::fs::remove_dir_all(local)?;
            } else {
                std::fs::remove_file(root.join(".oms/skill-store").join(skill).join("lock.json"))?;
            }
            Ok(Output::text(format!("skill-forge: removed {skill}\n")))
        }
        "list" | "validate" | "status" | "contracts" => {
            let all = targets(&root)?;
            let mut rows = vec![];
            let mut text = String::new();
            let mut invalid = 0;
            let mut contracts = 0;
            let selected = args.positional.get(1).map(String::as_str);
            if command == "validate"
                && let Some(skill) = selected
            {
                name(skill, false)?;
                if !all.contains_key(skill) {
                    return Err(error("no such skill"));
                }
            }
            for (skill, path) in &all {
                if command == "validate" && selected.is_some_and(|s| s != skill) {
                    continue;
                }
                let result = entries(path)
                    .and_then(|_| read(&path.join("SKILL.md"), 256 * 1024))
                    .and_then(|raw| validate(&raw, skill, false))
                    .and_then(|meta| {
                        let label = path.strip_prefix(&root).unwrap_or(path).to_string_lossy();
                        check_references(path, &label, None).map(|()| meta)
                    });
                let state = if result.is_ok() {
                    "valid"
                } else {
                    invalid += 1;
                    "invalid"
                };
                if let Ok(meta) = &result
                    && let Some(verify) = meta.get("metadata.verify").or_else(|| meta.get("verify"))
                {
                    contracts += 1;
                    if command == "contracts" {
                        text.push_str(&format!("{skill}\t{verify}\n"));
                    }
                }
                if command == "validate" {
                    text.push_str(&format!(
                        "{}: {skill}{}\n",
                        if result.is_ok() { "ok" } else { "invalid" },
                        result
                            .err()
                            .map(|e| format!(": {}", e.message))
                            .unwrap_or_default()
                            .as_str()
                    ));
                }
                if command == "list" {
                    text.push_str(&format!("{state}: {skill}\n"));
                    rows.push(json!({"name":skill,"state":state}));
                }
            }
            if command == "list" && args.has("--json") {
                return Ok(Output::json(json!({"schema":1,"skills":rows})));
            }
            if command == "status" {
                text = if all.is_empty() {
                    "skill-forge: no project skills\n".into()
                } else {
                    format!(
                        "skill-forge: {} project skill(s), {invalid} invalid, {contracts} with a verify contract\n",
                        all.len()
                    )
                };
            }
            let mut out = Output::text(text);
            if ["validate", "status"].contains(&command) && invalid > 0 {
                out.code = 1;
            }
            Ok(out)
        }
        _ => Err(error("unknown skill-forge command")),
    }
}
/// Lexical equivalent of `os.path.abspath`: collapse `.` and `..` without touching the disk.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}
/// Walk `SKILL.md` -> `references/**.md` links; returns linked labels and errors
/// (parity with `linked_references` in `scripts/validate-skills.py`).
pub(crate) fn linked_references(
    skill_dir: &Path,
    source: &str,
    skill_body: Option<&[u8]>,
) -> Result<(BTreeSet<String>, Vec<String>)> {
    let skill_dir = lexical(&std::path::absolute(skill_dir)?);
    let refs = skill_dir.join("references");
    let link = Regex::new(r"\]\(([^)#]+)(?:#[^)]+)?\)").map_err(|_| error("bad pattern"))?;
    let scheme = Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*:").map_err(|_| error("bad pattern"))?;
    let mut pending = vec![skill_dir.join("SKILL.md")];
    let (mut seen, mut linked, mut errors) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let raw = match skill_body {
            Some(body) if path == skill_dir.join("SKILL.md") => body.to_vec(),
            _ => read(&path, 4 * 1024 * 1024)?,
        };
        let text = std::str::from_utf8(&raw).map_err(|_| error("skill file is not UTF-8"))?;
        for m in link.captures_iter(text) {
            let target = &m[1];
            if scheme.is_match(target) || target.starts_with('/') {
                continue;
            }
            let candidate = lexical(&path.parent().unwrap_or(&skill_dir).join(target));
            let Ok(relative) = candidate.strip_prefix(&refs) else {
                if target.starts_with("references/") {
                    errors.push(format!("unsafe local reference: {source}/{target}"));
                }
                continue;
            };
            let label = format!(
                "references/{}",
                relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/")
            );
            linked.insert(label.clone());
            let symlinked = candidate
                .ancestors()
                .take_while(|p| p.starts_with(&skill_dir))
                .any(|p| std::fs::symlink_metadata(p).is_ok_and(|i| i.file_type().is_symlink()));
            if symlinked {
                errors.push(format!("symlink local reference: {source}/{label}"));
            } else if !candidate.is_file() {
                if !label.ends_with(".generated.md") {
                    errors.push(format!("missing local reference: {source}/{label}"));
                }
            } else if candidate.extension().is_some_and(|e| e == "md") {
                pending.push(candidate);
            }
        }
    }
    Ok((linked, errors))
}
const MAX_REFERENCE_FILES: usize = 10_000;
const MAX_REFERENCE_DEPTH: usize = 32;
/// Collect `.md` files under `dir`; every symlink entry (any name, linked or not) goes to `links`
/// and is never followed.
fn markdown_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    links: &mut Vec<PathBuf>,
) -> Result<()> {
    if depth > MAX_REFERENCE_DEPTH {
        return Err(error("references/ nests too deeply"));
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            links.push(path);
        } else if kind.is_dir() {
            markdown_files(&path, depth + 1, out, links)?;
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
        if out.len() + links.len() > MAX_REFERENCE_FILES {
            return Err(error("references/ holds too many files"));
        }
    }
    Ok(())
}
/// Reference-graph errors for one skill: broken/unsafe/symlinked links plus orphans.
/// `skill_body` replaces the on-disk `SKILL.md` for candidates not yet written.
pub(crate) fn reference_errors(
    skill_dir: &Path,
    source: &str,
    skill_body: Option<&[u8]>,
) -> Result<Vec<String>> {
    let (linked, mut errors) = linked_references(skill_dir, source, skill_body)?;
    let refs = skill_dir.join("references");
    match std::fs::symlink_metadata(&refs) {
        Ok(info) if info.file_type().is_symlink() => {
            errors.push(format!("symlink local reference: {source}/references"));
            return Ok(errors);
        }
        Ok(info) if info.is_dir() => {}
        Ok(_) => return Ok(errors),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(errors),
        Err(e) => return Err(e.into()),
    }
    let (mut files, mut links) = (Vec::new(), Vec::new());
    markdown_files(&refs, 0, &mut files, &mut links)?;
    files.sort();
    links.sort();
    let label_of = |file: &Path| {
        file.strip_prefix(skill_dir).ok().map(|relative| {
            relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        })
    };
    for link in links {
        if let Some(label) = label_of(&link) {
            let message = format!("symlink local reference: {source}/{label}");
            if !errors.contains(&message) {
                errors.push(message);
            }
        }
    }
    for file in files {
        let Ok(relative) = file.strip_prefix(skill_dir) else {
            continue;
        };
        let label = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if !label.ends_with(".generated.md") && !linked.contains(&label) {
            errors.push(format!("orphan local reference: {source}/{label}"));
        }
    }
    Ok(errors)
}
/// Fail when a skill's reference graph has any error (shared by link, add, validate, lifecycle).
pub(crate) fn check_references(
    skill_dir: &Path,
    source: &str,
    skill_body: Option<&[u8]>,
) -> Result<()> {
    let errors = reference_errors(skill_dir, source, skill_body)?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(error(errors.join("; ")))
    }
}
/// Claude Code marketplace manifest must offer exactly the enabled custom skills
/// (parity with `marketplace_errors` in `scripts/validate-skills.py`).
pub(crate) fn marketplace_errors(root: &Path) -> Vec<String> {
    let path = root.join(".claude-plugin/marketplace.json");
    if !path.is_file() {
        return vec![];
    }
    let place = ".claude-plugin/marketplace.json";
    let doc: Value = match read(&path, 1024 * 1024).and_then(|raw| json(&raw)) {
        Ok(v) => v,
        Err(e) => return vec![format!("invalid {place}: {}", e.message)],
    };
    let plugins = doc["plugins"].as_array();
    if doc["name"].as_str().is_none_or(str::is_empty)
        || !doc["owner"].is_object()
        || plugins.is_none()
    {
        return vec![format!(
            "invalid {place}: name, owner and plugins are required"
        )];
    }
    let safe = |v: &str| v.starts_with("./") && !v.split('/').any(|p| p == "..");
    let (mut found, mut offered) = (Vec::new(), BTreeSet::new());
    for plugin in plugins.into_iter().flatten() {
        let Some(items) = plugin["skills"].as_array() else {
            continue;
        };
        let name = plugin["name"].as_str().unwrap_or("");
        let source = plugin["source"].as_str().filter(|s| safe(s));
        let Some(source) = source else {
            found.push(format!(
                "{place}: plugin {name} must use a relative ./ source inside this repository"
            ));
            continue;
        };
        if plugin["strict"] != json!(false) {
            found.push(format!("{place}: plugin {name} lists skills without a plugin.json, so it needs \"strict\": false"));
        }
        if !plugin["description"].as_str().unwrap_or("").contains("oms") {
            found.push(format!(
                "{place}: plugin {name} must say its skills need the oms command"
            ));
        }
        for item in items {
            let Some(item) = item.as_str().filter(|s| safe(s)) else {
                found.push(format!(
                    "{place}: plugin {name} has an unsafe skill path: {}",
                    item.as_str().map_or(item.to_string(), str::to_owned)
                ));
                continue;
            };
            let relative = Path::new(source)
                .join(item)
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(v) => Some(v.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            if !root.join(&relative).join("SKILL.md").is_file() {
                found.push(format!(
                    "{place}: plugin {name} lists a path with no SKILL.md: {relative}"
                ));
            }
            offered.insert(relative);
        }
    }
    let manifest = match read(&root.join("skills.manifest.json"), 4 * 1024 * 1024)
        .and_then(|raw| json(&raw))
    {
        Ok(v) => v,
        Err(e) => {
            found.push(format!("invalid skills.manifest.json: {}", e.message));
            return found;
        }
    };
    let expected: BTreeSet<String> = manifest["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["enabled"] != json!(false))
        .filter_map(|e| e["source"].as_str())
        .map(|s| s.trim().to_owned())
        .filter(|s| s.starts_with("custom-skills/"))
        .collect();
    for s in expected.difference(&offered) {
        found.push(format!(
            "{place}: enabled skill is not offered by any plugin: {s}"
        ));
    }
    for s in offered.difference(&expected) {
        found.push(format!(
            "{place}: offers a skill skills.manifest.json does not enable: {s}"
        ));
    }
    found
}
pub(crate) fn doctor(raw: &[OsString], ctx: &Context<'_>) -> Result<Output> {
    Args::parse(raw, &[], &[])?.count(0)?;
    let home = home()?;
    let mut text = String::from("# oh-my-setting skill doctor\n\n");
    let mut failed = false;
    let mut codex = BTreeMap::new();
    for (label, base) in [
        ("Codex skills", ".codex/skills"),
        ("Shared agent skills", ".agents/skills"),
        ("Claude skills", ".claude/skills"),
        ("Antigravity skills", ".gemini/config/skills"),
    ] {
        let root = home.join(base);
        let mut names = BTreeMap::new();
        if root.is_dir() {
            for entry in std::fs::read_dir(&root)?.take(500) {
                let entry = entry?;
                let path = entry.path().join("SKILL.md");
                if entry.file_type()?.is_symlink() && !entry.path().exists() {
                    failed = true;
                    text.push_str(&format!("fail: dangling skill entry in {label}\n"));
                    continue;
                }
                if let Ok(raw) = read(&path, 65536)
                    && raw.len() <= 65536
                    && let Ok(meta) = frontmatter(&String::from_utf8_lossy(&raw))
                    && let Some(name) = meta.get("name")
                    && names
                        .insert(
                            name.clone(),
                            meta.get("description").cloned().unwrap_or_default(),
                        )
                        .is_some()
                {
                    failed = true;
                    text.push_str(&format!("fail: duplicate {name} in {label}\n"));
                }
            }
        }
        if base == ".codex/skills" {
            codex = names.clone();
        }
        if base == ".agents/skills" {
            for name in names.keys() {
                if codex.contains_key(name) {
                    failed = true;
                    text.push_str(&format!(
                        "fail: duplicate {name} in Codex effective skill overlay\n"
                    ));
                }
            }
        }
        let chars: usize = names.values().map(|s| s.chars().count()).sum();
        let budget = std::env::var("OMS_SKILL_LISTING_CHARS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(8000)
            .clamp(500, 1_000_000);
        text.push_str(&format!(
            "{}: {label}: {} skill(s), descriptions total {chars} characters (budget {budget})\n",
            if chars > budget { "warn" } else { "ok" },
            names.len()
        ));
        if base == ".claude/skills" {
            for (name, description) in &names {
                if description.chars().count() > 1536 {
                    text.push_str(&format!(
                        "warn: Claude listing entry exceeds 1,536 characters: {name}\n"
                    ));
                }
            }
        }
    }
    let budget = std::env::var("OMS_SKILL_WORDS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(900);
    let catalog = ctx.source.join("custom-skills");
    let mut listing_bytes = 0usize;
    let mut count = 0;
    if catalog.is_dir() {
        for entry in std::fs::read_dir(catalog)? {
            let entry = entry?;
            let path = entry.path().join("SKILL.md");
            if let Ok(raw) = read(&path, 256 * 1024) {
                let body = String::from_utf8_lossy(&raw);
                let words = body.split_whitespace().count();
                if words > budget {
                    text.push_str(&format!(
                        "warn: {} SKILL.md is {words} words (budget {budget})\n",
                        entry.file_name().to_string_lossy()
                    ));
                }
                if entry.path().join("references").is_dir() && !body.contains("references/") {
                    text.push_str("warn: references/ is not linked by SKILL.md\n");
                }
                let source = format!("custom-skills/{}", entry.file_name().to_string_lossy());
                match reference_errors(&entry.path(), &source, None) {
                    Ok(errors) => {
                        for e in errors {
                            failed = true;
                            text.push_str(&format!("fail: {e}\n"));
                        }
                    }
                    Err(_) => {
                        failed = true;
                        text.push_str(&format!("fail: unreadable skill reference in {source}\n"));
                    }
                }
                if let Ok(meta) = frontmatter(&body) {
                    listing_bytes += meta.get("description").map(String::len).unwrap_or(0);
                    count += 1;
                }
            }
        }
    }
    if let Ok(templates) = std::fs::read_dir(ctx.source.join("templates/project-skills")) {
        let mut dirs: Vec<_> = templates.flatten().filter(|e| e.path().is_dir()).collect();
        dirs.sort_by_key(|e| e.file_name());
        for entry in dirs {
            let source = format!(
                "templates/project-skills/{}",
                entry.file_name().to_string_lossy()
            );
            if !entry.path().join("SKILL.md").is_file() {
                continue;
            }
            match reference_errors(&entry.path(), &source, None) {
                Ok(errors) => {
                    for e in errors {
                        failed = true;
                        text.push_str(&format!("fail: {e}\n"));
                    }
                }
                Err(_) => {
                    failed = true;
                    text.push_str(&format!("fail: unreadable skill reference in {source}\n"));
                }
            }
        }
    }
    for e in marketplace_errors(ctx.source) {
        failed = true;
        text.push_str(&format!("fail: {e}\n"));
    }
    let rules = read(&ctx.source.join("rules/global-AGENTS.md"), LIMIT)
        .map(|v| v.len())
        .unwrap_or(0);
    text.push_str(&format!("note: always-loaded OMS text is {} bytes: global rules {rules} + {count} skill description(s) {listing_bytes}\n",rules+listing_bytes));
    let root = ctx.repo(None)?;
    let ledger = optional(&root.join(".oms/skill-admissions.jsonl"))?;
    let mut admitted = BTreeMap::new();
    for line in ledger.split(|b| *b == b'\n') {
        if let Ok(row) = json(line)
            && let Some(name) = row["name"].as_str()
        {
            admitted.insert(name.to_owned(), row);
        }
    }
    for (name, path) in local_targets(&root)? {
        match admitted.get(&name) {
            None => text.push_str(&format!(
                "warn: skill {name} unrecorded: no admission row\n"
            )),
            Some(row) => {
                if digest(&read(&path.join("SKILL.md"), 256 * 1024)?)
                    != row["skill_sha256"].as_str().unwrap_or("")
                {
                    text.push_str(&format!("warn: skill {name} changed since admission\n"));
                }
            }
        }
    }
    text.push_str(if failed {
        "skill-doctor: failed\n"
    } else {
        "skill-doctor: ok\n"
    });
    let mut output = Output::text(text);
    output.code = i32::from(failed);
    Ok(output)
}
pub(crate) fn risk(files: &[(String, Vec<u8>, bool)]) -> Value {
    let instructions=Regex::new(r"(?i)\b(curl|wget|sudo|eval|npx)\s|\b(npm|uv|cargo|pip|brew)\s+(install|add)\b|\bgit\s+clone\b").expect("static risk pattern");
    let urls = Regex::new(r#"https?://(?:[^\s/@<>"'`)\]]*@)?([A-Za-z0-9.-]+)"#)
        .expect("static URL pattern");
    let mut scripts = vec![];
    let mut fetch = vec![];
    let mut hidden = vec![];
    let mut comments = vec![];
    let mut hosts = std::collections::BTreeSet::new();
    let mut url_count = 0;
    for (path, raw, executable) in files {
        if *executable
            || [".sh", ".py", ".js", ".mjs", ".ts", ".rb", ".pl", ".ps1"]
                .iter()
                .any(|s| path.ends_with(s))
            || raw.starts_with(b"#!")
        {
            scripts.push(path.clone());
        }
        for (index, line) in String::from_utf8_lossy(raw).lines().enumerate() {
            let at = format!("{path}:{}", index + 1);
            if instructions.is_match(line) {
                fetch.push(at.clone());
            }
            if line.contains("<!--") {
                comments.push(at.clone());
            }
            if line.chars().any(|c|matches!(c as u32,0x200b..=0x200f|0x202a..=0x202e|0x2060..=0x2069|0xfeff|0xe0000..=0xe007f)){hidden.push(at);}
            for cap in urls.captures_iter(line) {
                url_count += 1;
                hosts.insert(cap[1].to_ascii_lowercase());
            }
        }
    }
    fn item(rows: Vec<String>) -> Value {
        json!({"count":rows.len(),"where":rows.into_iter().take(20).collect::<Vec<_>>()})
    }
    json!({"schema":1,"note":"review points, not a verdict: an empty list does not mean the bundle is safe, and import rules are unchanged","scripts":item(scripts),"fetch_or_run_instructions":item(fetch),"hidden_unicode":item(hidden),"html_comments":item(comments),"external_urls":{"count":url_count,"hosts":hosts.into_iter().take(20).collect::<Vec<_>>()},"allowed_tools":""})
}
