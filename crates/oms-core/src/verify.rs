//! The checks a project declares, found in its own files and never run here: Cargo,
//! package.json scripts, pyproject and pytest, Makefile and justfile targets, CI
//! workflow steps and the commands its agent instructions name. The model picks
//! which to run; this module only finds them, with where each was found.
use crate::{
    scrub,
    store::Store,
    types::{Action, Result},
    workspace,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Files read at most, and bytes of each.
const MOST_FILES: usize = 200;
const MOST_BYTES: u64 = 256 * 1024;
/// Checks returned at most.
const MOST_CHECKS: usize = 60;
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
    /// Whether the file says what kind of check it is (a script or target name, a CI
    /// step, an instruction); otherwise the level is guessed from the command.
    pub declared: bool,
    /// `path:line` of the first file that names it, then the others.
    pub sources: Vec<String>,
    /// Seconds the same command took when it last ran as a job here; unknown otherwise.
    pub last_seconds: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub checks: Vec<Check>,
    /// Files that could not be read, with why.
    pub skipped: Vec<String>,
}

/// What a name or a command checks, by its words.
fn kind(word: &str) -> Option<Level> {
    let w = word.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|x| w.contains(x));
    if has(&[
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
    ]) {
        Some(Level::Quick)
    } else if has(&["test", "pytest", "spec", "verify", "check", "e2e"]) || w == "ci" {
        Some(Level::Full)
    } else {
        None
    }
}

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
                known.sources.push(source);
                known.declared |= declared;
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

    fn cargo(&mut self, path: &str, dir: &str, text: &str) {
        let Ok(manifest) = toml::from_str::<toml::Table>(text) else {
            self.skipped.push(format!("{path}: not valid TOML"));
            return;
        };
        let line = |key: &str| line_of(text, key);
        if dir.is_empty() {
            let workspace = manifest.contains_key("workspace");
            let all = if workspace { " --workspace" } else { "" };
            let at = format!(
                "{path}:{}",
                line(if workspace {
                    "[workspace]"
                } else {
                    "[package]"
                })
            );
            self.add("", "cargo fmt --check", Level::Quick, false, at.clone());
            self.add(
                "",
                &format!("cargo clippy{all} --all-targets"),
                Level::Quick,
                false,
                at.clone(),
            );
            self.add("", &format!("cargo test{all}"), Level::Full, false, at);
        } else if let Some(name) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
        {
            let at = format!("{path}:{}", line("name"));
            self.add(
                "",
                &format!("cargo test -p {name}"),
                Level::Affected,
                false,
                at,
            );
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
        let lock = |name: &str| {
            let at = |d: &str| {
                if d.is_empty() {
                    name.to_string()
                } else {
                    format!("{d}/{name}")
                }
            };
            self.has(&at(dir)) || self.has(name)
        };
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
            let Some(level) = kind(name) else { continue };
            let level = match level {
                Level::Full if !dir.is_empty() => Level::Affected,
                other => other,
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
        let at = |d: &str, name: &str| {
            if d.is_empty() {
                name.to_string()
            } else {
                format!("{d}/{name}")
            }
        };
        let run = if self.has(&at(dir, "uv.lock")) {
            "uv run "
        } else if self.has(&at(dir, "poetry.lock")) {
            "poetry run "
        } else {
            ""
        };
        let tool = manifest.get("tool").and_then(|t| t.as_table());
        let tool_has = |name: &str| tool.is_some_and(|t| t.contains_key(name));
        let level = |full: Level| {
            if dir.is_empty() {
                full
            } else {
                Level::Affected
            }
        };
        let pytest = tool_has("pytest")
            || text.contains("pytest")
            || self.has(&at(dir, "conftest.py"))
            || self.has(&at(dir, "pytest.ini"));
        if pytest {
            let source = format!("{path}:{}", line_of(text, "pytest"));
            self.add(
                dir,
                &format!("{run}pytest"),
                level(Level::Full),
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
            // `NAME := value` and `NAME ::= value` set variables.
            if rest.starts_with('=') || rest.starts_with(":=") {
                continue;
            }
            let head = head.trim().trim_start_matches('@');
            let name = head.split_whitespace().next().unwrap_or("");
            let named = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
            // A justfile recipe may take parameters; a Makefile rule may name several targets.
            if !named || ["set", "alias", "export", "import", "mod"].contains(&name) {
                continue;
            }
            let Some(level) = kind(name) else { continue };
            let level = match level {
                Level::Full if !dir.is_empty() => Level::Affected,
                other => other,
            };
            self.add(
                dir,
                &format!("{runner} {name}"),
                level,
                true,
                format!("{path}:{}", n + 1),
            );
        }
    }

    /// The `run:` steps of a GitHub workflow that look like checks.
    fn workflow(&mut self, path: &str, text: &str) {
        let lines: Vec<&str> = text.lines().collect();
        let mut n = 0;
        while n < lines.len() {
            let line = lines[n];
            let body = line.trim_start().trim_start_matches("- ").trim_start();
            let Some(value) = body.strip_prefix("run:") else {
                n += 1;
                continue;
            };
            let indent = line.len() - line.trim_start().len();
            let value = value.trim();
            let start = n + 1;
            let mut steps = Vec::new();
            if value.starts_with(['|', '>']) {
                n += 1;
                while n < lines.len()
                    && (lines[n].trim().is_empty()
                        || lines[n].len() - lines[n].trim_start().len() > indent)
                {
                    let step = lines[n].trim();
                    if !step.is_empty() && !step.starts_with('#') {
                        steps.push(step.to_string());
                    }
                    n += 1;
                }
            } else {
                steps.push(value.trim_matches(['"', '\'']).to_string());
                n += 1;
            }
            let command = steps.join("; ");
            let checks = [
                "test", "check", "lint", "clippy", "fmt", "pytest", "verify", "build", "tsc",
                "cargo", "make ", "just ", "npm run", "tox", "ruff", "mypy",
            ];
            if checks.iter().any(|w| command.contains(w)) {
                self.add("", &command, Level::Full, true, format!("{path}:{start}"));
            }
        }
    }

    /// Commands that agent instructions name in backticks or code blocks.
    fn instructions(&mut self, path: &str, dir: &str, text: &str) {
        const RUNNERS: [&str; 22] = [
            "cargo ",
            "npm ",
            "pnpm ",
            "yarn ",
            "bun ",
            "npx ",
            "node --test",
            "pytest",
            "python -m pytest",
            "uv run ",
            "poetry run ",
            "tox",
            "make",
            "just",
            "go test",
            "ruff ",
            "mypy",
            "./",
            "scripts/",
            "bash scripts/",
            "sh scripts/",
            "tests/",
        ];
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
                if !RUNNERS
                    .iter()
                    .any(|r| span.starts_with(r) || span == r.trim())
                {
                    continue;
                }
                // A path must be one of the project's files, so that prose is not taken for a command.
                let program = span.split_whitespace().next().unwrap_or("");
                let path_like = program.contains('/') && !program.starts_with("--");
                let file = program.trim_start_matches("./");
                let file = if dir.is_empty() {
                    file.to_string()
                } else {
                    format!("{dir}/{file}")
                };
                if path_like && !self.has(&file) {
                    continue;
                }
                // The words around the command, not in it: `gate.sh` says nothing of its level.
                let words = line.replace(span, " ").to_ascii_lowercase();
                let (level, declared) = if span.contains("--affected") || span.contains("--changed")
                {
                    (Level::Affected, true)
                } else if ["quick", "fast"].iter().any(|w| words.contains(w)) {
                    (Level::Quick, true)
                } else if ["full", "gate", "must pass", "before"]
                    .iter()
                    .any(|w| words.contains(w))
                {
                    (Level::Full, true)
                } else {
                    (kind(span).unwrap_or(Level::Full), false)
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

/// The top of the project and its tracked files, or `cwd` and its own files outside Git.
async fn files(cwd: &Path) -> (PathBuf, Vec<String>) {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
    let args = ["rev-parse", "--show-toplevel"];
    if let Ok(top) = workspace::git(cwd, &args, &[]).await {
        let top = real(Path::new(top.trim_end()));
        // Tracked files and new ones that are not ignored.
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ];
        if let Ok(listed) = workspace::git(&top, &args, &[]).await {
            let all = listed
                .split('\0')
                .filter(|f| !f.is_empty())
                .map(str::to_string);
            return (top, all.take(50_000).collect());
        }
    }
    let top = real(cwd);
    let mut all: Vec<String> = Vec::new();
    for dir in ["", ".github/workflows"] {
        if let Ok(entries) = std::fs::read_dir(top.join(dir)) {
            for e in entries.flatten().take(1000) {
                let name = e.file_name().to_string_lossy().into_owned();
                all.push(if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                });
            }
        }
    }
    (top, all)
}

/// Finds the checks of the project at `cwd`. It reads files: call it off the async workers
/// through [`discover`].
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
    let members: Vec<String> = f
        .read("Cargo.toml")
        .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
        .and_then(|m| m.get("workspace")?.get("members")?.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m.as_str().map(str::to_string))
        .collect();
    let wanted = files.iter().filter(|path| {
        let depth = path.matches('/').count();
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
        (manifest && depth <= DEPTH && !ignored.iter().any(|i| path.contains(i))) || workflow
    });
    for path in wanted.take(MOST_FILES).cloned().collect::<Vec<_>>() {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        let dir = dir.to_string();
        let name = name.to_string();
        // Only the top Cargo.toml and the workspace's members.
        if name == "Cargo.toml" && !dir.is_empty() && !members.contains(&dir) {
            continue;
        }
        let Some(text) = f.read(&path) else { continue };
        match name.as_str() {
            "Cargo.toml" => f.cargo(&path, &dir, &text),
            "package.json" => f.node(&path, &dir, &text),
            "pyproject.toml" => f.python(&path, &dir, &text),
            "Makefile" | "makefile" | "GNUmakefile" => f.targets(&path, &dir, &text, "make"),
            "justfile" | "Justfile" | ".justfile" => f.targets(&path, &dir, &text, "just"),
            "AGENTS.md" | "PROJECT.md" => f.instructions(&path, &dir, &text),
            _ => f.workflow(&path, &text),
        }
    }
    // How long the same command took when it last ran as a job in the same place.
    let mut last: HashMap<(PathBuf, String), (i64, i64)> = HashMap::new();
    for run in store.list().unwrap_or_default() {
        let (Some(start), Some(end)) = (run.started_at, run.finished_at) else {
            continue;
        };
        if run.action != Action::Job {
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
    f.checks.sort_by_key(|c| c.level);
    f.checks.truncate(MOST_CHECKS);
    Found {
        checks: f.checks,
        skipped: f.skipped,
    }
}

pub async fn discover(store: &Store, cwd: &Path) -> Result<Found> {
    let (top, listed) = files(cwd).await;
    let store = store.clone();
    let work = move || find(&store, &top, &listed);
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| crate::types::Failure::new(crate::types::FailureKind::Unknown, e.to_string()))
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
            notes.push("guessed".to_string());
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
        out.push(format!("Not read: {}", found.skipped.join("; ")));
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
        let put = |path: &str, text: &str| {
            let at = top.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        };
        put("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n");
        put("crates/a/Cargo.toml", "[package]\nname = \"a\"\n");
        put(
            "crates/b/Cargo.toml",
            "[package]\nname = \"not-a-member\"\n",
        );
        put(
            "web/package.json",
            "{\"scripts\": {\n  \"lint\": \"eslint .\",\n  \"test\": \"vitest\",\n  \"start\": \"vite\"\n}}\n",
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
            ".PHONY: test\nCC := cc\ntest: build\n\tcargo test\nlint:\n\tcargo clippy\nbuild:\n\tcargo build\n",
        );
        put(
            "justfile",
            "set shell := [\"bash\"]\nverify target='all':\n  echo {{target}}\n",
        );
        put(
            ".github/workflows/ci.yml",
            "jobs:\n  x:\n    steps:\n      - run: sudo apt-get install -y jq\n      - run: |\n          npm ci\n          make test\n      - name: lint\n        run: \"cargo fmt --check\"\n",
        );
        put("scripts/gate.sh", "");
        put(
            "AGENTS.md",
            "Before you finish, `scripts/gate.sh --affected` must pass.\nRun `./missing.sh` if you like, and `scrub::redact` the text.\n```\n$ scripts/gate.sh\n```\n",
        );
        put("big/Makefile", &"#\n".repeat(200_000));
        let files: Vec<String> = [
            "Cargo.toml",
            "crates/a/Cargo.toml",
            "crates/b/Cargo.toml",
            "web/package.json",
            "web/pnpm-lock.yaml",
            "node_modules/x/package.json",
            "pyproject.toml",
            "uv.lock",
            "Makefile",
            "justfile",
            ".github/workflows/ci.yml",
            "scripts/gate.sh",
            "AGENTS.md",
            "big/Makefile",
        ]
        .map(String::from)
        .to_vec();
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
            want("pnpm test", "web", Level::Affected, true),
            want("scripts/gate.sh --affected", ".", Level::Affected, true),
            want("cargo test --workspace", ".", Level::Full, false),
            want("uv run pytest", ".", Level::Full, true),
            want("make test", ".", Level::Full, true),
            want("just verify", ".", Level::Full, true),
            want("npm ci; make test", ".", Level::Full, true),
            want("scripts/gate.sh", ".", Level::Full, false),
        ] {
            assert!(got.contains(&one), "{one:?} in {got:?}");
        }
        assert_eq!(got.len(), 14, "{got:?}");
        let fmt = found
            .checks
            .iter()
            .find(|c| c.command == "cargo fmt --check")
            .unwrap();
        assert_eq!(fmt.sources, ["Cargo.toml:1", ".github/workflows/ci.yml:9"]);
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
                "quick:\n  cargo fmt --check  [Cargo.toml:1, also .github/workflows/ci.yml:9]"
            ),
            "{text}"
        );
        assert!(
            text.contains("  pnpm test in web  [web/package.json:3]"),
            "{text}"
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
