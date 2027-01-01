//! The status line of the user's own Codex, Claude Code and agy sessions: what it says, and
//! its place in their settings. Codex shows items of its own; the other two run
//! `oms statusline`, which gets the session's state as JSON.
use crate::{
    billing,
    config::Paths,
    provider::Kind,
    scrub, store,
    types::{Failure, Result},
    workspace::Overview,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

/// Whether the CLI prints its model and mode in a line of its own above this one.
fn stacked(input: &Value) -> bool {
    input["product"] == "antigravity"
}

/// `text` in the colour of what is left: yellow at a quarter, red at a tenth.
fn tinted(text: String, left: f64) -> (String, &'static str) {
    let colour = match left {
        ..=10.0 => "31",
        ..=25.0 => "33",
        _ => "",
    };
    (text, colour)
}

/// None once the window has reset: what was used says nothing about the new one.
fn window(name: &str, used: f64, resets_in: Option<i64>) -> Option<(String, &'static str)> {
    if resets_in.is_some_and(|s| s <= 0) {
        return None;
    }
    let left = 100.0 - used;
    let share = match left {
        ..=0.0 => "used up".into(),
        ..=10.0 => format!("{} left, low", billing::left(used)),
        _ => format!("{} left", billing::left(used)),
    };
    let reset = resets_in.map(|s| format!(" ({})", billing::span(s)));
    let text = format!("{name} {share}{}", reset.unwrap_or_default());
    Some(tinted(text, left))
}

/// One line, the most needed first: what does not fit `width` columns is left out from the
/// end. What the CLI did not say is left out too.
pub fn line(input: &Value, seen: &Overview, width: Option<usize>, now: i64) -> String {
    let word = |v: &Value| {
        let text = scrub::visible(v.as_str()?, false);
        let text = text.trim();
        (!text.is_empty()).then(|| text.chars().take(60).collect::<String>())
    };
    let mut parts = Vec::new();
    if !stacked(input)
        && let Some(model) = word(&input["model"]["display_name"])
    {
        let effort = word(&input["effort"]["level"]).map(|e| format!(" {e}"));
        parts.push((model + &effort.unwrap_or_default(), ""));
    }
    if let Some(used) = input["context_window"]["used_percentage"].as_f64() {
        parts.push(tinted(format!("context {used:.0}% used"), 100.0 - used));
    }
    for (key, name) in [("five_hour", "5h"), ("seven_day", "week")] {
        let limit = &input["rate_limits"][key];
        if let Some(used) = limit["used_percentage"].as_f64() {
            let reset = limit["resets_at"].as_i64().map(|at| at - now);
            parts.extend(window(name, used, reset));
        }
    }
    // Of agy's buckets the one that it names for this model.
    if let Some(bucket) = input["model"]["quota_bucket"].as_str()
        && let limit = &input["quota"][bucket]
        && let Some(left) = limit["remaining_fraction"].as_f64()
    {
        let name = match bucket.rsplit('-').next() {
            Some("weekly") => "week".into(),
            Some("5h") => "5h".into(),
            _ => scrub::visible(bucket, false),
        };
        let reset = limit["reset_in_seconds"].as_i64();
        // 0.57 is not quite that in binary, and would show as 56%.
        let used = ((1.0 - left) * 1e8).round() / 1e6;
        parts.extend(window(&name, used, reset));
    }
    let branch = seen.branch.as_ref().or(seen.commit.as_ref());
    if let Some(branch) = branch.and_then(|b| word(&b.as_str().into())) {
        let mut text = branch;
        for (sign, count) in [
            ("+", seen.added),
            ("-", seen.deleted),
            ("↑", seen.ahead),
            ("↓", seen.behind),
        ] {
            if let Some(count) = count.filter(|n| *n > 0) {
                text += &format!(" {sign}{count}");
            }
        }
        parts.push((text, ""));
    }
    if seen.conflicts > 0 {
        parts.push((format!("{} in conflict", seen.conflicts), "31"));
    }
    let folder = folder(input).and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned()));
    if let Some(name) = seen.name.clone().or(folder)
        && let Some(name) = word(&name.into())
    {
        parts.push((name, ""));
    }
    let mut room = width.unwrap_or(usize::MAX);
    let mut out = String::new();
    for (text, colour) in parts {
        let gap = if out.is_empty() { "" } else { " · " };
        // Wide scripts take two columns.
        let cols: usize = text
            .chars()
            .map(|c| 1 + usize::from(c >= '\u{1100}' && !('\u{2000}'..'\u{2e80}').contains(&c)))
            .sum();
        let Some(rest) = room.checked_sub(cols + gap.chars().count()) else {
            break;
        };
        room = rest;
        out += gap;
        out += &match colour {
            "" => text,
            colour => format!("\x1b[{colour}m{text}\x1b[0m"),
        };
    }
    out
}

/// The folder the session works in.
pub fn folder(input: &Value) -> Option<&Path> {
    let dir = input["workspace"]["current_dir"].as_str();
    dir.or(input["cwd"].as_str()).map(Path::new)
}

/// The columns it may fill. Claude Code says the terminal's in `COLUMNS`, agy in the JSON; two
/// on either side stay free.
pub fn width(input: &Value, columns: Option<&str>) -> Option<usize> {
    let said = input["terminal_width"].as_u64().map(|n| n as usize);
    let all = said.or_else(|| columns?.parse().ok());
    all.filter(|n| *n > 0).map(|n| n.saturating_sub(4))
}

/// One CLI's settings file and the text OMS puts in it.
struct Place {
    file: PathBuf,
    text: String,
}

const CODEX: &str = "status_line = [\"model-with-reasoning\", \"context-used\", \"five-hour-limit\", \
                     \"weekly-limit\", \"git-branch\", \"branch-changes\", \"project-name\"]";

fn places(program: &Path) -> Result<Vec<Place>> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let home = var("HOME").ok_or_else(|| Failure::invalid("set HOME"))?;
    let own = |kind: Kind, name: &str| {
        let set = var(kind.home_env()).filter(|p| p.is_absolute());
        set.unwrap_or_else(|| home.join(name))
    };
    let program = program
        .to_str()
        .ok_or_else(|| Failure::invalid("the path of oms is not UTF-8"))?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    let program = match program.chars().all(plain) {
        true => program.into(),
        false => format!("'{}'", program.replace('\'', r"'\''")),
    };
    let command = Value::from(format!("{program} statusline"));
    // As both CLIs write their settings, so that it stays the same text when they do.
    let block = |more: &str| {
        format!(
            "\"statusLine\": {{\n    \"type\": \"command\",\n    \"command\": {command}{more}\n  }}"
        )
    };
    Ok(vec![
        Place {
            file: own(Kind::Codex, ".codex").join("config.toml"),
            text: CODEX.into(),
        },
        Place {
            file: own(Kind::Claude, ".claude").join("settings.json"),
            text: block(""),
        },
        Place {
            file: home.join(".gemini/antigravity-cli/settings.json"),
            text: block(",\n    \"stack_with_default\": true"),
        },
    ])
}

fn is_toml(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "toml")
}

/// A settings file as a value without its status line, and that.
fn parsed(file: &Path, text: &str) -> Option<(Value, Option<Value>)> {
    if is_toml(file) {
        let mut all = serde_json::to_value(text.parse::<toml::Table>().ok()?).ok()?;
        let Some(tui) = all.get_mut("tui") else {
            return Some((all, None));
        };
        let line = tui.as_object_mut()?.remove("status_line");
        if tui.as_object()?.is_empty() {
            all.as_object_mut()?.remove("tui");
        }
        return Some((all, line));
    }
    let mut all: Value = match text.trim() {
        "" => serde_json::json!({}),
        text => serde_json::from_str(text).ok()?,
    };
    let line = all.as_object_mut()?.remove("statusLine");
    Some((all, line))
}

/// The status line that `block` puts in a file of this kind.
fn meant(file: &Path, block: &str) -> Option<Value> {
    parsed(file, &with(file, "", block))?.1
}

/// `text` with `block` in it, for a file without a status line.
fn with(file: &Path, text: &str, block: &str) -> String {
    if is_toml(file) {
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            at += line.len();
            if line.split('#').next().is_some_and(|l| l.trim() == "[tui]") {
                let gap = if line.ends_with('\n') { "" } else { "\n" };
                return format!("{}{gap}{block}\n{}", &text[..at], &text[at..]);
            }
        }
        let gap = match text {
            "" => "",
            t if t.ends_with('\n') => "\n",
            _ => "\n\n",
        };
        return format!("{text}{gap}[tui]\n{block}\n");
    }
    let Some((head, rest)) = text.split_once('{') else {
        return format!("{{\n  {block}\n}}\n");
    };
    match rest.trim_start() {
        end if end.starts_with('}') => format!("{head}{{\n  {block}\n{end}"),
        _ => format!("{head}{{\n  {block},{rest}"),
    }
}

/// Where in `text` the status line `value` stands, however it is laid out.
fn span(file: &Path, text: &str, value: &Value) -> Result<Range<usize>> {
    found(file, text, value).ok_or_else(by_hand)
}

fn found(file: &Path, text: &str, value: &Value) -> Option<Range<usize>> {
    if is_toml(file) {
        let mut at = 0;
        return text.split_inclusive('\n').find_map(|line| {
            let start = at;
            at += line.len();
            // Up to the end of the list: a comment behind it is the user's.
            line.match_indices(']').find_map(|(end, _)| {
                let one = line[..=end].parse::<toml::Table>().ok()?;
                let one = serde_json::to_value(one.get("status_line")?).ok()?;
                (one == *value).then_some(start..start + end + 1)
            })
        });
    }
    let key = "\"statusLine\"";
    text.match_indices(key).find_map(|(at, _)| {
        let rest = text[at + key.len()..].trim_start().strip_prefix(':')?;
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let found = values.next()?.ok()? == *value;
        found.then(|| at..text.len() - rest.len() + values.byte_offset())
    })
}

/// `text` without what stands `at` a place, and the comma or line end that goes with it.
fn without(file: &Path, text: &str, at: Range<usize>) -> String {
    let (before, after) = (&text[..at.start], &text[at.end..]);
    if is_toml(file) {
        let after = after.strip_prefix('\r').unwrap_or(after);
        return format!("{before}{}", after.strip_prefix('\n').unwrap_or(after));
    }
    let before = before.trim_end();
    match after.trim_start().strip_prefix(',') {
        Some(after) => format!("{before}{after}"),
        None => format!("{}{after}", before.strip_suffix(',').unwrap_or(before)),
    }
}

/// Whether only the status line differs between two texts, and is `line` in the new one.
fn checked(file: &Path, old: &str, new: &str, line: Option<&Value>) -> Result<()> {
    match (parsed(file, old), parsed(file, new)) {
        (Some((old, _)), Some((new, now))) if old == new && now.as_ref() == line => Ok(()),
        _ => Err(by_hand()),
    }
}

fn by_hand() -> Failure {
    Failure::invalid("OMS cannot edit its form; change the status line by hand")
}

/// The file behind `file`, which may be a link, if it can be replaced.
fn target(file: &Path) -> Result<PathBuf> {
    let real = match fs::canonicalize(file) {
        Ok(real) => real,
        Err(_) if fs::symlink_metadata(file).is_ok() => {
            return Err(Failure::invalid("it is a link to nothing"));
        }
        Err(_) => return Ok(file.into()),
    };
    if fs::metadata(&real)?.permissions().readonly() {
        return Err(Failure::invalid("it is read-only"));
    }
    Ok(real)
}

/// Puts `new` in place of `old`, which must still be there, with the mode that the file has.
fn write(real: &Path, old: Option<&str>, new: &str) -> Result<()> {
    if read(real)?.as_deref() != old {
        return Err(Failure::invalid("it changed at the same time"));
    }
    let mode = fs::metadata(real).ok().map(|m| m.permissions());
    store::write_atomic(real, new.as_bytes())?;
    if let Some(mode) = mode {
        fs::set_permissions(real, mode)?;
    }
    Ok(())
}

fn read(file: &Path) -> Result<Option<String>> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Which text OMS put in which file. A status line that is not in here is the user's.
type Record = BTreeMap<PathBuf, String>;

fn record(paths: &Paths) -> PathBuf {
    paths.state.join("statuslines.json")
}

fn recorded(paths: &Paths) -> Result<Record> {
    let Some(text) = read(&record(paths))? else {
        return Ok(Record::new());
    };
    serde_json::from_str(&text)
        .map_err(|e| Failure::invalid(format!("{}: {e}", record(paths).display())))
}

fn keep(paths: &Paths, ours: &Record) -> Result<()> {
    if ours.is_empty() {
        return match fs::remove_file(record(paths)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    fs::create_dir_all(&paths.state)?;
    store::write_atomic(
        &record(paths),
        &serde_json::to_vec_pretty(ours).unwrap_or_default(),
    )
}

/// Gives each CLI of this user that has none a status line, and says what became of each.
/// One the user set, changed or took out again stays as it is.
pub fn set(paths: &Paths, program: &Path, preview: bool) -> Result<Vec<String>> {
    let mut ours = recorded(paths)?;
    let mut said = Vec::new();
    for Place { file, text } in places(program)? {
        if !file.parent().is_some_and(Path::is_dir) {
            continue;
        }
        let one = || -> Result<&str> {
            let old = read(&file)?;
            let now = old.as_deref().unwrap_or_default();
            let line = parsed(&file, now).ok_or_else(by_hand)?.1;
            let mine = ours.get(&file).and_then(|t| meant(&file, t));
            let wanted = meant(&file, &text);
            let new = match (&mine, &line) {
                (Some(mine), Some(line)) if mine == line => {
                    if wanted.as_ref() == Some(line) {
                        return Ok("already set");
                    }
                    let at = span(&file, now, line)?;
                    format!("{}{text}{}", &now[..at.start], &now[at.end..])
                }
                (_, Some(_)) => return Ok("yours; left alone"),
                (Some(_), None) => return Ok("taken out by you; left alone"),
                (None, None) => with(&file, now, &text),
            };
            checked(&file, now, &new, wanted.as_ref())?;
            let real = target(&file)?;
            if preview {
                return Ok("would be set");
            }
            // On record first: a line that is not there would pass for the user's.
            let before = ours.insert(file.clone(), text);
            let done = keep(paths, &ours).and_then(|()| write(&real, old.as_deref(), &new));
            if done.is_err() {
                match before {
                    Some(text) => ours.insert(file.clone(), text),
                    None => ours.remove(&file),
                };
                // Without a change of the settings the old record is as good.
                let _ = keep(paths, &ours);
            }
            done.map(|()| "set")
        };
        said.push(told(&file, one()));
    }
    Ok(said)
}

/// Takes out what [`set`] put in, where it is still the same.
pub fn unset(paths: &Paths, preview: bool) -> Result<Vec<String>> {
    let mut said = Vec::new();
    let mut left = Record::new();
    let ours = recorded(paths)?;
    if !preview {
        // Nothing is taken out unless that can be put on record.
        keep(paths, &ours)?;
    }
    for (file, text) in ours {
        let one = || -> Result<&str> {
            let old = read(&file)?;
            let now = old.as_deref().unwrap_or_default();
            let line = parsed(&file, now).ok_or_else(by_hand)?.1;
            let Some(line) = line.filter(|l| Some(l) == meant(&file, &text).as_ref()) else {
                return Ok("changed since; left alone");
            };
            let new = without(&file, now, span(&file, now, &line)?);
            checked(&file, now, &new, None)?;
            let real = target(&file)?;
            if !preview {
                write(&real, old.as_deref(), &new)?;
            }
            Ok(if preview {
                "would be removed"
            } else {
                "removed"
            })
        };
        let done = one();
        let failed = done.is_err();
        said.push(told(&file, done));
        if failed {
            left.insert(file, text);
        }
    }
    if !preview {
        keep(paths, &left)?;
    }
    Ok(said)
}

fn told(file: &Path, done: Result<&str>) -> String {
    let what = done.map_or_else(|e| format!("left alone: {}", e.message), Into::into);
    format!("{}: status line {what}", file.display())
}
