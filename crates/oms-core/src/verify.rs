//! The checks a project declares, found in its own files and never run here: Cargo,
//! package.json scripts, pyproject and pytest, Makefile and justfile targets, CI
//! workflow steps and the commands its agent instructions name. The model picks
//! which to run; this module only finds them, with where each was found.
use crate::{
    scrub,
    store::Store,
    types::{Action, Failure, FailureKind, Result},
    workspace,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Files listed and read at most, and bytes of each.
const MOST_LISTED: usize = 50_000;
const MOST_FILES: usize = 200;
const MOST_BYTES: u64 = 256 * 1024;
/// Checks returned at most, and files named for each.
const MOST_CHECKS: usize = 60;
const MOST_SOURCES: usize = 8;
/// Characters of one command; a longer one is skipped, never cut.
const MOST_COMMAND: usize = 300;
/// Directories below the top that are searched.
const DEPTH: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Formatting, linting, type checks.
    Quick,
    /// One package of several, or what the project calls a check of changed files.
    Affected,
    /// The whole suite, a CI step or a gate.
    Full,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub command: String,
    /// Where to run it, relative to the top of the project; `.` for the top.
    pub dir: String,
    pub level: Level,
    /// Whether a file names it as a check: a script or target named like one, a CI step,
    /// or an instruction that says when to run it. Otherwise it is inferred from a
    /// manifest or a bare mention. The level comes from the words either way.
    pub declared: bool,
    /// `path:line` of each file that names it, the first first.
    pub sources: Vec<String>,
    /// Seconds the same command took when it last succeeded as a job here; unknown otherwise.
    pub last_seconds: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub checks: Vec<Check>,
    /// What was not read or not listed, and why.
    pub skipped: Vec<String>,
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
}

/// What a name or a command checks, by its whole words.
fn kind(text: &str) -> Option<Level> {
    const QUICK: [&str; 15] = [
        "fmt",
        "format",
        "lint",
        "clippy",
        "typecheck",
        "tsc",
        "types",
        "ruff",
        "mypy",
        "eslint",
        "prettier",
        "black",
        "vet",
        "style",
        "stylelint",
    ];
    const FULL: [&str; 14] = [
        "test", "tests", "pytest", "spec", "specs", "verify", "check", "checks", "e2e", "vitest",
        "jest", "tox", "nox", "gate",
    ];
    let all: Vec<String> = words(text).collect();
    let any = |set: &[&str]| all.iter().any(|w| set.contains(&w.as_str()));
    if any(&QUICK) {
        Some(Level::Quick)
    } else if any(&FULL) {
        Some(Level::Full)
    } else {
        None
    }
}

/// A script or target's name: `ci` counts there, not inside a command (`npm ci`).
fn named(name: &str, nested: bool) -> Option<Level> {
    let level = kind(name).or((name == "ci").then_some(Level::Full))?;
    // A package's own suite, below the top, is one of several.
    Some(if nested && level == Level::Full {
        Level::Affected
    } else {
        level
    })
}

fn join(dir: &str, name: &str) -> String {
    match (dir, name) {
        ("", n) | (n, "") => n.to_string(),
        (d, n) => format!("{d}/{n}"),
    }
}

/// `crates/*` matches `crates/a`; a `*` within a part matches what is around it.
fn matches(pattern: &str, path: &str) -> bool {
    let (pattern, path): (Vec<&str>, Vec<&str>) =
        (pattern.split('/').collect(), path.split('/').collect());
    pattern.len() == path.len()
        && pattern
            .iter()
            .zip(&path)
            .all(|(p, s)| match p.split_once('*') {
                None => p == s,
                Some((a, b)) => s.len() >= a.len() + b.len() && s.starts_with(a) && s.ends_with(b),
            })
}

/// Programs that run checks, and whether one is a check without arguments.
const RUNNERS: [(&str, bool); 22] = [
    ("cargo", false),
    ("npm", false),
    ("pnpm", false),
    ("yarn", false),
    ("bun", false),
    ("npx", false),
    ("node", false),
    ("pytest", true),
    ("python", false),
    ("python3", false),
    ("uv", false),
    ("poetry", false),
    ("tox", true),
    ("make", false),
    ("just", false),
    ("go", false),
    ("ruff", false),
    ("mypy", true),
    ("bash", false),
    ("sh", false),
    ("nox", true),
    ("deno", false),
];

struct Finder<'a> {
    root: &'a Path,
    files: &'a [String],
    checks: Vec<Check>,
    skipped: Vec<String>,
}

impl Finder<'_> {
    fn add(&mut self, dir: &str, command: &str, level: Level, declared: bool, source: String) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        if command.chars().count() > MOST_COMMAND {
            self.skipped.push(format!(
                "{source}: a command longer than {MOST_COMMAND} characters"
            ));
            return;
        }
        // Repository text: secrets are hidden once, here, and control characters dropped.
        let command: String = scrub::redact(command)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let dir = if dir.is_empty() { "." } else { dir };
        match self
            .checks
            .iter_mut()
            .find(|c| c.command == command && c.dir == dir)
        {
            Some(known) => {
                // What a file declares wins over what a manifest implies, whichever came first.
                if declared && !known.declared {
                    (known.level, known.declared) = (level, true);
                }
                if known.sources.len() < MOST_SOURCES {
                    known.sources.push(source);
                }
            }
            None => self.checks.push(Check {
                command,
                dir: dir.into(),
                level,
                declared,
                sources: vec![source],
                last_seconds: None,
            }),
        }
    }

    /// A file's text, unless it is behind a link, too large or not text.
    fn read(&mut self, path: &str) -> Option<String> {
        let meta = workspace::found(self.root, Path::new(path))?;
        if !meta.is_file() {
            return None;
        }
        if meta.len() > MOST_BYTES {
            self.skipped
                .push(format!("{path}: larger than {} KiB", MOST_BYTES / 1024));
            return None;
        }
        match std::fs::read_to_string(self.root.join(path)) {
            Ok(text) => Some(text),
            Err(e) => {
                self.skipped.push(format!("{path}: {e}"));
                None
            }
        }
    }

    fn has(&self, path: &str) -> bool {
        self.files.iter().any(|f| f == path)
    }

    /// A project file that can run, inside the project.
    fn runnable(&self, path: &str) -> bool {
        self.has(path)
            && workspace::found(self.root, Path::new(path))
                .is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }

    /// Whether `command` starts with a program that runs checks or with a project file
    /// that can run (or one a shell runs), so that prose naming a file is not taken for one.
    fn command(&self, dir: &str, command: &str) -> bool {
        let mut parts = command.split_whitespace();
        let program = parts.next().unwrap_or("");
        let alone = parts.clone().next().is_none();
        let shell = program == "bash" || program == "sh";
        let script = if shell {
            parts.next().filter(|p| p.contains('/'))
        } else {
            Some(program).filter(|p| p.contains('/'))
        };
        match script {
            Some(file) => {
                let file = join(dir, file.trim_start_matches("./"));
                if shell {
                    self.has(&file)
                } else {
                    self.runnable(&file)
                }
            }
            None => RUNNERS
                .iter()
                .any(|(r, bare)| *r == program && (*bare || !alone)),
        }
    }

    /// `top` is the directory of the workspace or package this manifest belongs to.
    fn cargo(&mut self, path: &str, top: &str, manifest: &toml::Table, text: &str) {
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        if dir == top {
            let workspace = manifest.contains_key("workspace");
            let all = if workspace { " --workspace" } else { "" };
            let at = format!(
                "{path}:{}",
                line_of(
                    text,
                    if workspace {
                        "[workspace]"
                    } else {
                        "[package]"
                    }
                )
            );
            self.add(top, "cargo fmt --check", Level::Quick, false, at.clone());
            let clippy = format!("cargo clippy{all} --all-targets");
            self.add(top, &clippy, Level::Quick, false, at.clone());
            self.add(top, &format!("cargo test{all}"), Level::Full, false, at);
        } else if let Some(name) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
        {
            let at = format!("{path}:{}", line_of(text, "name"));
            let test = format!("cargo test -p {name}");
            self.add(top, &test, Level::Affected, false, at);
        }
    }

    fn node(&mut self, path: &str, dir: &str, text: &str) {
        let Ok(manifest) = serde_json::from_str::<serde_json::Value>(text) else {
            self.skipped.push(format!("{path}: not valid JSON"));
            return;
        };
        let Some(scripts) = manifest.get("scripts").and_then(|s| s.as_object()) else {
            return;
        };
        let lock = |name: &str| self.has(&join(dir, name)) || self.has(name);
        let runner = if lock("pnpm-lock.yaml") {
            "pnpm"
        } else if lock("yarn.lock") {
            "yarn"
        } else if lock("bun.lock") || lock("bun.lockb") {
            "bun"
        } else {
            "npm"
        };
        for name in scripts.keys() {
            let Some(level) = named(name, !dir.is_empty()) else {
                continue;
            };
            let command = match (runner, name.as_str()) {
                (_, "test") => format!("{runner} test"),
                ("npm" | "bun", _) => format!("{runner} run {name}"),
                _ => format!("{runner} {name}"),
            };
            let at = format!("{path}:{}", line_of(text, &format!("\"{name}\"")));
            self.add(dir, &command, level, true, at);
        }
    }

    fn python(&mut self, path: &str, dir: &str, text: &str) {
        let Ok(manifest) = toml::from_str::<toml::Table>(text) else {
            self.skipped.push(format!("{path}: not valid TOML"));
            return;
        };
        let run = if self.has(&join(dir, "uv.lock")) {
            "uv run "
        } else if self.has(&join(dir, "poetry.lock")) {
            "poetry run "
        } else {
            ""
        };
        let tool = manifest.get("tool").and_then(|t| t.as_table());
        let tool_has = |name: &str| tool.is_some_and(|t| t.contains_key(name));
        let pytest = tool_has("pytest")
            || text.contains("pytest")
            || self.has(&join(dir, "conftest.py"))
            || self.has(&join(dir, "pytest.ini"));
        if pytest {
            let level = if dir.is_empty() {
                Level::Full
            } else {
                Level::Affected
            };
            let source = format!("{path}:{}", line_of(text, "pytest"));
            self.add(
                dir,
                &format!("{run}pytest"),
                level,
                tool_has("pytest"),
                source,
            );
        }
        if tool_has("ruff") {
            let source = format!("{path}:{}", line_of(text, "[tool.ruff"));
            self.add(
                dir,
                &format!("{run}ruff check ."),
                Level::Quick,
                true,
                source,
            );
        }
        if tool_has("mypy") {
            let source = format!("{path}:{}", line_of(text, "[tool.mypy"));
            self.add(dir, &format!("{run}mypy ."), Level::Quick, true, source);
        }
    }

    /// Targets of a Makefile (`make`) or recipes of a justfile (`just`) named like a check.
    fn targets(&mut self, path: &str, dir: &str, text: &str, runner: &str) {
        for (n, line) in text.lines().enumerate() {
            if line.starts_with([' ', '\t', '#', '.']) {
                continue;
            }
            let Some((head, rest)) = line.split_once(':') else {
                continue;
            };
            // `NAME := value`, `NAME ::= value` and, in a Makefile, `NAME = a:b` set variables;
            // a justfile recipe's parameters may have defaults (`name x='y':`).
            if rest.starts_with('=')
                || rest.starts_with(":=")
                || (runner == "make" && head.contains('='))
            {
                continue;
            }
            // A justfile recipe may take parameters; a Makefile rule may name several targets.
            let name = head.trim().trim_start_matches('@');
            let name = name.split_whitespace().next().unwrap_or("");
            let plain = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
            if !plain || ["set", "alias", "export", "import", "mod"].contains(&name) {
                continue;
            }
            let Some(level) = named(name, !dir.is_empty()) else {
                continue;
            };
            let source = format!("{path}:{}", n + 1);
            self.add(dir, &format!("{runner} {name}"), level, true, source);
        }
    }

    /// The commands of a GitHub workflow's `run:` steps that look like checks, one by one,
    /// in the step's `working-directory` and after a plain `cd`.
    fn workflow(&mut self, path: &str, text: &str) {
        let lines: Vec<&str> = text.lines().collect();
        let indent = |l: &str| l.len() - l.trim_start().len();
        // The column of a line's key: after `- ` for the first key of a list item.
        let key = |l: &str| {
            indent(l)
                + if l.trim_start().starts_with("- ") {
                    2
                } else {
                    0
                }
        };
        let mut n = 0;
        while n < lines.len() {
            let line = lines[n];
            let body = line.trim_start().trim_start_matches("- ").trim_start();
            let Some(value) = body.strip_prefix("run:") else {
                n += 1;
                continue;
            };
            let (col, value) = (key(line), value.trim());
            let mut steps: Vec<(usize, String)> = Vec::new();
            n += 1;
            if value.starts_with(['|', '>']) {
                while n < lines.len()
                    && (lines[n].trim().is_empty() || indent(lines[n]) > indent(line))
                {
                    steps.push((n + 1, lines[n].trim().to_string()));
                    n += 1;
                }
            } else {
                steps.push((n, value.trim_matches(['"', '\'']).to_string()));
            }
            // The step's other keys: back to its `- `, on until the next item.
            let mut first = n - 1;
            while first > 0
                && !(lines[first].trim_start().starts_with("- ") && key(lines[first]) == col)
            {
                if !lines[first].trim().is_empty() && key(lines[first]) < col {
                    break;
                }
                first -= 1;
            }
            let mut last = n;
            while last < lines.len()
                && (lines[last].trim().is_empty() || indent(lines[last]) >= col)
            {
                last += 1;
            }
            let mut dir = lines[first..last]
                .iter()
                .filter(|l| key(l) == col)
                .find_map(|l| {
                    let l = l.trim_start().trim_start_matches("- ");
                    l.strip_prefix("working-directory:")
                })
                .map(|d| d.trim().trim_matches(['"', '\'']).to_string())
                .unwrap_or_default();
            let (mut pending, mut from) = (String::new(), 0);
            for (at, step) in steps {
                if step.is_empty() || step.starts_with('#') {
                    continue;
                }
                if pending.is_empty() {
                    from = at;
                }
                if let Some(more) = step.strip_suffix('\\') {
                    pending.push_str(more.trim_end());
                    pending.push(' ');
                    continue;
                }
                let mut command = std::mem::take(&mut pending) + &step;
                if let Some(rest) = command.strip_prefix("cd ") {
                    let (to, then) = rest.split_once(" && ").unwrap_or((rest, ""));
                    let to = to.trim().trim_matches(['"', '\'']);
                    if to.is_empty()
                        || to.starts_with(['/', '$', '~'])
                        || to.contains("..")
                        || to.contains(' ')
                    {
                        break;
                    }
                    dir = join(
                        dir.trim_end_matches('/'),
                        to.trim_start_matches("./").trim_end_matches('/'),
                    );
                    command = then.to_string();
                }
                let dir = dir
                    .trim_start_matches("./")
                    .trim_end_matches('/')
                    .to_string();
                if !self.command(&dir, &command) {
                    continue;
                }
                let build = words(&command).any(|w| w == "build");
                let level = kind(&command)
                    .or(build.then_some(Level::Full))
                    .map(|level| {
                        let scoped =
                            command.contains("--affected") || command.contains("--changed");
                        if scoped { Level::Affected } else { level }
                    });
                if let Some(level) = level {
                    self.add(&dir, &command, level, true, format!("{path}:{from}"));
                }
            }
        }
    }

    /// Commands that agent instructions name in backticks or code blocks.
    fn instructions(&mut self, path: &str, dir: &str, text: &str) {
        let mut fenced = false;
        for (n, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            let spans: Vec<&str> = if fenced {
                vec![line.trim().trim_start_matches("$ ")]
            } else {
                line.split('`').skip(1).step_by(2).collect()
            };
            for span in spans {
                let span = span.trim();
                // Placeholders such as `[--seed]` or `<file>` are a usage line, not a command.
                if span.contains(['[', '<']) || !self.command(dir, span) {
                    continue;
                }
                // The command's own words first, then the sentence's: `npm install` before
                // anything else is no check, `cargo fmt --check` before committing stays quick.
                let around = line.replace(span, " ");
                let around: Vec<String> = words(&around).collect();
                let near = |set: &[&str]| around.iter().any(|w| set.contains(&w.as_str()));
                let must = line.to_ascii_lowercase().contains("must pass");
                let scoped = span.contains("--affected") || span.contains("--changed");
                let declared = scoped || must || near(&["quick", "fast", "full", "gate", "before"]);
                let level = if scoped {
                    Level::Affected
                } else if let Some(level) = kind(span) {
                    level
                } else if must && near(&["quick", "fast"]) {
                    Level::Quick
                } else if must {
                    Level::Full
                } else {
                    continue;
                };
                self.add(dir, span, level, declared, format!("{path}:{}", n + 1));
            }
        }
    }
}

fn line_of(text: &str, needle: &str) -> usize {
    text.lines()
        .position(|l| l.contains(needle))
        .map_or(1, |n| n + 1)
}

/// The top of the project and its tracked and new files, or `cwd` and its own files
/// outside Git; and whether the list was cut.
async fn files(cwd: &Path) -> (PathBuf, Vec<String>, bool) {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
    let args = ["rev-parse", "--show-toplevel"];
    if let Ok(top) = workspace::git(cwd, &args, &[]).await {
        let top = real(Path::new(top.trim_end()));
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ];
        if let Ok(listed) = workspace::git(&top, &args, &[]).await {
            let mut all: Vec<String> = listed
                .split('\0')
                .filter(|f| !f.is_empty())
                .take(MOST_LISTED + 1)
                .map(str::to_string)
                .collect();
            let cut = all.len() > MOST_LISTED;
            all.truncate(MOST_LISTED);
            return (top, all, cut);
        }
    }
    let top = real(cwd);
    let mut all: Vec<String> = Vec::new();
    for dir in ["", ".github/workflows"] {
        if let Ok(entries) = std::fs::read_dir(top.join(dir)) {
            for e in entries.flatten().take(1000) {
                all.push(join(dir, &e.file_name().to_string_lossy()));
            }
        }
    }
    all.sort();
    (top, all, false)
}

/// Finds the checks of the project whose files are `files`. It reads them: call it off
/// the async workers, through [`discover`].
fn find(store: &Store, top: &Path, files: &[String]) -> Found {
    let mut f = Finder {
        root: top,
        files,
        checks: Vec::new(),
        skipped: Vec::new(),
    };
    let ignored = [
        "node_modules/",
        "fixtures/",
        "testdata/",
        "vendor/",
        "examples/",
        "target/",
    ];
    let wanted: Vec<&String> = files
        .iter()
        .filter(|path| {
            let name = path.rsplit('/').next().unwrap_or(path);
            let manifest = matches!(
                name,
                "Cargo.toml"
                    | "package.json"
                    | "pyproject.toml"
                    | "Makefile"
                    | "makefile"
                    | "GNUmakefile"
                    | "justfile"
                    | "Justfile"
                    | ".justfile"
                    | "AGENTS.md"
                    | "PROJECT.md"
            );
            let workflow = path.starts_with(".github/workflows/")
                && (path.ends_with(".yml") || path.ends_with(".yaml"));
            let near =
                path.matches('/').count() <= DEPTH && !ignored.iter().any(|i| path.contains(i));
            (manifest && near) || workflow
        })
        .collect();
    if wanted.len() > MOST_FILES {
        let more = wanted.len() - MOST_FILES;
        f.skipped.push(format!(
            "{more} more files that may name checks (at most {MOST_FILES} are read)"
        ));
    }
    let wanted = &wanted[..wanted.len().min(MOST_FILES)];
    // Each Cargo.toml read once: a nested one belongs to the nearest one above it, and
    // counts only as a member of that workspace.
    let mut cargo: HashMap<String, (toml::Table, String)> = HashMap::new();
    for path in wanted
        .iter()
        .filter(|p| p.rsplit('/').next() == Some("Cargo.toml"))
    {
        let Some(text) = f.read(path) else { continue };
        match toml::from_str::<toml::Table>(&text) {
            Ok(manifest) => drop(cargo.insert(path.to_string(), (manifest, text))),
            Err(_) => f.skipped.push(format!("{path}: not valid TOML")),
        }
    }
    for path in wanted {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name == "Cargo.toml" {
            let Some((manifest, text)) = cargo.get(path.as_str()) else {
                continue;
            };
            let mut above = Path::new(dir)
                .ancestors()
                .skip(1)
                .map(|a| a.to_string_lossy().into_owned());
            let owner = above.find_map(|a| cargo.get(&join(&a, "Cargo.toml")).map(|m| (a, m)));
            let top = match owner {
                None => dir.to_string(),
                Some((owner, (workspace, _))) => {
                    let inside = dir
                        .strip_prefix(&owner)
                        .unwrap_or(dir)
                        .trim_start_matches('/');
                    let members = workspace
                        .get("workspace")
                        .and_then(|w| w.get("members"))
                        .and_then(|m| m.as_array());
                    let member = members.is_some_and(|all| {
                        all.iter()
                            .filter_map(|m| m.as_str())
                            .any(|m| matches(m.trim_end_matches('/'), inside))
                    });
                    if !member {
                        continue;
                    }
                    owner
                }
            };
            f.cargo(path, &top, manifest, text);
            continue;
        }
        let Some(text) = f.read(path) else { continue };
        match name {
            "package.json" => f.node(path, dir, &text),
            "pyproject.toml" => f.python(path, dir, &text),
            "Makefile" | "makefile" | "GNUmakefile" => f.targets(path, dir, &text, "make"),
            "justfile" | "Justfile" | ".justfile" => f.targets(path, dir, &text, "just"),
            "AGENTS.md" | "PROJECT.md" => f.instructions(path, dir, &text),
            _ => f.workflow(path, &text),
        }
    }
    // How long the same command took when it last ran as a job in the same place.
    let mut last: HashMap<(PathBuf, String), (i64, i64)> = HashMap::new();
    for run in store.list().unwrap_or_default() {
        let (Some(start), Some(end)) = (run.started_at, run.finished_at) else {
            continue;
        };
        // A failed or cancelled run says nothing of what a whole run costs.
        if run.action != Action::Job || run.status != crate::types::RunStatus::Succeeded {
            continue;
        }
        let place = std::fs::canonicalize(&run.cwd).unwrap_or_else(|_| run.cwd.clone().into());
        let key = (place, run.task.trim().to_string());
        if last.get(&key).is_none_or(|(at, _)| *at < end) {
            last.insert(key, (end, end - start));
        }
    }
    for check in &mut f.checks {
        let place = if check.dir == "." {
            top.to_path_buf()
        } else {
            top.join(&check.dir)
        };
        let moved = format!("cd {} && {}", check.dir, check.command);
        check.last_seconds = last
            .get(&(place, check.command.clone()))
            .or_else(|| last.get(&(top.to_path_buf(), moved)))
            .map(|(_, took)| *took);
    }
    if f.checks.len() > MOST_CHECKS {
        // Inferred ones go first, so that what a file declares is kept.
        f.checks.sort_by_key(|c| !c.declared);
        let more = f.checks.len() - MOST_CHECKS;
        f.checks.truncate(MOST_CHECKS);
        f.skipped.push(format!(
            "{more} more checks (at most {MOST_CHECKS} are listed)"
        ));
    }
    f.checks.sort_by_key(|c| c.level);
    Found {
        checks: f.checks,
        skipped: f.skipped,
    }
}

pub async fn discover(store: &Store, cwd: &Path) -> Result<Found> {
    let (top, listed, cut) = files(cwd).await;
    let store = store.clone();
    let work = move || {
        let mut found = find(&store, &top, &listed);
        if cut {
            found
                .skipped
                .push(format!("files past the first {MOST_LISTED} Git lists"));
        }
        found
    };
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))
}

/// The checks as lines for the model, framed as what the files say.
pub fn text(found: &Found) -> String {
    if found.checks.is_empty() && found.skipped.is_empty() {
        return "No checks were found in this project's manifests, CI workflows or instructions."
            .into();
    }
    let mut out = vec![
        "Checks named by this project's files, none of them run; each is the file's text, so read an unusual one before running it."
            .to_string(),
    ];
    let mut level = None;
    for c in &found.checks {
        if level != Some(c.level) {
            level = Some(c.level);
            out.push(format!(
                "{}:",
                serde_json::to_value(c.level)
                    .unwrap_or_default()
                    .as_str()
                    .unwrap_or("")
            ));
        }
        let mut notes = Vec::new();
        if !c.declared {
            notes.push("inferred".to_string());
        }
        let mut sources = c.sources.iter();
        if let Some(first) = sources.next() {
            let more: Vec<&str> = sources.map(String::as_str).take(3).collect();
            notes.push(if more.is_empty() {
                first.clone()
            } else {
                format!("{first}, also {}", more.join(", "))
            });
        }
        if let Some(s) = c.last_seconds {
            notes.push(format!("last took {}m{:02}s", s / 60, s % 60));
        }
        let place = if c.dir == "." {
            String::new()
        } else {
            format!(" in {}", c.dir)
        };
        out.push(format!("  {}{place}  [{}]", c.command, notes.join("; ")));
    }
    if !found.skipped.is_empty() {
        out.push(format!("Left out: {}", found.skipped.join("; ")));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_file_names_its_checks_and_nothing_else_is_taken() {
        let top = std::env::temp_dir().join(format!("oms-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let mut files = Vec::new();
        let mut put = |path: &str, text: &str| {
            let at = top.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
            files.push(path.to_string());
        };
        put("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
        put("crates/a/Cargo.toml", "[package]\nname = \"a\"\n");
        put("tools/x/Cargo.toml", "[package]\nname = \"not-a-member\"\n");
        put(
            "web/package.json",
            "{\"scripts\": {\n  \"lint\": \"eslint .\",\n  \"test\": \"vitest\",\n  \"latest\": \"x\",\n  \"start\": \"vite\"\n}}\n",
        );
        put("web/pnpm-lock.yaml", "");
        put(
            "node_modules/x/package.json",
            "{\"scripts\": {\"test\": \"x\"}}",
        );
        put(
            "pyproject.toml",
            "[tool.pytest.ini_options]\naddopts = \"-q\"\n\n[tool.ruff]\nline-length = 100\n",
        );
        put("uv.lock", "");
        put(
            "Makefile",
            ".PHONY: test\nCC := cc\nTEST_ARGS = a:b\ntest: build\n\tcargo test\nlint:\n\tcargo clippy\nbuild:\n\tcargo build\n",
        );
        put(
            "justfile",
            "set shell := [\"bash\"]\nverify target='all':\n  echo {{target}}\n",
        );
        put(
            ".github/workflows/ci.yml",
            "jobs:\n  x:\n    steps:\n      - run: sudo apt-get install -y jq\n      - run: |\n          npm ci\n          make test\n      - name: lint\n        run: \"cargo fmt --check\"\n      - name: web\n        working-directory: web\n        run: pnpm test\n      - run: |\n          cargo test \\\n            --workspace\n          if true; then\n            echo x\n          fi\n          cd web && pnpm lint\n      - run: scripts/gate.sh --affected\n",
        );
        put("scripts/gate.sh", "");
        put("tests/data.json", "");
        put("scripts/release.sh", "");
        put(
            "AGENTS.md",
            "Before you finish, `scripts/gate.sh --affected` must pass.\nRun `./missing.sh` if you like, `scrub::redact` the text, read `justfile`, `tests/data.json` and `make`.\nRun `npm install` before anything else; `make deploy` and `./scripts/release.sh` publish.\nRun `cargo fmt --check` before committing.\n```\n$ scripts/gate.sh\n```\n",
        );
        put("big/Makefile", &"#\n".repeat(200_000));
        for script in ["scripts/gate.sh", "scripts/release.sh"] {
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(top.join(script), mode).unwrap();
        }
        // In Git's order: what a workflow declares comes before the manifest that implies it.
        files.sort();
        let store = Store::open(&top.join("state")).unwrap();
        let found = find(&store, &top, &files);
        let got: Vec<(String, &str, Level, bool)> = found
            .checks
            .iter()
            .map(|c| (c.command.clone(), c.dir.as_str(), c.level, c.declared))
            .collect();
        let want =
            |command: &str, dir, level, declared| (command.to_string(), dir, level, declared);
        for one in [
            want("cargo fmt --check", ".", Level::Quick, true),
            want(
                "cargo clippy --workspace --all-targets",
                ".",
                Level::Quick,
                false,
            ),
            want("pnpm lint", "web", Level::Quick, true),
            want("uv run ruff check .", ".", Level::Quick, true),
            want("make lint", ".", Level::Quick, true),
            want("cargo test -p a", ".", Level::Affected, false),
            want("scripts/gate.sh --affected", ".", Level::Affected, true),
            want("pnpm test", "web", Level::Full, true),
            want("cargo test --workspace", ".", Level::Full, true),
            want("uv run pytest", ".", Level::Full, true),
            want("make test", ".", Level::Full, true),
            want("just verify", ".", Level::Full, true),
            want("scripts/gate.sh", ".", Level::Full, false),
        ] {
            assert!(got.contains(&one), "{one:?} in {got:?}");
        }
        assert_eq!(got.len(), 13, "{got:?}");
        let source = |command: &str| {
            &found
                .checks
                .iter()
                .find(|c| c.command == command)
                .unwrap()
                .sources
        };
        assert_eq!(
            source("cargo fmt --check"),
            &[".github/workflows/ci.yml:9", "AGENTS.md:4", "Cargo.toml:1"]
        );
        assert_eq!(
            source("cargo test --workspace"),
            &[".github/workflows/ci.yml:14", "Cargo.toml:1"]
        );
        assert_eq!(
            source("make test"),
            &[".github/workflows/ci.yml:7", "Makefile:4"]
        );
        assert!(
            found
                .skipped
                .iter()
                .any(|s| s.starts_with("big/Makefile: larger than"))
        );
        let text = text(&found);
        assert!(text.starts_with("Checks named by this project's files, none of them run"));
        assert!(
            text.contains(
                "quick:\n  cargo fmt --check  [.github/workflows/ci.yml:9, also AGENTS.md:4, Cargo.toml:1]\n"
            ),
            "{text}"
        );
        let lines = [
            "  cargo clippy --workspace --all-targets  [inferred; Cargo.toml:1]",
            "Left out: big/Makefile: larger than 256 KiB",
        ];
        assert!(
            lines.iter().all(|l| text.lines().any(|t| t == *l)),
            "{text}"
        );
        assert!(
            text.contains(
                "  pnpm test in web  [.github/workflows/ci.yml:12, also web/package.json:3]"
            ),
            "{text}"
        );
        // Without a manifest at the top, the first Cargo.toml down is the project's.
        let found = find(&store, &top, &["tools/x/Cargo.toml".to_string()]);
        let first = &found.checks[0];
        assert_eq!(
            (first.command.as_str(), first.dir.as_str()),
            ("cargo fmt --check", "tools/x")
        );
        let _ = std::fs::remove_dir_all(top);
    }

    #[test]
    fn the_level_words_are_those_of_the_contract() {
        let contract: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/protocol.json")).unwrap();
        let ours = serde_json::to_value([Level::Quick, Level::Affected, Level::Full]).unwrap();
        assert_eq!(contract["check_levels"], ours);
    }
}
