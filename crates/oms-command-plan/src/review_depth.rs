//! Shared diff-based review depth for advisory review and indexed candidates.
use crate::{
    Result, error,
    json::{self, Value, list, number, object, string},
};
use std::collections::BTreeSet;

pub fn classify(bytes: &[u8], patch: &[u8], config: &Value) -> Result<Value> {
    let mut paths = Vec::new();
    let mut lines = 0usize;
    let mut opaque = false;
    for entry in bytes.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        let cells = entry.splitn(3, |b| *b == b'\t').collect::<Vec<_>>();
        if cells.len() != 3 {
            return Err(error("invalid diff size record"));
        }
        for cell in &cells[..2] {
            match std::str::from_utf8(cell)
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
            {
                Some(count) => lines = lines.saturating_add(count),
                None => opaque = true,
            }
        }
        opaque |= std::str::from_utf8(cells[2]).is_err();
        paths.push(String::from_utf8_lossy(cells[2]).into_owned());
    }
    for key in ["contract_paths", "risk_paths"] {
        if config.opt(key).is_some()
            && (!matches!(config.get(key), Value::Array(_))
                || config
                    .get(key)
                    .array()
                    .unwrap_or_default()
                    .iter()
                    .any(|value| value.str().map_or(true, str::is_empty)))
        {
            return Err(error(format!(
                "review-depth.json {key} must be an array of nonempty strings"
            )));
        }
    }
    let contracts = paths
        .iter()
        .filter(|p| {
            config
                .get("contract_paths")
                .array()
                .unwrap_or_default()
                .iter()
                .filter_map(|value| value.str().ok())
                .any(|g| glob(g, p))
        })
        .cloned()
        .collect::<Vec<_>>();
    opaque |= String::from_utf8_lossy(patch).lines().any(|line| {
        (line.starts_with("index ")
            || line.starts_with("new file mode ")
            || line.starts_with("deleted file mode ")
            || line.starts_with("new mode ")
            || line.starts_with("old mode "))
            && line
                .split_whitespace()
                .last()
                .is_some_and(|mode| ["100755", "120000", "160000"].contains(&mode))
    });
    let mut risks = risk_paths(&paths, patch)
        .into_iter()
        .collect::<BTreeSet<_>>();
    risks.extend(
        paths
            .iter()
            .filter(|path| {
                config
                    .get("risk_paths")
                    .array()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|value| value.str().ok())
                    .any(|pattern| glob(pattern, path))
            })
            .cloned(),
    );
    let limit = |key: &str| match config.get(key) {
        Value::Number(value) => value
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .unwrap_or(0.0) as usize,
        _ => 0,
    };
    let mut depth = "none";
    let mut reasons = Vec::new();
    if !paths.is_empty()
        && (!risks.is_empty() || !contracts.is_empty() || lines > limit("none_lines"))
    {
        depth = "single";
        reasons.push(format!(
            "single: {lines} line(s) in {} file(s)",
            paths.len()
        ));
    }
    if !risks.is_empty()
        || !contracts.is_empty()
        || lines >= limit("gate_lines")
        || paths.len() >= limit("gate_files")
    {
        depth = "gate+security";
        reasons.push("gate+security: risk, contract or size threshold".into());
    }
    if !risks.is_empty() && !contracts.is_empty()
        || lines >= limit("council_lines")
        || paths.len() >= limit("council_files")
    {
        depth = "council";
        reasons.push("council: combined risk and contract or size threshold".into());
    }
    if reasons.is_empty() {
        reasons.push("none: no risk or contract path above the size floor".into());
    }
    Ok(object([
        ("schema", number(1)),
        ("advisory", Value::Bool(true)),
        ("depth", string(depth)),
        (
            "spec_stage",
            Value::Bool(matches!(depth, "gate+security" | "council")),
        ),
        ("reasons", list(reasons.iter().map(String::as_str))),
        ("risk_paths", list(risks.iter().map(String::as_str))),
        ("contract_paths", list(contracts.iter().map(String::as_str))),
        ("lines", number(lines)),
        ("files", number(paths.len())),
        ("paths", list(paths.iter().map(String::as_str))),
        ("opaque", Value::Bool(opaque)),
        ("diff_sha256", string(json::sha(patch))),
    ]))
}

fn glob(pattern: &str, value: &str) -> bool {
    let mut regex = String::from("\\A");
    for c in pattern.chars() {
        match c {
            '*' => regex.push_str(".*"),
            '?' => regex.push('.'),
            c => regex.push_str(&regex::escape(&c.to_string())),
        }
    }
    regex.push_str("\\z");
    regex::Regex::new(&regex).is_ok_and(|r| r.is_match(value))
}
pub fn risk_paths(paths: &[String], patch: &[u8]) -> Vec<String> {
    const PATTERNS: &[&str] = &[
        "plugins/*",
        "hooks/*",
        "install.sh",
        "uninstall.sh",
        "scripts/install*",
        "scripts/uninstall*",
        "scripts/*hook*",
        "scripts/lib/*hook*",
        "crates/oms-command-providers-skills/assets/pi-oms-extension.mjs",
        "scripts/land.sh",
        "scripts/patch-land.sh",
        "scripts/patch-admit.sh",
        "scripts/lib/landing-capture.py",
        "scripts/provider-permissions.sh",
        ".github/workflows/*",
        "rules/*",
        "*permission*",
        "*settings*",
        "*policy*",
        "*secret*",
        "*scanner*",
        "*credential*",
    ];
    const ON_OPEN: &[&str] = &[
        ".vscode/tasks.json",
        ".envrc",
        ".husky/*",
        ".githooks/*",
        ".lefthook/*",
        "lefthook.y*ml",
        ".lefthook.y*ml",
        "lefthook-local.y*ml",
        ".lefthook-local.y*ml",
        ".overcommit.yml",
        ".pre-commit-config.yaml",
        ".devcontainer.json",
        ".devcontainer/*",
        ".gitlab-ci.yml",
        ".circleci/*",
        ".buildkite/*",
        ".azure-pipelines/*",
        "azure-pipelines.y*ml",
        "Jenkinsfile",
        ".github/actions/*",
        ".npmrc",
        ".yarnrc",
        ".yarnrc.yml",
        ".pnpmfile.cjs",
    ];
    let mut selected = paths
        .iter()
        .filter(|p| {
            PATTERNS.iter().any(|g| glob(g, p))
                || ON_OPEN
                    .iter()
                    .any(|g| glob(g, p) || glob(&format!("*/{g}"), p))
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    static DELETION: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let deletion = DELETION.get_or_init(|| regex::Regex::new(
        r"\bos\.(?:remove|unlink)\s*\(|\bshutil\.rmtree\s*\(|\.unlink\s*\(|\brm\s+-[^\s]*[rf][^\s]*(?:\s|$)|\bfind\b[^\n]*\s-delete\b"
    ).expect("valid review risk pattern"));
    static LIFECYCLE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let lifecycle = LIFECYCLE.get_or_init(|| regex::Regex::new(
        r#""(?:preinstall|install|postinstall|prepare|prepack|postpack|prepublish|prepublishOnly|simple-git-hooks|husky)"\s*:"#
    ).expect("valid review risk pattern"));
    let mut current = String::new();
    let mut deleted = false;
    for line in String::from_utf8_lossy(patch).lines() {
        if line.starts_with("diff --git ") {
            current.clear();
            deleted = false;
        } else if line.starts_with("deleted file mode ") {
            deleted = true;
        } else if let Some(path) = line.strip_prefix("--- a/") {
            current = path.split('\t').next().unwrap_or("").into();
            if deleted
                && !current.ends_with(".md")
                && !current.ends_with(".rst")
                && !current.starts_with("docs/")
            {
                selected.insert(current.clone());
            }
        } else if let Some(path) = line.strip_prefix("+++ b/") {
            current = path.split('\t').next().unwrap_or("").into();
        } else if line.starts_with('+') && !current.is_empty() {
            let doc = current.ends_with(".md")
                || current.ends_with(".rst")
                || current.starts_with("docs/");
            if !doc && deletion.is_match(&line[1..])
                || current.rsplit('/').next() == Some("package.json")
                    && lifecycle.is_match(&line[1..])
            {
                selected.insert(current.clone());
            }
        }
    }
    selected.into_iter().collect()
}

pub(crate) fn candidate_instruction_path(path: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "AGENTS.md",
        "CLAUDE.md",
        "rules/*",
        ".claude/*",
        ".codex/*",
        ".agents/*",
    ];
    PATTERNS
        .iter()
        .any(|pattern| glob(pattern, path) || glob(&format!("*/{pattern}"), path))
}
