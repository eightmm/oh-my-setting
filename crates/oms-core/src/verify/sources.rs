//! Extract candidate commands from project files. Finder validates and ranks them.

use super::{Finder, Kind, Rank, Scope, join, named, plain_dir, plain_name, words};

impl Finder<'_> {
    /// `top` is the directory of the workspace or package this manifest belongs to.
    pub(super) fn cargo(&mut self, path: &str, top: &str, manifest: &toml::Table, text: &str) {
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        let at = |needle: &str| format!("{path}:{}", line_of(text, needle));
        if dir == top {
            let workspace = manifest.contains_key("workspace");
            let all = if workspace { " --workspace" } else { "" };
            let head = at(if workspace {
                "[workspace]"
            } else {
                "[package]"
            });
            let commands = [
                ("cargo fmt --check".to_string(), Kind::Static),
                (format!("cargo clippy{all} --all-targets"), Kind::Static),
                (format!("cargo test{all}"), Kind::Unit),
            ];
            for (command, kind) in commands {
                self.add(
                    top,
                    &command,
                    (Some(kind), None),
                    Rank::Inferred,
                    head.clone(),
                );
            }
            let benches = manifest.contains_key("bench")
                || self
                    .files
                    .iter()
                    .any(|f| f.starts_with(&join(dir, "benches/")));
            if benches {
                let command = format!("cargo bench{all}");
                self.add(
                    top,
                    &command,
                    (Some(Kind::Benchmark), None),
                    Rank::Inferred,
                    head,
                );
            }
        } else if let Some(name) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
            .filter(|n| plain_name(n))
        {
            let what = (Some(Kind::Unit), Some(Scope::Affected));
            self.add(
                top,
                &format!("cargo test -p {name}"),
                what,
                Rank::Inferred,
                at("name"),
            );
        }
    }

    pub(super) fn node(&mut self, path: &str, dir: &str, text: &str) {
        let Ok(manifest) = serde_json::from_str::<serde_json::Value>(text) else {
            self.skip(format!("{path}: not valid JSON"));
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
            let Some(what) = target(name, dir) else {
                continue;
            };
            if !plain_name(name) {
                self.refused += 1;
                continue;
            }
            let command = match (runner, name.as_str()) {
                (_, "test") => format!("{runner} test"),
                ("npm" | "bun", _) => format!("{runner} run {name}"),
                _ => format!("{runner} {name}"),
            };
            let at = format!("{path}:{}", line_of(text, &format!("\"{name}\"")));
            self.add(dir, &command, what, Rank::Defined, at);
        }
    }

    pub(super) fn python(&mut self, path: &str, dir: &str, text: &str) {
        let Ok(manifest) = toml::from_str::<toml::Table>(text) else {
            self.skip(format!("{path}: not valid TOML"));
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
            let scope = (!dir.is_empty()).then_some(Scope::Affected);
            let rank = if tool_has("pytest") {
                Rank::Defined
            } else {
                Rank::Inferred
            };
            let source = format!("{path}:{}", line_of(text, "pytest"));
            self.add(
                dir,
                &format!("{run}pytest"),
                (Some(Kind::Unit), scope),
                rank,
                source,
            );
        }
        for (name, command) in [("ruff", "ruff check ."), ("mypy", "mypy .")] {
            if tool_has(name) {
                let source = format!("{path}:{}", line_of(text, &format!("[tool.{name}")));
                self.add(
                    dir,
                    &format!("{run}{command}"),
                    (Some(Kind::Static), None),
                    Rank::Defined,
                    source,
                );
            }
        }
    }

    /// Targets of a Makefile (`make`) or recipes of a justfile (`just`) named like a check.
    pub(super) fn targets(&mut self, path: &str, dir: &str, text: &str, runner: &str) {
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
            let mut names = head.split_whitespace();
            let first = names.next().unwrap_or("");
            let first = if runner == "just" {
                first.trim_start_matches('@')
            } else {
                first
            };
            if ["set", "alias", "export", "import", "mod"].contains(&first) {
                continue;
            }
            let more = (runner == "make").then_some(names);
            let targets = std::iter::once(first).chain(more.into_iter().flatten());
            for name in targets {
                let plain = !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
                if !plain {
                    continue;
                }
                let Some(what) = target(name, dir) else {
                    continue;
                };
                let source = format!("{path}:{}", n + 1);
                self.add(
                    dir,
                    &format!("{runner} {name}"),
                    what,
                    Rank::Defined,
                    source,
                );
            }
        }
    }

    /// An executable file directly in a `scripts` or `tests` directory: one named like a
    /// check, or any in `tests`.
    pub(super) fn script(&mut self, path: &str) {
        if !self.runnable(path) {
            return;
        }
        let (dir, rest) = path.rsplit_once('/').unwrap_or(("", path));
        let (top, place) = dir.rsplit_once('/').unwrap_or(("", dir));
        let name = rest.rsplit_once('.').map_or(rest, |(stem, _)| stem);
        let what = match named(name, true) {
            Some(what) => what,
            None if place == "tests" => (Some(Kind::Integration), None),
            None => return,
        };
        self.add(
            top,
            &join(place, rest),
            what,
            Rank::Defined,
            path.to_string(),
        );
    }

    /// The commands of a GitHub workflow's `run:` steps that look like checks, one by one,
    /// in the step's `working-directory` and after a plain `cd`.
    pub(super) fn workflow(&mut self, path: &str, text: &str) {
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
                    l.trim_start()
                        .trim_start_matches("- ")
                        .strip_prefix("working-directory:")
                })
                .map(|d| d.trim().trim_matches(['"', '\'']).to_string())
                .unwrap_or_default();
            if !plain_dir(dir.trim_start_matches("./")) {
                self.refused += 1;
                continue;
            }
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
                    if to.is_empty() || !plain_dir(to.trim_start_matches("./")) {
                        self.refused += 1;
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
                if let Some(what) = named(&command, false) {
                    self.add(&dir, &command, what, Rank::Ci, format!("{path}:{from}"));
                }
            }
        }
    }

    /// Commands that agent instructions, a README or a project skill name in backticks or
    /// code blocks, when they read as checks.
    pub(super) fn instructions(&mut self, path: &str, dir: &str, text: &str, rank: Rank) {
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
                // anything else is no check, `cargo fmt --check` before committing stays static.
                let around = line.replace(span, " ");
                let around: Vec<String> = words(&around).collect();
                let near = |set: &[&str]| around.iter().any(|w| set.contains(&w.as_str()));
                let must = line.to_ascii_lowercase().contains("must pass");
                let Some((kind, scope)) = named(span, false).or(must.then_some((None, None)))
                else {
                    continue;
                };
                let full = must || near(&["full", "whole", "gate"]);
                let scope = scope.or(full.then_some(Scope::Full));
                self.add(dir, span, (kind, scope), rank, format!("{path}:{}", n + 1));
            }
        }
    }
}

/// What a script or target's name says; a suite below the top is one package's.
fn target(name: &str, dir: &str) -> Option<(Option<Kind>, Option<Scope>)> {
    let (kind, scope) = named(name, true)?;
    let nested = !dir.is_empty() && matches!(kind, Some(Kind::Unit | Kind::Integration) | None);
    Some((kind, if nested { Some(Scope::Affected) } else { scope }))
}

fn line_of(text: &str, needle: &str) -> usize {
    text.lines()
        .position(|l| l.contains(needle))
        .map_or(1, |n| n + 1)
}
