//! The checks a project defines, found in its own files and never run here, and the
//! last result of each from the OMS jobs that ran it. Sources, the project's own
//! procedures first: agent instructions and project skills, CI workflows, the README,
//! scripts and tests, Makefile and justfile targets, package scripts and recorded
//! benchmarks; then what Cargo and pyproject manifests imply. The model picks what
//! to run; this module only finds it and says what is known of it.
use crate::{
    bench, process,
    runs::Manager,
    scrub,
    store::Store,
    types::{Action, Result, RunRecord, RunStatus, WorkspacePoint},
    workspace,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

mod evidence;
mod presentation;
mod sources;
#[cfg(test)]
mod tests;

pub use evidence::judge;
use evidence::outcome;
pub(crate) use presentation::independence;
pub use presentation::{brief, claim, text};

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
/// Programs whose version a result records.
const MOST_VERSIONS: usize = 6;

/// What a check verifies, from the words of its name, its command or its sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Static,
    Build,
    Unit,
    Integration,
    Regression,
    Runtime,
    Benchmark,
}

/// How much of the project a check covers, when a file or its place says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// One package of several, or what the project calls a check of changed files.
    Affected,
    /// The whole project: a gate, or what a sentence calls full.
    Full,
}

/// Where a check was found; the project's own procedures come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Instructions,
    Ci,
    Readme,
    Defined,
    Inferred,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub command: String,
    /// Where to run it, relative to the top of the project; `.` for the top.
    pub dir: String,
    /// None for a gate that runs several kinds, or a name that does not say.
    pub kind: Option<Kind>,
    pub scope: Option<Scope>,
    /// Whether the project defines it (instructions, a CI step, a script, a target, a
    /// recorded benchmark); otherwise a manifest implies it.
    pub declared: bool,
    /// `path:line` of each file that names it, the first first.
    pub sources: Vec<String>,
    /// Seconds the same command took when it last succeeded as a job in the same
    /// directory, from any session; unknown otherwise.
    pub last_seconds: Option<i64>,
    /// The last result of the same command run as a job here.
    pub last: Option<Outcome>,
    #[serde(skip)]
    rank: Rank,
}

/// What a verification result can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Passed,
    Failed,
    /// It could not start.
    Blocked,
    /// Timed out, cancelled, or the files changed while it ran.
    Inconclusive,
    /// The files differ from those it ran on, or nobody recorded them.
    Stale,
}

/// One verification result: what ran, on which files, where and how it ended.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub state: State,
    /// The job's run id; its log and report stay there.
    pub run: String,
    pub command: String,
    pub cwd: String,
    /// The commit checked out and the tree of the files as they were, changes
    /// included; None when the job did not record them.
    pub commit: Option<String>,
    pub tree: Option<String>,
    pub machine: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub log: Option<String>,
    pub environment: Vec<String>,
    /// Why it did not pass, as far as its files, its log and the jobs before it tell.
    pub cause: Option<Cause>,
    /// The run or log line the cause was read from; a log line is the command's own text.
    pub evidence: Option<String>,
}

/// Why a job did not pass, worked out when it ended and kept in its record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailureCause {
    pub cause: Cause,
    /// The run or log line it was read from; a log line is the command's own text.
    pub evidence: Option<String>,
}

/// Why a check did not pass. Only `code` is fixed by changing the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// A test or the compiler reported a failure of the code or its tests.
    Code,
    /// A program, an interpreter or a system library is missing or does not fit.
    Environment,
    /// A package could not be resolved.
    Dependency,
    Network,
    /// Out of memory, GPU or disk.
    Resources,
    Timeout,
    /// The same files passed before.
    Flaky,
    /// The commit without the changes failed with the same exit code.
    PreExisting,
    /// Nothing said which.
    Unknown,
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

/// Words that name a check without saying its kind: a gate.
const GATE: [&str; 4] = ["check", "checks", "verify", "gate"];

/// What a name or a command verifies, by its whole words; the narrower kind wins.
fn kind(text: &str) -> Option<Kind> {
    let all: Vec<String> = words(text).collect();
    let any = |set: &[&str]| all.iter().any(|w| set.contains(&w.as_str()));
    let kinds: [(Kind, &[&str]); 7] = [
        (
            Kind::Benchmark,
            &[
                "bench",
                "benches",
                "benchmark",
                "benchmarks",
                "perf",
                "criterion",
                "hyperfine",
            ],
        ),
        (
            Kind::Regression,
            &[
                "regression",
                "regressions",
                "snapshot",
                "snapshots",
                "golden",
            ],
        ),
        (
            Kind::Integration,
            &[
                "integration",
                "e2e",
                "smoke",
                "lifecycle",
                "acceptance",
                "playwright",
                "cypress",
            ],
        ),
        (
            Kind::Runtime,
            &["runtime", "validate", "validation", "healthcheck"],
        ),
        (
            Kind::Unit,
            &[
                "test", "tests", "pytest", "spec", "specs", "vitest", "jest", "tox", "nox", "unit",
            ],
        ),
        (Kind::Build, &["build", "compile"]),
        (
            Kind::Static,
            &[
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
                "shellcheck",
                "pyright",
                "flake8",
            ],
        ),
    ];
    if text.trim_start().starts_with("cargo check") {
        return Some(Kind::Static);
    }
    kinds
        .iter()
        .find(|(_, set)| any(set))
        .map(|(kind, _)| *kind)
}

/// Whether the words name a check at all, and of which kind and scope. `ci` counts in a
/// script or target's name, not inside a command (`npm ci`).
fn named(text: &str, name: bool) -> Option<(Option<Kind>, Option<Scope>)> {
    let scoped =
        (text.contains("--affected") || text.contains("--changed")).then_some(Scope::Affected);
    match kind(text) {
        Some(kind) => Some((Some(kind), scoped)),
        None if words(text).any(|w| GATE.contains(&w.as_str()) || (name && w == "ci")) => {
            Some((None, scoped.or(Some(Scope::Full))))
        }
        None => None,
    }
}

/// Files that name checks wherever they are, up to [`DEPTH`].
const MANIFESTS: [&str; 11] = [
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "Makefile",
    "makefile",
    "GNUmakefile",
    "justfile",
    "Justfile",
    ".justfile",
    "AGENTS.md",
    "PROJECT.md",
];

/// Programs that run checks, and whether one is a check without arguments.
const RUNNERS: [(&str, bool); 21] = [
    ("cargo", false),
    ("npm", false),
    ("pnpm", false),
    ("yarn", false),
    ("bun", false),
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

/// A character a command, a name or a directory may hold: none of shell syntax.
fn plain_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_./:=@+,%-".contains(c)
}

/// Programs that run code given inline, with the flags that give it.
const INLINE: [&str; 8] = [
    "bash", "sh", "node", "python", "python3", "deno", "perl", "ruby",
];
const INLINE_FLAGS: [&str; 5] = ["-c", "-e", "--eval", "-p", "--print"];

/// Whether a command found in the project's files is one program with plain arguments:
/// no shell syntax (`;`, `&&`, `|`, `$`, quotes, redirections, globs, new lines), no
/// inline code (`sh -c`, `node -e`, `eval`) and no package fetched to run (`npx`,
/// `npm exec`, `go run`). A file in the repository is text anyone may have written.
fn safe_command(command: &str) -> bool {
    if !command.chars().all(|c| c == ' ' || plain_char(c)) {
        return false;
    }
    let words: Vec<&str> = command.split(' ').filter(|w| !w.is_empty()).collect();
    let (Some(program), second) = (words.first(), words.get(1).copied()) else {
        return false;
    };
    let shell = *program == "bash" || *program == "sh";
    let inline =
        words.iter().any(|w| INLINE.contains(w)) && words.iter().any(|w| INLINE_FLAGS.contains(w));
    let fetch = ["npx", "bunx", "pnpx"].contains(program)
        || (*program == "go" && second == Some("run"))
        || (["npm", "pnpm", "yarn", "bun"].contains(program)
            && matches!(second, Some("exec" | "dlx" | "x" | "create")));
    !program.contains('=')
        && !program.starts_with('-')
        && !words.iter().any(|w| w.contains("..") || *w == "eval")
        && !inline
        && !fetch
        && (!shell || second.is_some_and(|s| s.contains('/') && !s.starts_with('-')))
}

/// A directory relative to the top, inside it.
fn plain_dir(dir: &str) -> bool {
    dir.len() <= 200
        && !dir.starts_with(['/', '-'])
        && !dir.split('/').any(|part| part == "..")
        && dir
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./@+-".contains(c))
}

/// A script, target or package name that goes into a command.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:.-".contains(c))
}

/// Repository text shown to the model: secrets hidden, control characters and new lines
/// made visible as spaces, length bounded.
fn clean(text: &str, most: usize) -> String {
    // Unseen characters go first, or a key split by one would pass the redaction.
    let text = scrub::redact(&scrub::visible(text, false)).into_owned();
    scrub::head(&text, most).to_string()
}

struct Finder<'a> {
    root: &'a Path,
    files: &'a [String],
    checks: Vec<Check>,
    skipped: Vec<String>,
    /// Commands not taken for their shell syntax, inline code or place.
    refused: usize,
}

impl Finder<'_> {
    fn skip(&mut self, why: String) {
        self.skipped.push(clean(&why, 300));
    }

    fn add(
        &mut self,
        dir: &str,
        command: &str,
        what: (Option<Kind>, Option<Scope>),
        rank: Rank,
        source: String,
    ) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        if command.chars().count() > MOST_COMMAND {
            self.skip(format!(
                "{source}: a command longer than {MOST_COMMAND} characters"
            ));
            return;
        }
        // Every source passes the same gate: what a file says is never shell syntax here.
        let dir = if dir.is_empty() { "." } else { dir };
        if !safe_command(command) || !plain_dir(dir) {
            self.refused += 1;
            return;
        }
        // Repository text: secrets are hidden once, here.
        let (command, source) = (scrub::redact(command).into_owned(), clean(&source, 200));
        let (kind, scope) = what;
        match self
            .checks
            .iter_mut()
            .find(|c| c.command == command && c.dir == dir)
        {
            Some(known) => {
                // What the project defines wins over what a manifest implies, whichever came first.
                if rank < known.rank {
                    known.rank = rank;
                    known.declared = rank < Rank::Inferred;
                    known.kind = kind.or(known.kind);
                }
                known.scope = known.scope.or(scope);
                if known.sources.len() < MOST_SOURCES {
                    known.sources.push(source);
                }
            }
            None => self.checks.push(Check {
                command,
                dir: dir.into(),
                kind,
                scope,
                declared: rank < Rank::Inferred,
                sources: vec![source],
                last_seconds: None,
                last: None,
                rank,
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
            self.skip(format!("{path}: larger than {} KiB", MOST_BYTES / 1024));
            return None;
        }
        match std::fs::read_to_string(self.root.join(path)) {
            Ok(text) => Some(text),
            Err(e) => {
                self.skip(format!("{path}: {e}"));
                None
            }
        }
    }

    fn has(&self, path: &str) -> bool {
        self.files.iter().any(|f| f == path)
    }

    /// A project file that can run, inside the project.
    fn runnable(&self, path: &str) -> bool {
        self.has(path) && executable(self.root, path)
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
}

fn executable(root: &Path, path: &str) -> bool {
    workspace::found(root, Path::new(path))
        .is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
    for dir in ["", ".github/workflows", "scripts", "tests"] {
        if let Ok(entries) = std::fs::read_dir(top.join(dir)) {
            for e in entries.flatten().take(1000) {
                all.push(join(dir, &e.file_name().to_string_lossy()));
            }
        }
    }
    all.sort();
    (top, all, false)
}

/// The jobs that ran one command in one place: the latest, and when the latest
/// successful one ended and how long it took.
#[derive(Default)]
struct Ran {
    last: Option<(usize, RunRecord)>,
    took: Option<(i64, i64)>,
}

/// What a failed job's cause is read from: the job, the jobs of the same command in
/// the same place before it and the end of its log.
struct Evidence {
    last: RunRecord,
    earlier: Vec<RunRecord>,
    tail: String,
    /// Why it ended, as OMS said, for a job that did not start.
    why: Option<String>,
}

fn finished_job(run: &RunRecord) -> bool {
    run.action == Action::Job
        && matches!(
            run.status,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::TimedOut | RunStatus::Cancelled
        )
}

/// Checks a verifying worker is shown.
const MOST_BRIEF: usize = 12;
/// Bytes of the checked result's report a verifying worker is shown.
const MOST_CLAIM: usize = 2000;

/// Earlier jobs of the same command that a failure is compared with.
const MOST_EARLIER: usize = 20;
/// The end of a failed job's log that is searched for a cause.
const MOST_TAIL: u64 = 64 * 1024;

/// The end of a log, as text.
fn tail(path: &str) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map_or(0, |m| m.len());
    let _ = file.seek(SeekFrom::Start(size.saturating_sub(MOST_TAIL)));
    let mut bytes = Vec::new();
    let _ = file.take(MOST_TAIL).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Finds the checks of the project whose files are `files`, with the jobs that ran them.
/// It reads files: call it off the async workers, through [`discover`].
fn find(
    store: &Store,
    top: &Path,
    files: &[String],
    benchmarks: &[bench::Record],
) -> (Found, Vec<Option<RunRecord>>) {
    let mut f = Finder {
        root: top,
        files,
        checks: Vec::new(),
        skipped: Vec::new(),
        refused: 0,
    };
    let ignored = [
        "node_modules/",
        "fixtures/",
        "testdata/",
        "vendor/",
        "examples/",
        "target/",
    ];
    let skill = |path: &str| {
        let mut parts = path.split('/');
        matches!(parts.next(), Some(".pi" | ".claude" | ".agents"))
            && parts.next() == Some("skills")
            && parts.nth(1) == Some("SKILL.md")
            && parts.next().is_none()
    };
    let wanted: Vec<&String> = files
        .iter()
        .filter(|path| {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let manifest = MANIFESTS.contains(&name);
            let readme = dir.is_empty() && matches!(name, "README.md" | "README" | "readme.md");
            let place = dir.rsplit('/').next().unwrap_or(dir);
            let workflow =
                dir == ".github/workflows" && (name.ends_with(".yml") || name.ends_with(".yaml"));
            if readme || workflow || skill(path) {
                return true;
            }
            // Skip ignored and deeply nested scripts before asking the filesystem.
            (manifest || matches!(place, "scripts" | "tests"))
                && path.matches('/').count() <= DEPTH
                && !ignored.iter().any(|i| path.contains(i))
                && (manifest || executable(top, path))
        })
        .collect();
    if wanted.len() > MOST_FILES {
        let more = wanted.len() - MOST_FILES;
        f.skip(format!(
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
            Err(_) => f.skip(format!("{path}: not valid TOML")),
        }
    }
    for path in wanted {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let place = dir.rsplit('/').next().unwrap_or(dir);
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
        if (place == "scripts" || place == "tests") && !MANIFESTS.contains(&name) {
            f.script(path);
            continue;
        }
        let Some(text) = f.read(path) else { continue };
        match name {
            "package.json" => f.node(path, dir, &text),
            "pyproject.toml" => f.python(path, dir, &text),
            "Makefile" | "makefile" | "GNUmakefile" => f.targets(path, dir, &text, "make"),
            "justfile" | "Justfile" | ".justfile" => f.targets(path, dir, &text, "just"),
            "AGENTS.md" | "PROJECT.md" => f.instructions(path, dir, &text, Rank::Instructions),
            "SKILL.md" => f.instructions(path, "", &text, Rank::Instructions),
            "README.md" | "README" | "readme.md" => f.instructions(path, "", &text, Rank::Readme),
            _ if dir == ".github/workflows" => f.workflow(path, &text),
            _ => {}
        }
    }
    // Benchmarks OMS recorded for this project: the latest command of each.
    let mut latest: BTreeMap<&str, &bench::Record> = BTreeMap::new();
    for record in benchmarks {
        if latest
            .get(record.name.as_str())
            .is_none_or(|r| r.started_at <= record.started_at)
        {
            latest.insert(&record.name, record);
        }
    }
    for (name, record) in latest {
        let source = format!("OMS benchmark {}", scrub::head(&scrub::redact(name), 80));
        f.add(
            "",
            &record.command,
            (Some(Kind::Benchmark), None),
            Rank::Defined,
            source,
        );
    }
    // The jobs that ran each check where it runs: the latest of them, and the time the
    // latest successful one took.
    let mut runs: HashMap<(PathBuf, String), Ran> = HashMap::new();
    let history = if f.checks.is_empty() {
        Vec::new()
    } else {
        // Jobs already record their resolved directory, across sessions.
        store
            .matching(|r| finished_job(r) && Path::new(&r.cwd).starts_with(top))
            .unwrap_or_default()
    };
    for (order, run) in history.into_iter().enumerate() {
        let place = PathBuf::from(&run.cwd);
        let entry = runs
            .entry((place, run.task.trim().to_string()))
            .or_default();
        if let (RunStatus::Succeeded, Some(start), Some(end)) =
            (run.status, run.started_at, run.finished_at)
            && entry.took.is_none_or(|(at, _)| at < end)
        {
            entry.took = Some((end, end - start));
        }
        // Store::list is newest first, including its id tie-breaker.
        entry.last.get_or_insert((order, run));
    }
    if f.refused > 0 {
        let refused = f.refused;
        f.skip(format!("{refused} commands with shell syntax, inline code, a fetched package or a place outside the project were not taken"));
    }
    f.checks.sort_by_key(|c| c.rank);
    if f.checks.len() > MOST_CHECKS {
        let more = f.checks.len() - MOST_CHECKS;
        f.checks.truncate(MOST_CHECKS);
        f.skip(format!(
            "{more} more checks (at most {MOST_CHECKS} are listed)"
        ));
    }
    let mut ran = Vec::with_capacity(f.checks.len());
    for check in &mut f.checks {
        let place = if check.dir == "." {
            top.to_path_buf()
        } else {
            top.join(&check.dir)
        };
        let moved = format!("cd {} && {}", check.dir, check.command);
        let both = [
            runs.get(&(place, check.command.clone())),
            runs.get(&(top.to_path_buf(), moved)),
        ];
        check.last_seconds = both
            .into_iter()
            .flatten()
            .filter_map(|r| r.took)
            .max_by_key(|(at, _)| *at)
            .map(|(_, took)| took);
        ran.push(
            both.into_iter()
                .flatten()
                .filter_map(|r| r.last.as_ref())
                .min_by_key(|(order, _)| *order)
                .map(|(_, run)| run.clone()),
        );
    }
    let found = Found {
        checks: f.checks,
        skipped: f.skipped,
    };
    (found, ran)
}

/// The result a finished job gives, judged against the files as they are now.
/// Log lines that name a cause other than the code, the narrower first: phrases tools
/// print for that cause and tests rarely do.
const CAUSES: [(Cause, &[&str]); 4] = [
    (
        Cause::Resources,
        &[
            "cuda out of memory",
            "outofmemoryerror",
            "cannot allocate memory",
            "std::bad_alloc",
            "no space left on device",
            "no cuda-capable device",
            "cuda-capable devices are busy",
        ],
    ),
    (
        Cause::Network,
        &[
            "could not resolve host",
            "temporary failure in name resolution",
            "network is unreachable",
            "getaddrinfo enotfound",
            "eai_again",
            "spurious network error",
        ],
    ),
    (
        Cause::Dependency,
        &[
            "no matching distribution found",
            "could not find a version that satisfies",
            "failed to select a version",
            "no matching package named",
            "eresolve",
            "version solving failed",
            "could not resolve dependencies",
            "lock file needs to be updated",
        ],
    ),
    (
        Cause::Environment,
        &["bad interpreter", "exec format error", "version `glibc_"],
    ),
];

pub async fn discover(store: &Store, cwd: &Path) -> Result<Found> {
    let (top, listed, cut) = files(cwd).await;
    let benchmarks = match bench::project(&top).await {
        Ok((_, key)) => bench::load(store, &key),
        Err(_) => Vec::new(),
    };
    let (copy, at) = (store.clone(), top.clone());
    let work = move || Ok(find(&copy, &at, &listed, &benchmarks));
    let (mut found, ran) = crate::blocking(work).await?;
    if cut {
        found
            .skipped
            .push(format!("files past the first {MOST_LISTED} Git lists"));
    }
    // The files as they are now, once for each place a job ran in.
    let mut now: HashMap<String, Option<WorkspacePoint>> = HashMap::new();
    for (check, run) in found.checks.iter_mut().zip(ran) {
        let Some(run) = run else { continue };
        if !now.contains_key(&run.cwd) {
            let seen = tokio::time::timeout(
                Duration::from_secs(5),
                Manager::observe_point(store, Path::new(&run.cwd), false),
            )
            .await
            .ok()
            .flatten();
            now.insert(run.cwd.clone(), seen);
        }
        check.last = Some(outcome(&run, now[&run.cwd].as_ref()));
    }
    Ok(found)
}

/// This machine's name, as a result records it.
pub fn machine() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}

/// The system, and the versions of the known programs `command` names, as they answer
/// in `cwd` with the command's own environment.
pub async fn environment(command: &str, cwd: &Path, env: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = vec![format!(
        "{} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )];
    let mut programs: Vec<&str> = Vec::new();
    for word in command.split(|c: char| c.is_whitespace() || ";&|()".contains(c)) {
        let known =
            RUNNERS.iter().any(|(r, _)| *r == word) && !["bash", "sh", "npx"].contains(&word);
        if known && !programs.contains(&word) && programs.len() < MOST_VERSIONS {
            programs.push(word);
        }
    }
    for program in programs {
        let args = if program == "go" {
            "version"
        } else {
            "--version"
        };
        let spec = process::Spec {
            program: program.into(),
            args: vec![args.into()],
            env: env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            merged: true,
            cwd: cwd.to_path_buf(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(5),
        };
        if let Ok((0, text, _)) = process::capture(spec).await
            && let Some(first) = text.lines().map(str::trim).find(|l| !l.is_empty())
        {
            out.push(scrub::head(&scrub::redact(first), 100).to_string());
        }
    }
    out
}
