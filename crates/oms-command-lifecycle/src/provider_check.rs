use crate::{
    receipt::Paths,
    runtime::{self as r, Result},
};
use oms_command_providers_skills::model_probe;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

// Quoted examples and comments cannot certify a Rust source definition.
fn rust_code(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut code = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            let mut depth = 1;
            i += 2;
            while i < bytes.len() && depth != 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i] == b'r' {
            let mut quote = i + 1;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            if bytes.get(quote) != Some(&b'"') {
                i += 1;
                continue;
            }
            let hashes = &bytes[i + 1..quote];
            i = quote + 1;
            while i < bytes.len() {
                if bytes[i] == b'"' && bytes[i + 1..].starts_with(hashes) {
                    i += 1 + hashes.len();
                    break;
                }
                i += 1;
            }
        } else if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i] == b'\'' {
            let end = if bytes.get(i + 1) == Some(&b'\\') {
                (i + 3..bytes.len()).find(|&j| matches!(bytes[j], b'\'' | b'\n'))
            } else {
                text[i + 1..].chars().next().map(|c| i + 1 + c.len_utf8())
            };
            let Some(end) = end.filter(|&j| bytes.get(j) == Some(&b'\'')) else {
                i += 1;
                continue;
            };
            i = end + 1;
        } else {
            i += 1;
            continue;
        }
        for byte in &mut code[start..i] {
            if !matches!(*byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(code).expect("source masking preserves UTF-8")
}

/// Display and verification resolve the same evidence, with explicit cells
/// overriding profile defaults. This table never selects or admits a call.
fn cells(table: &Value, spec: &Value) -> Result<serde_json::Map<String, Value>> {
    let mut cells = match spec.get("profile") {
        None => serde_json::Map::new(),
        Some(profile) => table["profiles"]
            .get(profile.as_str().unwrap_or(""))
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| r::Error(2, "unknown provider capability profile".into()))?,
    };
    if let Some(overrides) = spec["overrides"].as_object() {
        cells.extend(overrides.clone());
    }
    let explicit = spec
        .as_object()
        .ok_or_else(|| r::Error(2, "invalid provider definition".into()))?;
    cells.extend(explicit.clone());
    for cell in cells.values_mut() {
        if let Some(name) = cell["$ref"].as_str() {
            *cell = table["refs"]
                .get(name)
                .ok_or_else(|| r::Error(2, "unknown provider capability reference".into()))?
                .clone();
        }
    }
    Ok(cells)
}

pub(crate) fn display(mut table: Value) -> Result<Value> {
    let mut providers = table["providers"].take();
    for (provider, spec) in providers
        .as_object_mut()
        .ok_or_else(|| r::Error(2, "invalid provider definitions".into()))?
    {
        let mut row = cells(&table, spec)?;
        if let Some(binary) = oms_context::provider::builtin_binary(provider) {
            row.insert("harness".into(), json!(binary));
        }
        *spec = Value::Object(row);
    }
    table["providers"] = providers;
    Ok(table)
}

pub(crate) fn check(table: &Value, paths: &Paths) -> Result<Value> {
    let functions = table["functions"]
        .as_array()
        .ok_or_else(|| r::Error(2, "provider functions must be an array".into()))?;
    let providers = table["providers"]
        .as_object()
        .ok_or_else(|| r::Error(2, "provider definitions must be an object".into()))?;
    let mut problems = Vec::<String>::new();
    let mut cache = BTreeMap::<String, Option<String>>::new();
    let mut verified = std::collections::BTreeSet::new();
    for (provider, spec) in providers {
        let cells = cells(table, spec)?;
        for function in functions {
            let name = function["id"]
                .as_str()
                .ok_or_else(|| r::Error(2, "invalid provider function".into()))?;
            let cell = cells.get(name).unwrap_or(&Value::Null);
            let label = format!("{provider}/{name}");
            if !matches!(
                cell["status"].as_str(),
                Some("supported" | "partial" | "unsupported" | "unknown")
            ) {
                problems.push(format!("{label}: invalid status"));
                continue;
            }
            if !matches!(cell["verified"].as_str(), Some("fixture" | "live")) {
                problems.push(format!("{label}: verified must be fixture or live"));
            }
            if !matches!(cell["status"].as_str(), Some("supported" | "partial")) {
                continue;
            }
            if cell["status"] == "partial" && cell["limit"].as_str().is_none_or(str::is_empty) {
                problems.push(format!("{label}: partial needs a limit"));
            }
            for kind in ["impl", "test"] {
                let Some(entries) = cell[kind].as_array().filter(|a| !a.is_empty()) else {
                    problems.push(format!("{label}: missing {kind} evidence"));
                    continue;
                };
                for entry in entries {
                    let Some((file, word)) = entry
                        .as_str()
                        .and_then(|s| s.split_once("::"))
                        .filter(|(_, w)| !w.is_empty())
                    else {
                        problems.push(format!("{label}: invalid {kind} reference"));
                        continue;
                    };
                    let path = Path::new(file);
                    if path.is_absolute()
                        || path
                            .components()
                            .any(|c| !matches!(c, Component::Normal(_)))
                    {
                        problems.push(format!("{label}: unsafe {kind} reference"));
                        continue;
                    }
                    let key = (kind, file.to_owned(), word.to_owned());
                    if verified.contains(&key) {
                        continue;
                    }
                    let text = cache.entry(file.into()).or_insert_with(|| {
                        let full = paths.source.join(path);
                        if !r::physical(&full).is_ok_and(|p| p.starts_with(&paths.source)) {
                            return None;
                        }
                        let text = String::from_utf8(r::read(&full, r::LIMIT).ok()?).ok()?;
                        Some(if file.ends_with(".rs") {
                            rust_code(&text)
                        } else {
                            text
                        })
                    });
                    let symbol = regex::escape(word);
                    let pattern = if file.ends_with(".rs") {
                        format!(
                            r"(?m)^\s*(?:pub(?:\([^)\r\n]*\))?\s+)?(?:(?:async|unsafe|const|extern)\s+)*(?:fn|struct|enum|union|trait|type|const|static)\s+(?:mut\s+)?{symbol}\b"
                        )
                    } else if kind == "impl" && file.ends_with(".py") {
                        format!(
                            r"(?m)^\s*(?:async\s+)?(?:def|class)\s+{symbol}\b|(?m)^{symbol}\s*="
                        )
                    } else if kind == "impl" && file.ends_with(".sh") {
                        format!(r"(?m)^\s*(?:function\s+)?{symbol}\s*\(\)")
                    } else {
                        format!(r"(?:^|[^\w-]){symbol}(?:$|[^\w-])")
                    };
                    if !text
                        .as_ref()
                        .is_some_and(|t| regex::Regex::new(&pattern).is_ok_and(|re| re.is_match(t)))
                    {
                        problems.push(format!(
                            "{label}: {kind} reference not found: {file}::{word}"
                        ));
                    } else {
                        verified.insert(key);
                    }
                }
            }
        }
    }
    Ok(json!({"schema":1,"checked":providers.len(),"problems":problems,"ok":problems.is_empty()}))
}

struct PreparedProvider {
    provider: &'static str,
    binary: &'static str,
    found: Option<std::path::PathBuf>,
    original: String,
    program: Option<std::path::PathBuf>,
}

struct PrefetchedProbe {
    version: Result<crate::Output>,
    help: Option<Result<crate::Output>>,
}

fn run_provider_probe(
    provider: &str,
    program: &Path,
    cwd: &Path,
    flag: &std::sync::atomic::AtomicBool,
) -> PrefetchedProbe {
    let args = model_probe::version_args(provider)
        .iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    let version = r::command(
        program,
        &args,
        cwd,
        None,
        flag,
        std::time::Duration::from_secs(10),
    );
    let help = if version.is_ok() && r::check(flag).is_ok() {
        let help_args = model_probe::help_args(provider)
            .iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>();
        Some(r::command(
            program,
            &help_args,
            cwd,
            None,
            flag,
            std::time::Duration::from_secs(10),
        ))
    } else {
        None
    };
    PrefetchedProbe { version, help }
}

pub(crate) fn models(
    paths: &Paths,
    live: bool,
    strict: bool,
    flag: &std::sync::atomic::AtomicBool,
) -> Result<Value> {
    use std::time::Duration;
    r::child_guard()?;
    r::check(flag)?;
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut families = std::collections::BTreeSet::new();
    let cachedir = std::env::var_os("OMS_CAPABILITY_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or(paths.home.join(".cache"))
                .join("oh-my-setting/capabilities")
        });
    let mut prepared = Vec::new();
    for &(provider, binary) in oms_context::provider::BUILTINS {
        let binary = if provider == "opencode"
            && r::find("opencode", &paths.cwd).is_none()
            && r::find("opencode2", &paths.cwd).is_some()
        {
            "opencode2"
        } else {
            binary
        };
        let found = r::find(binary, &paths.cwd);
        if found.is_none() && !["codex", "claude", "antigravity"].contains(&provider) {
            continue;
        }
        let spelling = crate::agy_surface::resolve_binary(paths, binary.into());
        let original = crate::agy_surface::identity(paths, spelling.as_deref())
            .unwrap_or_else(|_| "absent".into());
        let program = found
            .as_ref()
            .filter(|p| intact(p).unwrap_or(false))
            .cloned();
        prepared.push(PreparedProvider {
            provider,
            binary,
            found,
            original,
            program,
        });
    }
    let prefetched = std::thread::scope(|scope| {
        let handles = prepared
            .iter()
            .map(|entry| {
                entry.program.as_deref().map(|program| {
                    scope.spawn(move || {
                        run_provider_probe(entry.provider, program, &paths.cwd, flag)
                    })
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|handle| {
                handle.map(|h| {
                    h.join().unwrap_or_else(|_| PrefetchedProbe {
                        version: r::fail("provider probe thread panicked"),
                        help: None,
                    })
                })
            })
            .collect::<Vec<_>>()
    });
    r::check(flag)?;
    for (entry, prefetched) in prepared.into_iter().zip(prefetched) {
        let provider = entry.provider;
        let binary = entry.binary;
        let found = entry.found;
        let original = entry.original;
        let family = model_probe::diagnostic_family(provider);
        let cache_file = cachedir.join(format!("{provider}.env"));
        let _cache_guard = r::lock(&cache_file, &paths.cwd)?;
        let existing_models_probe = if r::exists(&cache_file) {
            String::from_utf8_lossy(&r::read(&cache_file, r::LIMIT)?)
                .lines()
                .find_map(|line| {
                    line.split_once('=')
                        .filter(|(key, _)| *key == "models_probe")
                        .map(|(_, value)| value.to_owned())
                })
                .filter(|value| !value.is_empty())
        } else {
            None
        };
        let mut probe_status: Option<&str> = None;
        let mut model_efforts = Vec::<String>::new();
        let mut usable = false;
        let mut reachable = false;
        let mut release = None;
        let mut catalog_rows = Vec::<String>::new();
        let mut evidence = model_probe::Evidence::absent();
        if let (Some(program), Some(probe)) = (entry.program.as_deref(), prefetched) {
            let out = probe.version?;
            r::check(flag)?;
            let version_code = out.0;
            if version_code == 0 {
                release = Some(
                    String::from_utf8_lossy(&out.1)
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(160)
                        .collect::<String>(),
                );
            }
            let out = match probe.help {
                Some(result) => result?,
                None => {
                    r::check(flag)?;
                    return r::fail("provider help probe missing after version probe");
                }
            };
            r::check(flag)?;
            evidence = model_probe::inspect(provider, version_code, out.0, &out.1, &out.2);
            usable = evidence.usable();
            reachable = evidence.reachable;
            if live && usable && reachable {
                if provider == "codex" {
                    probe_status = Some("failed");
                    match crate::mcp_probe::codex_models(program, &paths.cwd, flag) {
                        Ok(result) => {
                            for row in result.as_array().unwrap() {
                                if row["hidden"] == true {
                                    continue;
                                }
                                if let Some(name) = row["id"]
                                    .as_str()
                                    .or_else(|| row["model"].as_str())
                                    .filter(|s| {
                                        !s.is_empty()
                                            && s.len() <= 256
                                            && !s.chars().any(char::is_control)
                                    })
                                {
                                    catalog_rows.push(name.into());
                                    let scale = row["supportedReasoningEfforts"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(|e| e["reasoningEffort"].as_str())
                                        .filter(|s| {
                                            s.chars().all(|c| {
                                                c.is_ascii_lowercase() || c.is_ascii_digit()
                                            }) && !s.is_empty()
                                        })
                                        .collect::<Vec<_>>();
                                    if !scale.is_empty() {
                                        model_efforts.push(format!("{name}\t{}", scale.join(" ")));
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            r::check(flag)?;
                            warnings.push(format!(
                                "{provider}: model catalog unavailable; previous catalog retained"
                            ));
                        }
                    }
                } else if ["antigravity", "opencode"].contains(&provider) {
                    probe_status = Some("failed");
                    let settle = if provider == "antigravity" {
                        let raw = std::env::var("OMS_CAPABILITY_SETTLE_WAIT")
                            .unwrap_or_else(|_| "2".into());
                        let seconds = raw
                            .parse::<f64>()
                            .map_err(|_| r::Error(2, "invalid capability settle wait".into()))?;
                        Duration::try_from_secs_f64(seconds)
                            .map_err(|_| r::Error(2, "invalid capability settle wait".into()))?
                    } else {
                        Duration::ZERO
                    };
                    for _ in 0..2 {
                        let until =
                            std::time::Instant::now()
                                .checked_add(settle)
                                .ok_or_else(|| {
                                    r::Error(2, "capability settle wait exceeds clock range".into())
                                })?;
                        while std::time::Instant::now() < until {
                            r::check(flag)?;
                            std::thread::sleep(
                                until
                                    .saturating_duration_since(std::time::Instant::now())
                                    .min(Duration::from_millis(100)),
                            );
                        }
                        let out = r::command(
                            program,
                            &["models".into()],
                            &paths.cwd,
                            None,
                            flag,
                            Duration::from_secs(30),
                        )?;
                        if out.0 == 0 {
                            catalog_rows = model_probe::clean_catalog_rows(
                                provider,
                                &String::from_utf8_lossy(&out.1),
                            );
                            if !catalog_rows.is_empty() {
                                break;
                            }
                        }
                    }
                    if catalog_rows.is_empty() {
                        warnings.push(format!(
                            "{provider}: model catalog unavailable; previous catalog retained"
                        ));
                    }
                }
            }
            let current_spelling = crate::agy_surface::resolve_binary(paths, binary.into());
            if crate::agy_surface::identity(paths, current_spelling.as_deref())
                .ok()
                .as_ref()
                != Some(&original)
            {
                usable = false;
                reachable = false;
                catalog_rows.clear();
                model_efforts.clear();
                probe_status = Some("failed");
                warnings.push(format!(
                    "{provider}: binary changed during capability probe"
                ));
            }
            if !catalog_rows.is_empty() {
                probe_status = Some("ok");
                r::atomic(
                    &cachedir.join(format!("{provider}.models")),
                    format!("{}\n", catalog_rows.join("\n")).as_bytes(),
                )?;
                if !model_efforts.is_empty() {
                    r::atomic(
                        &cachedir.join(format!("{provider}.efforts")),
                        format!("{}\n", model_efforts.join("\n")).as_bytes(),
                    )?;
                }
            }
        }
        let effort_values = if provider == "codex" && usable {
            let efforts_file = cachedir.join(format!("{provider}.efforts"));
            let scales = if r::exists(&efforts_file) {
                model_probe::parse_effort_scales(&String::from_utf8_lossy(&r::read(
                    &efforts_file,
                    r::LIMIT,
                )?))
            } else {
                BTreeMap::new()
            };
            let union = model_probe::union_effort_scales(&scales);
            if union.is_empty() {
                evidence.effort_values.clone()
            } else {
                union
            }
        } else {
            evidence.effort_values.clone()
        };
        let mut fields = evidence.cache_fields(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| r::Error(2, "clock unavailable".into()))?
                .as_secs(),
        );
        fields.insert("effort_values".into(), effort_values.join(" "));
        fields.insert("binary_key".into(), original);
        fields.insert(
            "models_probe".into(),
            probe_status
                .map(str::to_owned)
                .or(existing_models_probe)
                .unwrap_or_else(|| "skipped".into()),
        );
        let snapshot = model_probe::cache_text(&fields);
        r::atomic(&cache_file, snapshot.as_bytes())?;
        if found.is_none() {
            warnings.push(format!("{provider}: provider binary is not installed"));
        } else if !usable || !reachable {
            errors.push(format!("{provider}: bounded version/help probe failed"));
        }
        if usable && reachable && family != "unknown" {
            families.insert(family);
        }
        let catalog_raw = if !catalog_rows.is_empty() {
            catalog_rows.join("\n")
        } else {
            let file = cachedir.join(format!("{provider}.models"));
            if r::exists(&file) {
                String::from_utf8_lossy(&r::read(&file, r::LIMIT)?).into_owned()
            } else {
                String::new()
            }
        };
        let catalog = model_probe::catalog_selectors(provider, &catalog_raw);
        let routable = model_probe::routable_models(&catalog, provider);
        let configured = if provider == "codex" {
            let file = paths.codex_config()?;
            if r::exists(&file) {
                crate::config::read_toml(&file)
                    .ok()
                    .and_then(|v| v["model"].as_str().map(str::to_owned))
            } else {
                None
            }
        } else {
            None
        };
        let key = |s: &str| {
            s.chars()
                .filter(char::is_ascii_alphanumeric)
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let standing = configured.as_ref().and_then(|name| {
            let wanted = key(name);
            if routable.iter().any(|s| key(s) == wanted) {
                Some(true)
            } else if catalog.iter().any(|s| key(s) == wanted) {
                Some(false)
            } else {
                None
            }
        });
        if standing == Some(false) {
            warnings.push(format!("{provider}: configured default is not routable (previous generation or foreign family)"));
        }
        rows.push(json!({"provider":provider,"binary":binary,"installed":found.is_some(),"usable":usable,"version":release,"provider_default_reachable":reachable,"family":family,"effort_mechanism":evidence.effort_mechanism,"effort_values":effort_values,"configured_default":configured,"configured_default_routable":standing,"routable":routable}));
    }
    if strict && families.len() < 2 {
        errors.push("model-family diversity needs at least two usable families".into());
    }
    Ok(
        json!({"schema":2,"ok":errors.is_empty(),"live_models":live,"require_all":false,"strict_diversity":strict,"providers":rows,"warnings":warnings,"errors":errors}),
    )
}

fn intact(binary: &Path) -> Result<bool> {
    let resolved = std::fs::canonicalize(binary)?;
    for path in [binary, resolved.as_path()] {
        let marker = path.with_file_name(format!(
            "{}.oh-my-setting-managed",
            path.file_name().unwrap().to_string_lossy()
        ));
        if r::exists(&marker) {
            let raw = r::read(&marker, 65536)?;
            let actual = r::hash(&crate::transaction::external_read(&resolved)?);
            let legacy = String::from_utf8_lossy(&raw)
                .strip_prefix("sha256=")
                .is_some_and(|s| s.len() == 65 && s.ends_with('\n') && s.trim_end() == actual);
            let native = r::parse(&raw)
                .is_ok_and(|v| v["owner"] == "oh-my-setting" && v["sha256"] == actual);
            if !legacy && !native {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        process::Command,
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    };

    fn write_fake_provider(bin: &Path, name: &str, version_body: &str, help_body: &str) {
        let path = bin.join(name);
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\n--version)\n{version_body}\n  ;;\n--help)\n{help_body}\n  ;;\n*) exit 2;;\nesac\n"
        );
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn run_isolated_provider_check_test(
        full_test_name: &str,
        setup: impl FnOnce(&Path, &str),
        body: impl FnOnce(&Path, &Paths, &AtomicBool),
    ) {
        if let Some(root) =
            std::env::var_os("OMS_PROVIDER_CHECK_TEST_ROOT").map(std::path::PathBuf::from)
        {
            let paths = Paths::new(&root, &root).unwrap();
            let flag = AtomicBool::new(false);
            body(&root, &paths, &flag);
            return;
        }
        let sleep_bin = r::find("sleep", Path::new("/")).expect("sleep binary on PATH");
        let sleep_cmd = r::shell(sleep_bin.as_os_str()).unwrap();
        let scratch = r::Scratch::new().unwrap();
        let bin = scratch.0.join("bin");
        let caps = scratch.0.join("capabilities");
        let locks = scratch.0.join("locks");
        let home = scratch.0.join("home");
        let tmp = scratch.0.join("tmp");
        for dir in [&bin, &caps, &locks, &home, &tmp] {
            fs::create_dir_all(dir).unwrap();
        }
        setup(&bin, &sleep_cmd);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", full_test_name, "--nocapture"])
            .env_clear()
            .env("PATH", &bin)
            .env("HOME", &home)
            .env("TMPDIR", &tmp)
            .env("OMS_CAPABILITY_DIR", &caps)
            .env("OMS_LOCK_DIR", &locks)
            .env("OMS_PROVIDER_CHECK_TEST_ROOT", &scratch.0)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&child.stderr).into_owned();
        assert!(
            child.status.success(),
            "isolated test {full_test_name} failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            child.status
        );
        assert!(
            stdout.contains("1 passed"),
            "isolated test {full_test_name} did not run 1 test:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    #[test]
    fn models_probes_installed_providers_concurrently_with_identical_rows() {
        run_isolated_provider_check_test(
            "provider_check::tests::models_probes_installed_providers_concurrently_with_identical_rows",
            |bin, sleep_cmd| {
                write_fake_provider(
                    bin,
                    "claude",
                    "  : > \"$TMPDIR/claude-version-ran\"\n  printf 'claude 1.2.3\\n'",
                    &format!(
                        "  [ -f \"$TMPDIR/claude-version-ran\" ] || exit 9\n  : > \"$TMPDIR/claude-help-started\"\n  i=0\n  while [ ! -f \"$TMPDIR/agy-help-started\" ]; do\n    [ \"$i\" -ge 50 ] && exit 10\n    {sleep_cmd} 0.1\n    i=$((i + 1))\n  done\n  printf 'Usage: claude --effort (low|medium|high)\\n'"
                    ),
                );
                write_fake_provider(
                    bin,
                    "agy",
                    "  printf 'agy 2.0.0\\n'",
                    &format!(
                        "  : > \"$TMPDIR/agy-help-started\"\n  i=0\n  while [ ! -f \"$TMPDIR/claude-help-started\" ]; do\n    [ \"$i\" -ge 50 ] && exit 10\n    {sleep_cmd} 0.1\n    i=$((i + 1))\n  done\n  printf '  --effort  Reasoning effort (low|medium|high|max)\\n' >&2"
                    ),
                );
                write_fake_provider(
                    bin,
                    "opencode2",
                    "  printf 'opencode2 0.1.0\\n'",
                    "  printf 'Usage: opencode2\\n'",
                );
            },
            |_root, paths, flag| {
                let report = models(paths, false, false, flag).unwrap();
                assert_eq!(
                    report,
                    json!({
                        "schema": 2,
                        "ok": true,
                        "live_models": false,
                        "require_all": false,
                        "strict_diversity": false,
                        "providers": [
                            {
                                "provider": "codex",
                                "binary": "codex",
                                "installed": false,
                                "usable": false,
                                "version": null,
                                "provider_default_reachable": false,
                                "family": "openai",
                                "effort_mechanism": "absent",
                                "effort_values": [],
                                "configured_default": null,
                                "configured_default_routable": null,
                                "routable": []
                            },
                            {
                                "provider": "claude",
                                "binary": "claude",
                                "installed": true,
                                "usable": true,
                                "version": "claude 1.2.3",
                                "provider_default_reachable": true,
                                "family": "anthropic",
                                "effort_mechanism": "flag",
                                "effort_values": ["low", "medium", "high"],
                                "configured_default": null,
                                "configured_default_routable": null,
                                "routable": []
                            },
                            {
                                "provider": "antigravity",
                                "binary": "agy",
                                "installed": true,
                                "usable": true,
                                "version": "agy 2.0.0",
                                "provider_default_reachable": true,
                                "family": "unknown",
                                "effort_mechanism": "flag",
                                "effort_values": ["low", "medium", "high", "max"],
                                "configured_default": null,
                                "configured_default_routable": null,
                                "routable": []
                            },
                            {
                                "provider": "opencode",
                                "binary": "opencode2",
                                "installed": true,
                                "usable": true,
                                "version": "opencode2 0.1.0",
                                "provider_default_reachable": true,
                                "family": "unknown",
                                "effort_mechanism": "none",
                                "effort_values": [],
                                "configured_default": null,
                                "configured_default_routable": null,
                                "routable": []
                            }
                        ],
                        "warnings": ["codex: provider binary is not installed"],
                        "errors": []
                    })
                );
            },
        );
    }

    #[test]
    fn models_interrupt_stops_concurrent_probes_promptly() {
        run_isolated_provider_check_test(
            "provider_check::tests::models_interrupt_stops_concurrent_probes_promptly",
            |bin, sleep_cmd| {
                write_fake_provider(
                    bin,
                    "claude",
                    "  printf 'claude 1.2.3\\n'",
                    &format!("  : > \"$0.started\"\n  {sleep_cmd} 8\n  printf 'Usage: claude\\n'"),
                );
                write_fake_provider(
                    bin,
                    "agy",
                    "  printf 'agy 2.0.0\\n'",
                    &format!("  : > \"$0.started\"\n  {sleep_cmd} 8\n  printf 'Usage: agy\\n'"),
                );
            },
            |root, paths, flag| {
                let (result, interrupted) = std::thread::scope(|scope| {
                    let interrupter = scope.spawn(|| {
                        let markers =
                            ["claude", "agy"].map(|name| root.join(format!("bin/{name}.started")));
                        let deadline = Instant::now() + Duration::from_secs(30);
                        while !markers.iter().all(|marker| marker.exists()) {
                            assert!(Instant::now() < deadline, "help probes never started");
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        flag.store(true, Ordering::Release);
                        Instant::now()
                    });
                    let result = models(paths, false, false, flag);
                    (result, interrupter.join().unwrap())
                });
                let elapsed = interrupted.elapsed();
                let err = result.expect_err("interrupt should abort models check");
                assert_eq!(err.0, 130, "expected exit code 130, got {err:?}");
                assert!(
                    err.1.contains("interrupted"),
                    "expected interrupted error message, got {err:?}"
                );
                assert!(
                    elapsed < Duration::from_secs(5),
                    "expected prompt interrupt (< 5000 ms), took {} ms",
                    elapsed.as_millis()
                );
                let caps = root.join("capabilities");
                assert!(!caps.join("claude.env").exists());
                assert!(!caps.join("antigravity.env").exists());
            },
        );
    }
}
