//! Shared interpretation of bounded CLI probes. Callers own process execution,
//! binary identity checks, catalog collection, cache locking, and report severity.
//! Help evidence describes a CLI surface, not account entitlement or served effort.

use oms_command_operations::native_model::{EFFORTS, agy_catalog_row, fixed_effort_model};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const SCALE_ORDER: &[&str] = &[
    "none", "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

pub fn version_args(provider: &str) -> &'static [&'static str] {
    if provider == "grok" {
        &["--no-auto-update", "version"]
    } else {
        &["--version"]
    }
}

pub fn help_args(provider: &str) -> &'static [&'static str] {
    match provider {
        "codex" | "muse" => &["exec", "--help"],
        "kiro" => &["chat", "--help"],
        "goose" | "kilo" => &["run", "--help"],
        "grok" => &["--no-auto-update", "--help"],
        _ => &["--help"],
    }
}

pub struct Evidence {
    pub version_ok: bool,
    pub reachable: bool,
    pub effort_mechanism: &'static str,
    pub effort_values: Vec<String>,
    pub flags: Vec<String>,
}

impl Evidence {
    pub fn absent() -> Self {
        Self {
            version_ok: false,
            reachable: false,
            effort_mechanism: "absent",
            effort_values: vec![],
            flags: vec![],
        }
    }

    pub fn usable(&self) -> bool {
        self.version_ok && self.reachable
    }

    /// Preserve the existing line-oriented cache keys. Catalog status and binary
    /// identity are supplied by their owners and must not be inferred here.
    pub fn cache_fields(&self, observed_at: u64) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("effort_mechanism".into(), self.effort_mechanism.into()),
            ("effort_values".into(), self.effort_values.join(" ")),
            ("probed_at".into(), observed_at.to_string()),
            ("cli_flags".into(), self.flags.join(" ")),
        ])
    }
}

pub fn inspect(
    provider: &str,
    version_code: i32,
    help_code: i32,
    help_out: &[u8],
    help_err: &[u8],
) -> Evidence {
    let mut combined = Vec::with_capacity(help_out.len() + help_err.len() + 1);
    combined.extend_from_slice(help_out);
    if !help_out.is_empty() && !help_out.ends_with(b"\n") && !help_err.is_empty() {
        combined.push(b'\n');
    }
    combined.extend_from_slice(help_err);
    let text = String::from_utf8_lossy(&combined);
    let control = match provider {
        "claude" | "antigravity" | "grok" | "copilot" | "kiro" => "--effort",
        "pi" | "cline" => "--thinking",
        "droid" | "aider" | "muse" => "--reasoning-effort",
        "kilo" => "--variant",
        _ => "",
    };
    // Capture only the advertised option spelling. Descriptions may mention
    // unrelated options, private paths or defaults from the local machine.
    const FLAGS: &[&str] = &[
        "--model",
        "--provider",
        "--effort",
        "--thinking",
        "--reasoning-effort",
        "--variant",
        "--json",
        "--mode",
        "--mcp-config",
        "--output-format",
        "--input-format",
        "--session",
        "--continue",
        "--resume",
        "--agents",
        "--worktree",
        "--permission-mode",
        "--offline",
        "--sandbox",
        "--no-tools",
        "--no-mcp",
    ];
    let option = |line: &str| {
        let mut parts = line.split_ascii_whitespace();
        let first = parts.next()?;
        let flag = if first == "Usage:" {
            // Some compact help puts the first option directly after the command.
            parts.next()?;
            parts.next()?
        } else if first.starts_with('-') && first.ends_with(',') {
            parts.next()?
        } else {
            first
        };
        FLAGS
            .iter()
            .copied()
            .find(|v| *v == flag.trim_end_matches(','))
    };
    let flags = text
        .lines()
        .filter(|_| help_code == 0)
        .filter_map(option)
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mechanism = if provider == "codex" {
        "config"
    } else if !control.is_empty() && flags.iter().any(|s| s == control) {
        "flag"
    } else {
        "none"
    };
    // Flag availability does not prove which values the installed CLI accepts.
    let mut values = Vec::new();
    if mechanism == "flag" && help_code == 0 {
        static PAREN_PATTERN: OnceLock<Regex> = OnceLock::new();
        static COLON_PATTERN: OnceLock<Regex> = OnceLock::new();
        let paren_pattern = PAREN_PATTERN.get_or_init(|| {
            Regex::new(r"\(([a-z][a-z0-9]*(?:\s*[,|]\s*[a-z][a-z0-9]*)+)\)")
                .expect("static effort pattern")
        });
        let colon_pattern = COLON_PATTERN.get_or_init(|| {
            Regex::new(r"\b(?i:levels?)\s*:\s*([a-z][a-z0-9]*(?:\s*[,|]\s*[a-z][a-z0-9]*)+)")
                .expect("static effort level pattern")
        });
        let lines = text.lines().collect::<Vec<_>>();
        for (i, line) in lines.iter().enumerate() {
            if option(line) == Some(control)
                && let Some(pos) = line.find(control)
            {
                let mut window_lines = vec![*line];
                for next in lines.iter().skip(i + 1).take(2) {
                    if next.trim_start().starts_with('-') {
                        break;
                    }
                    window_lines.push(*next);
                }
                let window = window_lines.join(" ");
                let tail = &window[pos + control.len()..];
                let found = [paren_pattern.captures(tail), colon_pattern.captures(tail)]
                    .into_iter()
                    .flatten()
                    .min_by_key(|capture| capture.get(0).map_or(usize::MAX, |m| m.start()));
                if let Some(found) = found {
                    values = found[1]
                        .split([',', '|'])
                        .map(str::trim)
                        .map(str::to_owned)
                        .collect();
                    if values.len() > 16 || values.iter().any(|v| v.len() > 64) {
                        values.clear();
                    }
                    break;
                }
            }
        }
    }
    Evidence {
        version_ok: version_code == 0,
        reachable: help_code == 0,
        effort_mechanism: mechanism,
        effort_values: values,
        flags,
    }
}

/// Only picker-visible Codex rows are accepted. Both app-server transports
/// feed this parser but keep their own deadlines, cancellation and framing.
#[derive(Default)]
pub struct CodexCatalog {
    pub(crate) entries: Vec<CodexModel>,
}
pub(crate) struct CodexModel {
    pub id: String,
    pub model: Option<String>,
    pub efforts: Vec<String>,
    pub default: Option<String>,
}

fn effort_token(value: &serde_json::Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

pub fn codex_catalog(
    mut fetch: impl FnMut(serde_json::Value) -> Option<serde_json::Value>,
) -> Option<CodexCatalog> {
    let mut catalog = CodexCatalog::default();
    let mut cursor = None::<String>;
    let mut cursors = BTreeSet::new();
    let mut names = BTreeSet::new();
    for _ in 0..20 {
        let page = fetch(serde_json::json!({"limit":100,"cursor":cursor,"includeHidden":false}))?;
        for row in page["data"].as_array()? {
            match &row["hidden"] {
                serde_json::Value::Bool(true) => continue,
                serde_json::Value::Null | serde_json::Value::Bool(false) => (),
                _ => return None,
            }
            let model = row["model"].as_str();
            if model.is_some_and(|s| s.len() > 256 || s.chars().any(char::is_control)) {
                return None;
            }
            let id = row["id"].as_str().or(model)?;
            if id.trim() != id
                || id.is_empty()
                || id.len() > 256
                || id.chars().any(char::is_control)
                || !names.insert(id.to_owned())
                || names.len() > 500
            {
                return None;
            }
            let mut efforts = vec![];
            if !row["supportedReasoningEfforts"].is_null() {
                for entry in row["supportedReasoningEfforts"].as_array()? {
                    let effort = effort_token(&entry["reasoningEffort"])?;
                    if efforts.len() >= 16 {
                        return None;
                    }
                    efforts.push(effort.to_owned());
                }
            }
            let default = if row["defaultReasoningEffort"].is_null() {
                None
            } else {
                let level = effort_token(&row["defaultReasoningEffort"])?;
                if !efforts.is_empty() && !efforts.iter().any(|v| v == level) {
                    return None;
                }
                Some(level.to_owned())
            };
            catalog.entries.push(CodexModel {
                id: id.to_owned(),
                model: model.map(str::to_owned),
                efforts,
                default,
            });
        }
        if page["nextCursor"].is_null() || page["nextCursor"] == "" {
            return (!catalog.entries.is_empty()).then_some(catalog);
        }
        let next = page["nextCursor"].as_str()?;
        if next.len() > 4096 || !cursors.insert(next.to_owned()) {
            return None;
        }
        cursor = Some(next.to_owned());
    }
    None
}

/// A home identifies the CLI cache namespace, never the account behind it.
fn codex_scope() -> Option<String> {
    let home = crate::common::env_path("CODEX_HOME", crate::common::home().ok()?.join(".codex"));
    home.is_absolute().then(|| {
        crate::common::digest(
            home.canonicalize()
                .unwrap_or(home)
                .as_os_str()
                .as_encoded_bytes(),
        )
    })
}

impl CodexCatalog {
    pub fn cache_rows(
        self,
        fields: &mut BTreeMap<String, String>,
        version: Option<&str>,
    ) -> (Vec<String>, String) {
        let mut models = Vec::new();
        let mut defaults = BTreeMap::new();
        let mut efforts = String::new();
        for row in self.entries {
            if !row.efforts.is_empty() {
                efforts.push_str(&format!("{}\t{}\n", row.id, row.efforts.join(" ")));
            }
            if let Some(level) = row.default {
                defaults.insert(row.id.clone(), level);
            }
            models.push(row.id);
        }
        fields.insert("catalog_scope".into(), codex_scope().unwrap_or_default());
        fields.insert(
            "catalog_observed_at".into(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .to_string(),
        );
        fields.insert(
            "catalog_version".into(),
            version.unwrap_or_default().to_owned(),
        );
        fields.insert(
            "catalog_defaults".into(),
            serde_json::json!(defaults).to_string(),
        );
        fields.insert(
            "catalog_digest".into(),
            catalog_digest(&models.join("\n"), &efforts),
        );
        (models, efforts)
    }
}

fn catalog_digest(models: &str, efforts: &str) -> String {
    crate::common::digest(format!("{}\0{}", models.trim_end_matches('\n'), efforts).as_bytes())
}

/// Scoped caches retain the original CLI version across help-only probes.
/// A torn read or a different CLI home cannot supply a model scale.
pub fn codex_cache_status(
    fields: &BTreeMap<String, String>,
    models: &mut String,
    efforts: &mut String,
) -> &'static str {
    let Some(scope) = fields.get("catalog_scope") else {
        return "legacy";
    };
    let status = if codex_scope().as_ref() != Some(scope) {
        "scope_changed"
    } else if fields.get("catalog_version") != fields.get("cli_version") {
        "version_changed"
    } else if fields.get("catalog_digest") != Some(&catalog_digest(models, efforts)) {
        "inconsistent"
    } else if fields
        .get("catalog_observed_at")
        .and_then(|raw| raw.parse::<u64>().ok())
        .and_then(|at| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs()
                .checked_sub(at)
        })
        .is_none_or(|age| age > 86400)
    {
        "stale"
    } else if fields.get("models_probe").map(String::as_str) != Some("ok") {
        "failed"
    } else {
        return "matched";
    };
    if status != "failed" {
        models.clear();
    }
    efforts.clear();
    status
}

pub fn read_fields(raw: &[u8]) -> BTreeMap<String, String> {
    String::from_utf8_lossy(raw)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

pub fn version_line(raw: &[u8]) -> Option<String> {
    String::from_utf8_lossy(raw)
        .lines()
        .next()
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 160
                && !v.chars().any(char::is_control)
                && oms_scrub::check_outbound(v.as_bytes()).is_ok()
        })
        .map(str::to_owned)
}

pub fn provider_family(provider: &str) -> &'static str {
    match provider {
        "codex" => "openai",
        "claude" => "anthropic",
        "antigravity" | "gemini" => "google",
        "grok" => "xai",
        "qwen" => "alibaba",
        "deepseek" => "deepseek",
        "vibe" => "mistral",
        "muse" => "meta",
        "kimi" => "moonshot",
        _ => "unknown",
    }
}

/// Version/help probes cannot identify the configured family of a multi-model
/// transport. Catalog routing keeps its separate provider-family preference.
pub fn diagnostic_family(provider: &str) -> &'static str {
    match provider {
        "antigravity" | "vibe" => "unknown",
        _ => provider_family(provider),
    }
}

pub fn clean_catalog_rows(provider: &str, raw: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    if provider == "antigravity" {
        return raw
            .lines()
            .filter_map(agy_catalog_row)
            .filter(|row| seen.insert(row.selector))
            .map(|row| match row.label {
                Some(label) => format!("{}\t{label}", row.selector),
                None => row.selector.to_owned(),
            })
            .take(500)
            .collect();
    }
    selectors(raw).take(500).collect()
}

pub fn catalog_selectors(provider: &str, raw: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    if provider == "antigravity" {
        return raw
            .lines()
            .filter_map(agy_catalog_row)
            .filter(|row| seen.insert(row.selector))
            .map(|row| row.selector.to_owned())
            .collect();
    }
    selectors(raw).collect()
}

fn selectors(raw: &str) -> impl Iterator<Item = String> + '_ {
    let mut seen = BTreeSet::new();
    raw.lines().filter_map(move |line| {
        let selector = line.split('\t').next().unwrap_or("").trim();
        (!selector.is_empty()
            && selector != "Fetching available models..."
            && selector.len() <= 256
            && !selector.chars().any(char::is_control)
            && seen.insert(selector))
        .then(|| selector.to_owned())
    })
}

pub fn routable_models(models: &[String], provider: &str) -> Vec<String> {
    static CODEX_ROLE: OnceLock<Regex> = OnceLock::new();
    let role = CODEX_ROLE.get_or_init(|| {
        Regex::new(r"^gpt-([0-9]+)(?:\.([0-9]+))?-(astra|sol|terra|luna)$")
            .expect("static Codex family pattern")
    });
    let tiered = provider == "codex" && models.iter().any(|m| role.is_match(m));
    fn generation(model: &str) -> Option<(u64, u64)> {
        let mut first = None;
        let mut second = 0;
        for segment in model
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
        {
            if !segment.bytes().all(|b| b.is_ascii_digit()) {
                if first.is_some() {
                    break;
                }
                continue;
            }
            let value = segment.parse::<u64>().ok()?;
            if first.is_none() {
                first = Some(value);
            } else {
                second = value;
                break;
            }
        }
        first.map(|a| (a, second))
    }
    fn inferred(model: &str) -> &'static str {
        let model = model.to_ascii_lowercase();
        if model.contains("claude")
            || ["opus", "sonnet", "haiku", "fable"]
                .iter()
                .any(|s| model.starts_with(s))
        {
            "anthropic"
        } else if model.contains("gemini") {
            "google"
        } else if model.contains("gpt-")
            || model.starts_with("o1")
            || model.starts_with("o3")
            || model.starts_with("o4")
        {
            "openai"
        } else if model.contains("grok") {
            "xai"
        } else if model.contains("qwen") {
            "alibaba"
        } else if model.contains("deepseek") {
            "deepseek"
        } else if model.contains("mistral") {
            "mistral"
        } else if model.contains("llama") {
            "meta"
        } else if model.contains("kimi") {
            "moonshot"
        } else {
            "unknown"
        }
    }
    let mut candidates = Vec::new();
    let mut newest = BTreeMap::new();
    let mut major = 0;
    for model in models {
        let model_family = if tiered {
            let Some(capture) = role.captures(model) else {
                continue;
            };
            format!("codex-{}", &capture[3])
        } else {
            let mut detected = inferred(model);
            let primary = provider_family(provider);
            if detected == "unknown" {
                detected = primary;
            }
            if primary != "unknown" && detected != primary {
                continue;
            }
            detected.into()
        };
        let version = generation(model);
        if let Some(version) = version {
            if tiered {
                major = major.max(version.0);
            }
            newest
                .entry(model_family.clone())
                .and_modify(|v: &mut (u64, u64)| *v = (*v).max(version))
                .or_insert(version);
        }
        candidates.push((model, model_family, version));
    }
    candidates
        .into_iter()
        .filter(|(model, family, version)| {
            fixed_effort_model(provider, model).is_some()
                || (newest
                    .get(family)
                    .is_none_or(|latest| version.as_ref() == Some(latest))
                    && (!tiered || version.is_some_and(|v| v.0 == major)))
        })
        .map(|(m, _, _)| m.clone())
        .collect()
}

pub fn parse_effort_scales(raw: &str) -> BTreeMap<String, Vec<String>> {
    let mut scales = BTreeMap::new();
    for line in raw.lines() {
        if let Some((name, scale)) = line.split_once('\t') {
            let values = scale
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if !name.is_empty() && !values.is_empty() {
                scales.insert(name.to_owned(), values);
            }
        }
    }
    scales
}

pub(crate) fn least_codex_effort(supported: &[String]) -> Option<&'static str> {
    SCALE_ORDER
        .iter()
        .copied()
        .filter(|value| *value != "off")
        .find(|s| supported.iter().any(|v| v == s))
}

pub fn union_effort_scales(scales: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut extras = Vec::new();
    for values in scales.values() {
        for value in values {
            if seen.insert(value.as_str()) && !SCALE_ORDER.contains(&value.as_str()) {
                extras.push(value.clone());
            }
        }
    }
    let mut ordered = SCALE_ORDER
        .iter()
        .filter(|effort| seen.contains(**effort))
        .map(|effort| (*effort).to_owned())
        .collect::<Vec<_>>();
    ordered.extend(extras);
    ordered
}

/// Base model -> effort -> exact catalog selector.
pub type AgySelectors = BTreeMap<String, BTreeMap<String, String>>;

pub fn agy_effort_scales_and_selectors(raw: &str) -> (BTreeMap<String, Vec<String>>, AgySelectors) {
    let mut seen_selectors = BTreeSet::new();
    let mut selectors = BTreeMap::<String, BTreeMap<String, String>>::new();
    for row in raw.lines().filter_map(agy_catalog_row) {
        if !seen_selectors.insert(row.selector) {
            continue;
        }
        if let Some(effort) = row.effort {
            selectors
                .entry(row.base_model.to_owned())
                .or_default()
                .entry(effort.to_owned())
                .or_insert_with(|| row.selector.to_owned());
        }
    }
    let scales = selectors
        .iter()
        .map(|(base, map)| {
            let ordered = EFFORTS
                .iter()
                .filter(|effort| map.contains_key(**effort))
                .map(|effort| (*effort).to_owned())
                .collect();
            (base.clone(), ordered)
        })
        .collect();
    (scales, selectors)
}

pub fn cache_text(fields: &BTreeMap<String, String>) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect()
}
