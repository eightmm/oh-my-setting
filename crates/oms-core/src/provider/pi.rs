//! Pi as a worker harness over the subscriptions it supports natively. Model
//! ids are `<pi provider>/<model>`, for example `openai-codex/gpt-6-luna`.
use super::*;
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

/// Account sign-ins that Pi documents as subscription plans, with the endpoint
/// each belongs to. Anthropic is left out on purpose: its terms keep plan logins
/// inside its own client. So is `openai`: a sign-in at api.openai.com can be billed
/// per token to an API organization, and nothing tells which.
pub const PLANS: &[(&str, &str)] = &[
    ("openai-codex", "chatgpt.com"),
    ("google-ai-ultra", "generativelanguage.googleapis.com"),
    ("github-copilot", "githubcopilot.com"),
    ("kimi-coding", "api.kimi.com"),
    ("meta", "api.meta.ai"),
    ("xai", "api.x.ai"),
];

/// A worker's tools are those of `worker.ts`, under names that are not Pi's
/// own: were that file not loaded, it would have no tool at all.
const READ_TOOLS: &str = "read_file,list_dir,grep_files,find_files";
const WRITE_TOOLS: &str = "read_file,list_dir,grep_files,find_files,edit_file,write_file,shell";

/// The extension that keeps a worker's tools in its folder. The Pi you use never
/// gets these tools.
pub fn worker(paths: &Paths) -> PathBuf {
    paths.data.join("pi/src/worker.ts")
}

/// What `worker.ts` gets: the folders its tools may read, `dir` first, files in
/// them it may not, ripgrep, and for a write run, confined by `bwrap`, the copy
/// and the boundary of its commands, whose filter lives in `state`.
pub fn worker_env(
    cfg: &Config,
    state: &Path,
    dir: &Path,
    bwrap: Option<&Path>,
) -> Vec<(String, String)> {
    // A path that is not text leaves a value empty, and the extension then no tool.
    fn json(value: &impl serde::Serialize) -> String {
        serde_json::to_string(value).unwrap_or_default()
    }
    // Writes are checked against real paths, as on a cluster whose home is a link.
    let named = dir;
    let dir = &std::fs::canonicalize(dir).unwrap_or_else(|_| dir.into());
    let home = crate::sandbox::home();
    let readable = crate::sandbox::readable(home.as_deref(), &cfg.sandbox_read);
    let read: Vec<&Path> = std::iter::once(dir.as_path())
        .chain(readable.iter().map(PathBuf::as_path))
        .collect();
    let hidden = crate::sandbox::hidden(home.as_deref());
    let mut env = vec![
        ("OMS_READ".to_string(), json(&read)),
        ("OMS_HIDE".to_string(), json(&hidden)),
    ];
    if let Some(rg) = find_program(None, "rg") {
        env.push(("OMS_RG".into(), rg.display().to_string()));
    }
    let filter = crate::sandbox::filter_file(state).ok();
    if let (Some(bwrap), Some(home), Some(filter)) = (bwrap, &home, filter) {
        let shown = crate::sandbox::env();
        let wrap = crate::sandbox::wrap(bwrap, &filter, named, None, home, &readable, &shown);
        env.push(("OMS_COPY".into(), dir.display().to_string()));
        env.push((crate::sandbox::SANDBOX_ENV.into(), json(&wrap)));
    }
    env
}

pub(super) fn message(command: &str, body: &str, id: &str) -> Vec<u8> {
    let row = serde_json::json!({"id":id, "type":command, "message":body});
    format!("{row}\n").into_bytes()
}

pub fn command(job: &Job<'_>) -> Command {
    let mut args: Vec<OsString> = [
        "--mode",
        "rpc",
        "--no-approve",
        "--no-session",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-mcp",
    ]
    .map(Into::into)
    .into();
    let bwrap = match (job.mode, job.copy) {
        (Mode::Write, Some(_)) => job.sandbox,
        _ => None,
    };
    let env = worker_env(
        job.cfg,
        &job.paths.state,
        job.copy.unwrap_or(job.cwd),
        bwrap,
    );
    // What the extension registers follows what it was given.
    let tools = if env
        .iter()
        .any(|(name, _)| name == crate::sandbox::SANDBOX_ENV)
    {
        WRITE_TOOLS
    } else {
        READ_TOOLS
    };
    args.extend(["-e".into(), worker(job.paths).into_os_string()]);
    args.extend(["--tools", tools].map(OsString::from));
    args.extend(["--model", &job.model.id].map(OsString::from));
    if let Some(effort) = job.effort {
        args.extend(["--thinking", effort].map(OsString::from));
    }
    Command {
        args,
        stdin: message("prompt", job.prompt, "start"),
        env,
    }
}

pub(crate) fn tokens(usage: &Value) -> Usage {
    separate_cache(
        maybe_count(usage, "input"),
        maybe_count(usage, "output"),
        usage.get("cacheRead"),
        usage.get("cacheWrite"),
    )
}

pub fn events(row: &Value) -> Vec<Event> {
    match text(row, "type") {
        "response" if text(row, "command") == "steer" => {
            let wire = text(row, "id").into();
            if row["success"] == true && row["data"]["disposition"] == "queued" {
                vec![Event::Received(wire)]
            } else {
                vec![Event::Declined(wire)]
            }
        }
        "response" if row["success"] == false => {
            vec![Event::Error(classify(text(row, "error"), 1))]
        }
        "response"
            if text(row, "command") == "prompt" && row["data"]["disposition"] == "handled" =>
        {
            vec![Event::Error(Failure::new(
                FailureKind::MalformedOutput,
                "Pi handled the prompt without starting a worker",
            ))]
        }
        "session" => vec![Event::Session(text(row, "id").into())],
        "tool_execution_start" => vec![Event::Tool {
            name: text(row, "toolName").into(),
            detail: brief(row.get("args").unwrap_or(&Value::Null)),
            failed: false,
        }],
        "message_end" => {
            let Some(message) = row
                .get("message")
                .filter(|m| text(m, "role") == "assistant")
            else {
                return vec![];
            };
            // Pi reports the two parts of the catalog id separately. Do not
            // infer a missing namespace from the request or strip a nested id.
            let (provider, model) = (text(message, "provider"), text(message, "model"));
            let served = if provider.is_empty() || model.is_empty() {
                model.to_owned()
            } else {
                format!("{provider}/{model}")
            };
            let mut out = vec![Event::Served(served)];
            let body: String = rows(message, "/content")
                .filter(|p| text(p, "type") == "text")
                .map(|p| text(p, "text"))
                .collect();
            if !body.is_empty() {
                out.push(Event::Text(body));
            }
            if let Some(usage) = message.get("usage") {
                out.push(Event::Usage(tokens(usage)));
            }
            if text(message, "stopReason") == "error" {
                out.push(Event::Error(classify(text(message, "errorMessage"), 1)));
            }
            out
        }
        "agent_settled" if row["aborted"] == true => vec![Event::Error(Failure::new(
            FailureKind::Cancelled,
            "Pi aborted the worker",
        ))],
        "agent_settled" => vec![Event::Done(None)],
        _ => vec![],
    }
}

/// Built-ins reviewed against Pi's builtinProviders().auth.apiKey.login. Never
/// accept arbitrary CLI arguments, profile paths or third-party providers here.
pub const KEY_PROVIDERS: &[(&str, &str)] = &[
    ("anthropic", "Anthropic Console"),
    ("openai", "OpenAI"),
    ("google", "Google Gemini"),
    ("openrouter", "OpenRouter"),
    ("deepseek", "DeepSeek"),
    ("mistral", "Mistral"),
    ("amazon-bedrock", "Amazon Bedrock"),
    ("ant-ling", "Ant Ling"),
    ("azure", "Azure"),
    ("baseten", "Baseten"),
    ("cerebras", "Cerebras"),
    ("cloudflare-ai-gateway", "Cloudflare AI Gateway"),
    ("cloudflare-workers-ai", "Cloudflare Workers AI"),
    ("fireworks", "Fireworks"),
    ("github-copilot", "GitHub Copilot"),
    ("google-vertex", "Google Vertex AI"),
    ("groq", "Groq"),
    ("huggingface", "Hugging Face"),
    ("kimi-coding", "Kimi For Coding"),
    ("meta", "Meta"),
    ("minimax", "MiniMax"),
    ("minimax-cn", "MiniMax CN"),
    ("moonshotai", "Moonshot AI"),
    ("moonshotai-cn", "Moonshot AI CN"),
    ("nvidia", "NVIDIA"),
    ("opencode", "OpenCode Zen"),
    ("opencode-go", "OpenCode Go"),
    ("qwen-token-plan", "Qwen Token Plan Team"),
    ("qwen-token-plan-cn", "Qwen Token Plan Team CN"),
    ("qwen-token-plan-individual", "Qwen Token Plan Individual"),
    (
        "qwen-token-plan-individual-cn",
        "Qwen Token Plan Individual CN",
    ),
    ("radius", "Radius"),
    ("together", "Together"),
    ("typesafe", "TypeSafe"),
    ("vercel-ai-gateway", "Vercel AI Gateway"),
    ("xai", "xAI"),
    ("xiaomi", "Xiaomi"),
    ("xiaomi-token-plan-ams", "Xiaomi Token Plan AMS"),
    ("xiaomi-token-plan-cn", "Xiaomi Token Plan CN"),
    ("xiaomi-token-plan-sgp", "Xiaomi Token Plan SGP"),
    ("zai", "Z.AI"),
    ("zai-coding-cn", "Z.AI Coding CN"),
];

pub fn key_provider(id: &str) -> Option<&'static str> {
    KEY_PROVIDERS.iter().find(|p| p.0 == id).map(|p| p.0)
}

// The unsuffixed profile is the original key. Never pass a slot to Pi as a provider.
const SLOTS: [&str; 4] = ["", "~2", "~3", "~4"];

pub fn profile_provider(profile: &str) -> Option<&'static str> {
    let id = profile.split('~').next()?;
    let suffix = &profile[id.len()..];
    if !SLOTS.contains(&suffix) {
        return None;
    }
    key_provider(id)
}

fn key_home(paths: &Paths, id: &str) -> Option<PathBuf> {
    profile_provider(id)?;
    Some(paths.state.join(if id == "anthropic" {
        "pi-console".into()
    } else {
        format!("pi-key-{id}")
    }))
}

/// Only on explicit account inspection. Empty slots do not spawn Pi. Bound the
/// initial check; selecting a provider always checks every one of its slots.
pub async fn key_slots(cfg: &Config, paths: &Paths, selected: Option<&str>) -> Value {
    let mut slots = serde_json::json!({});
    let mut checks = Vec::new();
    for &(provider, _) in KEY_PROVIDERS {
        if selected.is_some_and(|id| id != provider) {
            continue;
        }
        let mut rows = Vec::new();
        for suffix in SLOTS {
            let profile = format!("{provider}{suffix}");
            let empty =
                key_home(paths, &profile).is_some_and(|home| home.try_exists().ok() == Some(false));
            if !empty && checks.len() < 8 {
                checks.push((provider, rows.len(), profile));
            }
            rows.push(if empty {
                Value::from("not_ready")
            } else {
                Value::Null
            });
        }
        slots[provider] = Value::Array(rows);
    }
    for group in checks.chunks(4) {
        for (provider, index, state) in
            crate::runs::together(group.iter().map(|(provider, index, profile)| async move {
                (*provider, *index, console_state(cfg, paths, profile).await)
            }))
            .await
        {
            slots[provider][index] = serde_json::json!(state);
        }
    }
    slots
}

pub fn console_login(cfg: &Config, paths: &Paths, id: &str, create: bool) -> Option<Login> {
    use std::os::unix::fs::MetadataExt;
    let home = key_home(paths, id)?;
    let mut login = cfg.login("pi").ok()?;
    if login.account.home.is_some()
        || cfg.provider("pi").enabled == Some(false)
        || std::env::var_os("PI_CODING_AGENT_DIR").is_some()
    {
        return None;
    }
    if create {
        crate::store::private_dir(&home).ok()?;
    }
    let meta = home.symlink_metadata().ok()?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return None;
    }
    login.id = format!("{id}-console");
    login.account.home = Some(home);
    login.account.pi_provider = Some(profile_provider(id)?.into());
    login.account.metered = true;
    Some(login)
}

pub fn console_allowed(cfg: &Config, id: &str) -> bool {
    let Some(id) = profile_provider(id) else {
        return false;
    };
    id != "typesafe"
        && !cfg.billing.never_pay
        && (cfg.metered_allowed() || cfg.billing.allow_main_providers.iter().any(|p| p == id))
}

pub fn console_session(
    cfg: &Config,
    paths: &Paths,
    dir: &std::path::Path,
    id: &str,
) -> Result<Login> {
    if console_allowed(cfg, id)
        && let Some(provider) = profile_provider(id)
        && !crate::config::Project::load(dir)?.denies("pi", provider)
        && let Some(login) = console_login(cfg, paths, id, false)
    {
        return Ok(login);
    }
    Err(Failure::invalid(
        "Pi API session is unavailable or not allowed here",
    ))
}

pub async fn console_state(cfg: &Config, paths: &Paths, id: &str) -> Option<&'static str> {
    if !key_home(paths, id)?.try_exists().ok()? {
        return Some("not_ready");
    }
    let login = console_login(cfg, paths, id, false)?;
    let id = profile_provider(id)?;
    let probe = Probe {
        login: &login,
        cfg,
        paths,
        program: Kind::Pi.find(cfg)?,
    };
    let mut spec = probe.spec(&auth_args(id));
    spec.timeout = Duration::from_secs(8);
    let (code, out, _) = process::capture(spec).await.ok()?;
    let row: Value = serde_json::from_str(&out).ok()?;
    if text(&row, "provider") != id || text(&row, "reason") == "provider_not_found" {
        return None;
    }
    match (code, text(&row, "status"), text(&row, "authType")) {
        (0, "ready", "api_key") => Some("api_key"),
        (1, "not_ready", _) => Some("not_ready"),
        _ => None,
    }
}

/// Explicit operator check only. Do not refresh, enumerate models, or return CLI output.
pub async fn sign_ins(
    cfg: &Config,
    paths: &Paths,
    selected: Option<&str>,
) -> (Value, Option<&'static str>) {
    let mut result = serde_json::json!({});
    let mut shared = None;
    let (Ok(login), Some(program)) = (cfg.login("pi"), Kind::Pi.find(cfg)) else {
        return (result, shared);
    };
    if cfg.provider("pi").enabled == Some(false)
        || login.account.home.is_some()
        || std::env::var_os("PI_CODING_AGENT_DIR").is_some()
    {
        return (result, shared);
    }
    let probe = Probe {
        login: &login,
        cfg,
        paths,
        program,
    };
    let check = |id| {
        let mut spec = probe.spec(&auth_args(id));
        spec.timeout = Duration::from_secs(8);
        async move {
            let (code, out, _) = process::capture(spec).await.ok()?;
            let row: Value = serde_json::from_str(&out).ok()?;
            let status = match (code, text(&row, "status"), text(&row, "authType")) {
                (0, "ready", "oauth") => "oauth",
                (0, "ready", _) => "configured",
                (1, "not_ready", _) => "not_ready",
                _ => return None,
            };
            // Only an exact, explicitly empty profile can be offered for registration.
            let key = if text(&row, "provider") != id {
                None
            } else {
                match (status, text(&row, "authType"), text(&row, "reason")) {
                    ("not_ready", _, "credentials_not_configured") => Some("empty"),
                    ("oauth", _, _) => Some("oauth"),
                    ("configured", "api_key", _) => Some("api_key"),
                    ("configured", _, _) => Some("configured"),
                    _ => None,
                }
            };
            Some((id, status, key))
        }
    };
    let defaults = ["openai-codex", "anthropic", "google-ai-ultra"];
    let ids = selected.as_slice();
    let ids = if ids.is_empty() { &defaults[..] } else { ids };
    for (id, state, key) in crate::runs::together(ids.iter().copied().map(check))
        .await
        .into_iter()
        .flatten()
    {
        result[id] = serde_json::json!(state);
        if id == selected.unwrap_or("anthropic") {
            shared = key;
        }
    }
    (result, shared)
}

fn auth_args(id: &str) -> [&str; 6] {
    ["auth", "check", "--provider", id, "--json", "--no-refresh"]
}

pub async fn probe(p: &Probe<'_>, s: &mut Status) {
    s.transport = "pi_native".into();
    // Pi has no sandbox of its own: its tools get one from OMS.
    if let Err(why) = loads(p).await {
        s.capabilities.unavailable();
        s.notes.push(format!("cannot run here: {why}"));
    } else {
        let home = crate::sandbox::home();
        for why in crate::sandbox::refused(&p.cfg.sandbox_read, home.as_deref()) {
            s.notes.push(format!("sandbox_read leaves out {why}"));
        }
        match crate::sandbox::check(&p.paths.state, home.as_deref(), &p.cfg.sandbox_read).await {
            Ok(bwrap) => s.sandbox = Some(bwrap),
            Err(why) => {
                s.capabilities.set(Capability::Write, Support::Unavailable);
                s.capabilities
                    .set(Capability::Sandbox, Support::Unavailable);
                s.notes.push(format!("read-only here: {why}"));
            }
        }
    }
    let only = p.login.account.pi_provider.as_deref();
    s.models_source = "pi get_available_models".into();
    // Only a successful, empty catalog is evidence of missing logins.
    let rows = match probe_list(p, "get_available_models", "models", &[]).await {
        Ok(rows) => rows,
        Err(error) => {
            s.capabilities.unavailable();
            s.notes
                .push(format!("cannot run here: model catalog: {error}"));
            return;
        }
    };
    let rows: Vec<_> = rows
        .iter()
        .filter(|row| only.is_none_or(|only| text(row, "provider") == only))
        .collect();
    let own = p.cfg.provider("pi").own_hosts.unwrap_or_default();
    let place = |row: &Value| location(text(row, "baseUrl"), &own);
    // Providers with a login or a custom provider in Pi; one asked for by name even without models.
    let mut names: Vec<&str> = only.into_iter().collect();
    for row in &rows {
        let name = text(row, "provider");
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.len() > MAX_PROVIDERS {
        s.notes.push(format!(
            "Pi has {} providers; the first {MAX_PROVIDERS} are shown",
            names.len()
        ));
        names.truncate(MAX_PROVIDERS);
    }
    // Only an endpoint of the user's own needs no login to be counted.
    let remote = |name: &&str| {
        let mut of = rows.iter().filter(|r| text(r, "provider") == *name);
        only.is_some_and(|only| only == *name) || of.any(|r| place(r) == Location::Cloud)
    };
    let asked: Vec<&str> = names.iter().copied().filter(remote).collect();
    let mut logins: Vec<(String, String)> = Vec::new();
    // Three at a time: one CLI is not given more processes than that at once.
    for some in asked.chunks(3) {
        let check = async |id: &&str| {
            // Only the kind of credential is read, never its value.
            let args = auth_args(id);
            let row = p.json(&args).await.unwrap_or_default();
            (text(&row, "status") == "ready")
                .then(|| (id.to_string(), text(&row, "authType").to_string()))
        };
        let checked = crate::runs::together(some.iter().map(check)).await;
        logins.extend(checked.into_iter().flatten());
    }
    for name in &asked {
        if !logins.iter().any(|(id, _)| id == name) {
            s.notes.push(format!("no login for {name} in Pi"));
        }
    }
    let auth = |name: &str| {
        logins
            .iter()
            .find(|(id, _)| *id == name)
            .map(|(_, kind)| kind.as_str())
    };
    for row in &rows {
        let provider = text(row, "provider");
        if !names.contains(&provider) {
            continue;
        }
        let at = place(row);
        let billing = match (at, auth(provider)) {
            (Location::Local | Location::Remote, _) => Billing::Local,
            (_, None) => continue,
            (_, Some("oauth")) if provider == "anthropic" => {
                let note = "Pi's Anthropic login is not used for workers; claude is".to_string();
                if !s.notes.contains(&note) {
                    s.notes.push(note);
                }
                continue;
            }
            (_, Some(kind)) => class(provider, kind, text(row, "baseUrl")),
        };
        let plan = PLANS.iter().any(|(id, _)| *id == provider);
        let note = match provider {
            _ if billing != Billing::Unknown => None,
            "openai" => Some(
                "openai: a sign-in at api.openai.com can be billed per token \
                 to an API organization, which OMS cannot tell"
                    .to_string(),
            ),
            _ if plan => Some(format!(
                "{provider} points to another endpoint, so it is no plan"
            )),
            _ => None,
        };
        if let Some(note) = note
            && !s.notes.contains(&note)
        {
            s.notes.push(note);
        }
        s.models.push(ModelInfo {
            efforts: efforts(row),
            quota_group: Some(provider.into()),
            context_window: row.get("contextWindow").and_then(Value::as_u64),
            billing: Some(billing),
            execution_location: Some(at),
            endpoint: (billing == Billing::Local).then(|| bare(text(row, "baseUrl"))),
            ..ModelInfo::named(format!("{provider}/{}", text(row, "id")))
        });
    }
    let has = |b: Billing| s.models.iter().any(|m| m.billing == Some(b));
    let Some(billing) = [
        Billing::Subscription,
        Billing::Local,
        Billing::Metered,
        Billing::Unknown,
    ]
    .into_iter()
    .find(|b| has(*b)) else {
        s.auth = Auth::Required;
        let told = |n: &String| n.starts_with("no login for") || n.starts_with("Pi's Anthropic");
        if !s.notes.iter().any(told) {
            s.notes.push("no login in Pi".into());
        }
        return;
    };
    (s.auth, s.billing) = (Auth::Ok, billing);
    let of = |b: Billing| {
        let mut names: Vec<&str> = Vec::new();
        for m in s.models.iter().filter(|m| m.billing == Some(b)) {
            let name = m.quota_group.as_deref().unwrap_or_default();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names.join(", ")
    };
    let plans = of(Billing::Subscription);
    let ways = [
        (
            Billing::Unknown,
            "billing unknown, so they run only when named",
        ),
        (Billing::Metered, "API keys, paid per use"),
        (
            Billing::Local,
            if p.cfg.local.auto {
                "on computers of yours; once a run on one has succeeded, OMS also picks it \
                 for light work while its server answers"
            } else {
                "on computers of yours; they run only when named"
            },
        ),
    ];
    let notes: Vec<_> = ways
        .into_iter()
        .filter(|(b, _)| has(*b))
        .map(|(b, what)| format!("{what}: {}", of(b)))
        .collect();
    s.auth_method = Some(if plans.is_empty() { of(billing) } else { plans });
    if has(Billing::Subscription) {
        // Another tool's reading could be of another account.
        s.notes
            .push("Pi does not report accounts or plan limits".into());
    }
    s.notes.extend(notes);
}

/// Whether Pi loads the worker extension, which it answers without a model.
async fn loads(p: &Probe<'_>) -> std::result::Result<(), String> {
    let missing = "Pi runs need the OMS Pi extension; run scripts/install.sh";
    let file = worker(p.paths);
    let file = file.to_str().filter(|_| file.is_file()).ok_or(missing)?;
    let commands = probe_list(p, "get_commands", "commands", &["-e", file])
        .await
        .map_err(|e| format!("Pi did not start: {e}"))?;
    let listed = commands.iter().any(|row| text(row, "name") == "oms-worker");
    listed
        .then_some(())
        .ok_or_else(|| "the OMS Pi extension does not load; run scripts/install.sh".into())
}

/// Providers whose logins are checked in one probe, a process each.
const MAX_PROVIDERS: usize = 24;

/// Who pays for a model behind a login of `kind` in the cloud. A plan counts only at
/// its own endpoint.
fn class(provider: &str, kind: &str, url: &str) -> Billing {
    let plan = PLANS.iter().find(|(id, _)| *id == provider);
    match kind {
        "oauth" if plan.is_some_and(|(_, host)| is_at(url, host)) => Billing::Subscription,
        "api_key" => Billing::Metered,
        _ => Billing::Unknown,
    }
}

/// The parts of an `http` or `https` address that say where it goes. None for anything
/// a URL parser could read otherwise: a `\`, a space, `%` or another sign in the host.
struct Address {
    tls: bool,
    /// Lower case, without the brackets of an IPv6 address.
    host: String,
    port: u16,
    /// Without query or fragment.
    path: String,
}

fn address(url: &str) -> Option<Address> {
    if url.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let tls = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        _ => return None,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let path = tail
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_string();
    let place = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = match place.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            (
                host,
                after.strip_prefix(':').or(after.is_empty().then_some(""))?,
            )
        }
        None => place.rsplit_once(':').unwrap_or((place, "")),
    };
    let name = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    if host.is_empty() || !place.starts_with('[') && !host.chars().all(name) {
        return None;
    }
    let port = match port {
        "" if tls => 443,
        "" => 80,
        port => port.parse().ok()?,
    };
    Some(Address {
        tls,
        host: host.to_ascii_lowercase(),
        port,
        path,
    })
}

impl Address {
    /// This computer: `localhost` or a loopback address, an IPv4 one inside IPv6 too.
    fn loopback(&self) -> bool {
        match self.host.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V6(v6)) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
            Ok(ip) => ip.is_loopback(),
            Err(_) => self.host == "localhost",
        }
    }
    fn shown(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let host = match self.host.contains(':') {
            true => format!("[{}]", self.host),
            false => self.host.clone(),
        };
        format!("{scheme}://{host}:{}{}", self.port, self.path)
    }
}

/// Where an endpoint is: this computer, one the user named, or anywhere else.
fn location(url: &str, own: &[String]) -> Location {
    match address(url) {
        Some(a) if a.loopback() => Location::Local,
        Some(a) if own.iter().any(|o| o.eq_ignore_ascii_case(&a.host)) => Location::Remote,
        _ => Location::Cloud,
    }
}

/// The server behind an endpoint, the same for every name of this computer.
pub fn server(endpoint: &str) -> String {
    match address(endpoint) {
        Some(a) if a.loopback() => format!("loopback:{}", a.port),
        Some(a) => format!("{}:{}", a.host, a.port),
        None => endpoint.into(),
    }
}

/// Offline Pi discovery. An RPC failure is not an empty list.
async fn probe_list(
    p: &Probe<'_>,
    method: &str,
    field: &str,
    extra: &[&str],
) -> Result<Vec<Value>> {
    let args = [
        "--mode",
        "rpc",
        "--no-session",
        "--offline",
        "--no-extensions",
        "--no-skills",
        "--no-mcp",
        "--no-approve",
    ];
    let ask = format!("{{\"id\":\"1\",\"type\":\"{method}\"}}\n");
    let [mut reply] = p
        .ask::<1>(&[&args[..], extra].concat(), &ask, |row| {
            (text(row, "id") == "1").then(|| (0, row.clone()))
        })
        .await?;
    if reply["success"] == false || !reply["error"].is_null() {
        return Err(classify(text(&reply, "error"), 1));
    }
    reply
        .get_mut("data")
        .and_then(|data| data.get_mut(field))
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .ok_or_else(|| {
            Failure::new(
                FailureKind::TransportError,
                format!("Pi {method}: missing {field}"),
            )
        })
}

/// An address without user name, password, query or fragment, any of which may hold a key.
fn bare(url: &str) -> String {
    address(url).map(|a| a.shown()).unwrap_or_default()
}

/// Within this, a server of the user's answers or counts as down.
const ANSWER: Duration = Duration::from_secs(1);
/// Total budget for checking all local routing candidates together.
const ROUTE_HEALTH_DEADLINE: Duration = Duration::from_millis(1250);
/// Most distinct local servers checked in one sweep.
const MAX_HEALTH_SERVERS: usize = 8;
/// How long one answer about a server holds, for every session of this user.
pub const HEALTH_SECS: i64 = 60;

/// What a server listed: the ids it serves, or why it gave no list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Listed {
    models: Vec<String>,
    error: Option<String>,
}

fn health_of(model: &ModelInfo, listed: &Listed, at: i64) -> Health {
    // Pi's id is `<provider>/<id the server knows>`.
    let id = model.id.split_once('/').map_or(&*model.id, |(_, id)| id);
    let why = match &listed.error {
        Some(error) => Some(error.clone()),
        None if listed.models.iter().any(|m| m == id) => None,
        None => Some(format!("its server does not list {id}")),
    };
    Health {
        up: why.is_none(),
        why,
        checked_at: at,
    }
}

async fn listing(endpoint: &str) -> Listed {
    match served(endpoint).await {
        Ok(models) => Listed {
            models,
            error: None,
        },
        Err(error) => Listed {
            models: Vec::new(),
            error: Some(error),
        },
    }
}

async fn cached_listing(
    store: &crate::store::Store,
    endpoint: &str,
    anew: bool,
) -> Option<(Listed, i64)> {
    let name = crate::cache::name("local", &[endpoint]);
    let fresh = |_: &Listed, age: i64| age < HEALTH_SECS;
    // Down is an answer too: an error would hold off the next look for minutes.
    let read = async |_| Ok(listing(endpoint).await);
    let reading = crate::cache::shared(store, &name, anew, fresh, read)
        .await
        .ok()?;
    Some((reading.value?, reading.observed_at))
}

// Keep the caller's priority order. Aliases of one server cost one slot.
fn servers<'a>(urls: impl Iterator<Item = &'a str>) -> impl Iterator<Item = &'a str> {
    let mut seen = BTreeSet::new();
    urls.filter(move |url| seen.insert(*url))
        .take(MAX_HEALTH_SERVERS)
}

/// One bounded, keyless list per distinct loopback server for the Hub. Do not
/// change routing's cache or treat a list as a successful model run.
pub async fn panel_health(providers: &mut [Status]) {
    let urls = providers
        .iter()
        .flat_map(|p| &p.models)
        .filter(|m| m.execution_location == Some(Location::Local))
        .filter_map(|m| m.endpoint.as_deref())
        .filter(|url| address(url).is_some_and(|a| a.loopback() && !a.tls));
    let answers = crate::runs::together(
        servers(urls).map(|url| async move { (url.to_owned(), listing(url).await) }),
    )
    .await;
    let now = crate::now();
    for model in providers.iter_mut().flat_map(|p| &mut p.models) {
        if model.execution_location == Some(Location::Local) {
            model.health = answers
                .iter()
                .find(|(url, _)| model.endpoint.as_ref() == Some(url))
                .map(|(_, listed)| health_of(model, listed, now));
        }
    }
}

/// Fills `health` for all local candidates in `models` using the shared cached
/// listing per distinct endpoint, concurrently up to `MAX_HEALTH_SERVERS`
/// within `ROUTE_HEALTH_DEADLINE`. Unchecked or timed-out endpoints stay
/// unknown (`None`).
pub(crate) async fn route_health(
    store: &crate::store::Store,
    models: &mut [ModelInfo],
    unused: bool,
) {
    // Fresh listings already attached by Manager::verify do not consume a
    // network slot. A second request can thus cover the next eight servers.
    let now = crate::now();
    let fresh = |m: &ModelInfo| {
        m.health
            .as_ref()
            .is_some_and(|h| (0..HEALTH_SECS).contains(&now.saturating_sub(h.checked_at)))
    };
    let urls = models
        .iter()
        .filter(|m| m.last_verified_at.is_some())
        .chain(
            models
                .iter()
                .filter(|m| unused && m.last_verified_at.is_none() && m.on_this_host()),
        )
        .filter(|m| !fresh(m))
        .filter_map(|m| m.endpoint.as_deref());
    let deadline = tokio::time::Instant::now() + ROUTE_HEALTH_DEADLINE;
    let answers = crate::runs::together(servers(urls).map(|url| async move {
        let reading = tokio::time::timeout_at(deadline, cached_listing(store, url, false))
            .await
            .ok()
            .flatten();
        (url.to_owned(), reading)
    }))
    .await;
    for model in models.iter_mut() {
        if model.endpoint.is_some() && !fresh(model) {
            model.health = answers
                .iter()
                .find(|(url, _)| model.endpoint.as_ref() == Some(url))
                .and_then(|(_, reading)| reading.as_ref())
                .map(|(listed, at)| health_of(model, listed, *at));
        }
    }
}

/// Whether the server of a model on a computer of the user's lists it now, from an
/// answer of the last minute when one is kept and `anew` is false. None for any other
/// model.
pub async fn health(store: &crate::store::Store, model: &ModelInfo, anew: bool) -> Option<Health> {
    let endpoint = model.endpoint.as_deref()?;
    let (listed, observed_at) = cached_listing(store, endpoint, anew).await?;
    Some(health_of(model, &listed, observed_at))
}

fn kept_listing(store: &crate::store::Store, model: &ModelInfo) -> Option<(Listed, i64)> {
    let name = crate::cache::name("local", &[model.endpoint.as_deref()?]);
    let reading = crate::cache::peek::<Listed>(store, &name)?;
    Some((reading.value?, reading.observed_at))
}

/// The last answer about the server of a model, however old, without asking it.
pub fn kept_health(store: &crate::store::Store, model: &ModelInfo) -> Option<Health> {
    let (listed, at) = kept_listing(store, model)?;
    Some(health_of(model, &listed, at))
}

/// Read each saved listing once without retaining other servers' listings.
pub(crate) fn fill_health(store: &crate::store::Store, models: &mut [ModelInfo]) {
    let mut local: Vec<_> = models
        .iter_mut()
        .filter(|m| m.endpoint.is_some() || m.health.is_some())
        .collect();
    local.sort_unstable_by(|a, b| a.endpoint.cmp(&b.endpoint));
    for group in local.chunk_by_mut(|a, b| a.endpoint == b.endpoint) {
        let reading = kept_listing(store, group[0]);
        for model in group {
            model.health = reading
                .as_ref()
                .map(|(listed, at)| health_of(model, listed, *at));
        }
    }
}

/// The ids a server of the user's lists at `GET {base}/models`, the OpenAI-style list
/// that Pi's custom providers serve. Plain HTTP only, no key, no model call.
async fn served(base: &str) -> std::result::Result<Vec<String>, String> {
    let to = address(base).ok_or("its address cannot be checked")?;
    if to.tls {
        return Err("only plain http addresses are checked".into());
    }
    let late = || format!("its server did not answer within {} s", ANSWER.as_secs());
    let until = std::time::Instant::now() + ANSWER;
    let path = format!("{}/models", to.path.trim_end_matches('/'));
    let answer = tokio::time::timeout(
        ANSWER,
        tokio::task::spawn_blocking(move || ask(&to, &path, until)),
    )
    .await
    .map_err(|_| late())?
    .map_err(|_| late())?
    .map_err(|e| format!("its server did not answer: {e}"))?;
    listed(&answer)
}

/// Load gauges read from a loopback server's `/metrics` endpoint. Requests are those of
/// the whole server, as `[local] workers` is; the KV cache is that of its fullest engine.
#[derive(Default, Debug, Clone, PartialEq, Serialize)]
pub struct Load {
    running: Option<usize>,
    waiting: Option<usize>,
    kv_fraction: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    queue_mean_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_mean_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation_tokens_total: Option<usize>,
    #[serde(skip)]
    counters: Counters,
}

// A histogram average needs both components on exactly the same schedulers.
// Duplicate or mixed levels of aggregation are ambiguous, so omit the reading.
#[derive(Default, Debug, Clone, PartialEq)]
struct Counters {
    schedulers: u64,
    queue: Option<(f64, usize)>,
    ttft: Option<(f64, usize)>,
    // Sorted by scheduler, bounded by the scrape, kept without the labels.
    parts: Vec<[Option<f64>; 5]>,
}

fn mean_ms((secs, n): (f64, usize)) -> Option<f64> {
    let mean = secs / n as f64 * 1000.0;
    (mean >= 0.0 && mean.is_finite()).then_some(mean)
}

impl Load {
    /// All clients between two observations, including activity outside OMS.
    /// Different scheduler sets or reset counters do not make a rate.
    pub fn interval(&self, old: &Self, elapsed: std::time::Duration) -> Option<Value> {
        if self.counters.schedulers != old.counters.schedulers || elapsed.is_zero() {
            return None;
        }
        // A decrease may mean a restart. Other counters can already have
        // caught up, or another engine can hide the drop in the totals.
        let prior = old.counters.parts.iter().flatten();
        for (new, prior) in self.counters.parts.iter().flatten().zip(prior) {
            if let (Some(a), Some(b)) = (new, prior)
                && *a >= 0.0
                && a < b
            {
                return None;
            }
        }
        let mean = |new: Option<(f64, usize)>, old: Option<(f64, usize)>| {
            let (a, b) = (new?, old?);
            mean_ms((a.0 - b.0, a.1.checked_sub(b.1)?))
        };
        let output = self
            .generation_tokens_total
            .zip(old.generation_tokens_total)
            .and_then(|(a, b)| a.checked_sub(b));
        Some(serde_json::json!({
            "queue_mean_ms": mean(self.counters.queue, old.counters.queue),
            "ttft_mean_ms": mean(self.counters.ttft, old.counters.ttft),
            "generation_tokens_per_second": output.map(|n| n as f64 / elapsed.as_secs_f64())
        }))
    }
}

/// Loopback `/metrics` gauges, bounded and keyless. Never probe remote hosts,
/// send credentials, retain labels, or infer capacity from the name of a model.
pub async fn gauges(endpoint: &str) -> Option<Load> {
    sample(endpoint, None).await
}

async fn sample(endpoint: &str, watch: Option<&mut Recheck>) -> Option<Load> {
    let to = address(endpoint)?;
    if to.tls || !to.loopback() || to.path.trim_end_matches('/') != "/v1" {
        return None;
    }
    let limit = std::time::Duration::from_millis(200);
    let until = std::time::Instant::now() + limit;
    let read = tokio::task::spawn_blocking(move || ask(&to, "/metrics", until));
    let reply = tokio::time::timeout(limit, read).await.ok()?.ok()?.ok()?;
    let (head, body) = std::str::from_utf8(&reply).ok()?.split_once("\r\n\r\n")?;
    if head.split_whitespace().nth(1) != Some("200") {
        return None;
    }
    for (name, value) in head.lines().filter_map(|l| l.split_once(':')) {
        if name.eq_ignore_ascii_case("age") && value.trim().parse::<u64>().ok()? > 2 {
            return None;
        }
    }
    readings(body, watch)
}

const KV_PRESSURE: f64 = 0.95;

// Only an automatic choice needs this, for at most two bounded scrapes.
// Keep fingerprints of pressured schedulers, not their labels. A fresh
// second value removes the old observation; the new load stands on its own.
#[derive(Default)]
struct Recheck {
    second: bool,
    queue: BTreeSet<u64>,
    kv: BTreeSet<u64>,
}

fn observe(set: &mut BTreeSet<u64>, second: bool, busy: bool, scheduler: [Option<&str>; 2]) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if !busy && !second {
        return;
    }
    let mut id = DefaultHasher::new();
    scheduler.hash(&mut id);
    if second {
        set.remove(&id.finish());
    } else {
        set.insert(id.finish());
    }
}

/// A loopback server may also be serving other clients. Only a positive
/// reading adds backpressure. Never probe remote hosts, send credentials,
/// retain labels, or infer capacity from the name of a model.
pub async fn pressure(endpoint: &str, workers: usize, confirm: bool) -> Option<&'static str> {
    let mut missing = Recheck::default();
    let first = sample(endpoint, confirm.then_some(&mut missing)).await?;
    let reason = pressure_of(&first, workers)?;
    // Only a queued request or high KV reading that would change the choice
    // merits a second look. Never defer a hard worker limit.
    if !confirm || first.running.is_some_and(|n| n >= workers) {
        return Some(reason);
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    // A partial scrape can report active requests but omit the very
    // gauge we came back for. Only a new reading can clear that signal.
    missing.second = true;
    let Some(mut second) = sample(endpoint, Some(&mut missing)).await else {
        return Some(reason);
    };
    if !missing.queue.is_empty() {
        second.waiting = first.waiting;
    }
    if !missing.kv.is_empty() {
        second.kv_fraction = first.kv_fraction;
    }
    pressure_of(&second, workers)
}

fn whole(value: f64) -> Option<usize> {
    // 2^53 - 1: largest integer represented exactly in f64.
    const MAX_EXACT: f64 = 9_007_199_254_740_991.0;
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > MAX_EXACT {
        return None;
    }
    usize::try_from(value as u64).ok()
}

/// Requests of one gauge by `engine` and `model_name`, all that tells vLLM's schedulers apart.
type Counts<'a> = BTreeMap<[Option<&'a str>; 2], usize>;

/// The requests of a whole server: those of its engines and models add up. A sample without
/// an engine or model may be the total of those that have it, so samples with both, either
/// or neither are summed apart, and the largest of these sums counts.
fn total(counts: Counts) -> Option<usize> {
    let mut sums = BTreeMap::<_, usize>::new();
    for (scheduler, n) in counts {
        let sum = sums.entry(scheduler.map(|l| l.is_some())).or_default();
        *sum = sum.saturating_add(n);
    }
    sums.into_values().max()
}

// Queue and first token sum/count pairs, then generated tokens. A nonempty
// set of schedulers with a missing or repeated sample invalidates that metric.
type Samples<'a> = BTreeMap<[Option<&'a str>; 2], [Option<f64>; 5]>;

fn summarize(samples: Samples<'_>, out: &mut Load) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let Some(shape) = samples.keys().next().map(|k| k.map(|s| s.is_some())) else {
        return;
    };
    let mut identity = DefaultHasher::new();
    for key in samples.keys() {
        if key.map(|s| s.is_some()) != shape {
            return;
        }
        key.hash(&mut identity);
    }
    let total = |i: usize| {
        samples.values().try_fold(0.0, |sum, s| {
            let n = s[i]?;
            (n >= 0.0 && (sum + n).is_finite()).then_some(sum + n)
        })
    };
    let pair = |i| Some((total(i)?, whole(total(i + 1)?)?));
    out.generation_tokens_total = total(4).and_then(whole);
    out.counters = Counters {
        schedulers: identity.finish(),
        queue: pair(0),
        ttft: pair(2),
        parts: samples.into_values().collect(),
    };
    out.queue_mean_ms = out.counters.queue.and_then(mean_ms);
    out.ttft_mean_ms = out.counters.ttft.and_then(mean_ms);
}

#[cfg(test)]
fn parse_gauges(body: &str) -> Option<Load> {
    readings(body, None)
}

fn readings(body: &str, mut watch: Option<&mut Recheck>) -> Option<Load> {
    // To Prometheus an empty label is a missing one, so only a value of some length matches.
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"([a-zA-Z0-9_]+)\s*=\s*"((?:[^"\\]|\\.)+)""#).unwrap());
    let now = crate::millis();
    let mut out = Load::default();
    let (mut running, mut waiting) = (Counts::new(), Counts::new());
    let mut samples = Samples::new();
    const COUNTERS: [&str; 5] = [
        "vllm:request_queue_time_seconds_sum",
        "vllm:request_queue_time_seconds_count",
        "vllm:time_to_first_token_seconds_sum",
        "vllm:time_to_first_token_seconds_count",
        "vllm:generation_tokens_total",
    ];
    for line in body.lines() {
        let Some((name, mut rest)) = line.split_once(['{', ' ', '\t']) else {
            continue;
        };
        // Ignore histogram buckets and unrelated series before parsing their
        // labels, exemplars and values. They often dominate the scrape.
        let counter = COUNTERS.iter().position(|&c| c == name);
        let counts = match name {
            "vllm:num_requests_running" => Some(&mut running),
            "vllm:num_requests_waiting" => Some(&mut waiting),
            "vllm:kv_cache_usage_perc" => None,
            _ if counter.is_some() => None,
            _ => continue,
        };
        // An OpenMetrics exemplar has its own braces, value and timestamp.
        // Remove it before finding the sample, not at a '#' inside a label.
        if rest.contains('#') {
            let (mut quoted, mut escaped) = (false, false);
            for (i, byte) in rest.bytes().enumerate() {
                match byte {
                    _ if escaped => escaped = false,
                    b'\\' if quoted => escaped = true,
                    b'"' => quoted = !quoted,
                    b'#' if !quoted && rest[..i].ends_with([' ', '\t']) => {
                        rest = &rest[..i];
                        break;
                    }
                    _ => {}
                }
            }
        }
        let (labels, sample) = rest.rsplit_once('}').unwrap_or(("", rest));
        let mut fields = sample.split_whitespace();
        let Some(value) = fields.next().and_then(|s| s.parse::<f64>().ok()) else {
            continue;
        };
        // A quick scrape can still return an old queue. Prometheus text uses
        // Unix milliseconds. Untimestamped vLLM samples use the live scrape.
        if let Some(stamp) = fields.next()
            && !stamp
                .parse::<i64>()
                .is_ok_and(|at| (0..=2000).contains(&now.saturating_sub(at)))
        {
            continue;
        }
        if !value.is_finite() {
            continue;
        }
        let scheduler = || {
            ["engine", "model_name"].map(|wanted| {
                let mut all = LABEL.captures_iter(labels).map(|c| c.extract().1);
                all.find_map(|[name, value]| (name == wanted).then_some(value))
            })
        };
        if let Some(i) = counter {
            let point = &mut samples.entry(scheduler()).or_default()[i];
            // All legitimate samples are nonnegative.
            *point = Some(
                if point.is_none() && (matches!(i, 0 | 2) || whole(value).is_some()) {
                    value
                } else {
                    -1.0
                },
            );
            continue;
        }
        let Some(counts) = counts else {
            if (0.0..=1.0).contains(&value) {
                if let Some(w) = watch.as_deref_mut() {
                    observe(&mut w.kv, w.second, value >= KV_PRESSURE, scheduler());
                }
                let value = if value == 0.0 { 0.0 } else { value };
                out.kv_fraction = Some(out.kv_fraction.map_or(value, |cur| cur.max(value)));
            }
            continue;
        };
        if let Some(n) = whole(value) {
            // Samples alike in both may be the same requests again, whatever their other
            // labels, such as an exporter's `pid`.
            let most = counts.entry(scheduler()).or_default();
            *most = n.max(*most);
        }
    }
    if let Some(w) = watch {
        for (&key, &n) in &waiting {
            observe(&mut w.queue, w.second, n > 0, key);
        }
    }
    out.running = total(running);
    out.waiting = total(waiting);
    summarize(samples, &mut out);
    (out != Load::default()).then_some(out)
}

fn pressure_of(load: &Load, workers: usize) -> Option<&'static str> {
    // `running` already includes OMS requests. Adding the slot count again
    // would throttle the same client twice.
    if load.running.is_some_and(|n| n >= workers) {
        Some("active generations reached the local worker limit")
    } else if load.waiting.is_some_and(|n| n > 0) {
        Some("inference queue is backed up")
    } else if load
        .kv_fraction
        .is_some_and(|v| (KV_PRESSURE..=1.0).contains(&v))
    {
        Some("inference KV cache is at least 95% full")
    } else {
        None
    }
}

#[cfg(test)]
fn load(body: &str, workers: usize) -> Option<&'static str> {
    pressure_of(&parse_gauges(body)?, workers)
}

/// The most of an answer that is read.
const MOST_ANSWER: usize = 256 * 1024;

/// One GET, all of it before `until`, however slowly the server sends.
fn ask(
    to: &Address,
    path: &str,
    until: std::time::Instant,
) -> std::result::Result<Vec<u8>, String> {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    let left = || {
        until
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("no answer within {} s", ANSWER.as_secs()))
    };
    // This computer needs no name service; a computer of the user's is looked up apart,
    // so that a slow lookup is given up with the rest.
    let ips: Vec<IpAddr> = match to.host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) if to.host == "localhost" => {
            vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
        }
        Err(_) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let name = format!("{}:{}", to.host, to.port);
            std::thread::spawn(move || {
                use std::net::ToSocketAddrs;
                let found = name.to_socket_addrs().map(|a| a.map(|a| a.ip()).collect());
                let _ = tx.send(found.map_err(|e| e.to_string()));
            });
            rx.recv_timeout(left()?)
                .map_err(|_| "its name was not found in time")??
        }
    };
    let mut stream = None;
    let mut why = "no address".to_string();
    for ip in ips {
        match std::net::TcpStream::connect_timeout(&SocketAddr::new(ip, to.port), left()?) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => why = e.to_string(),
        }
    }
    let mut stream = stream.ok_or(why)?;
    let host = match to.host.contains(':') {
        true => format!("[{}]", to.host),
        false => to.host.clone(),
    };
    // HTTP/1.0: the answer comes whole, never in chunks, and ends with the connection.
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: {host}:{}\r\nAccept: */*\r\n\r\n",
        to.port
    );
    stream
        .set_write_timeout(Some(left()?))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut answer = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        stream
            .set_read_timeout(Some(left()?))
            .map_err(|e| e.to_string())?;
        match stream.read(&mut chunk).map_err(|e| e.to_string())? {
            0 => return Ok(answer),
            n => answer.extend_from_slice(&chunk[..n]),
        }
        if answer.len() > MOST_ANSWER {
            return Err(format!(
                "its answer is longer than {} KiB",
                MOST_ANSWER / 1024
            ));
        }
    }
}

fn listed(answer: &[u8]) -> std::result::Result<Vec<String>, String> {
    let raw = String::from_utf8_lossy(answer);
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let code = head.split_whitespace().nth(1).unwrap_or_default();
    if code != "200" {
        return Err(format!("its server answered {code} to GET /models"));
    }
    let list: Value = serde_json::from_str(body).map_err(|_| "its server sent no model list")?;
    let rows = list.get("data").and_then(Value::as_array);
    let rows = rows.ok_or("its server sent no model list")?;
    Ok(rows.iter().map(|r| text(r, "id").to_string()).collect())
}

/// Whether a URL is on `host` or below it, over TLS.
fn is_at(url: &str, host: &str) -> bool {
    let Some(endpoint) = address(url) else {
        return false;
    };
    // Require the advertised HTTPS authority itself, not a spelling that
    // a URL parser may repair, strip a port from or interpret as a path.
    let name = endpoint.host.as_str();
    endpoint.tls
        && url
            .strip_prefix("https://")
            .and_then(|s| s.split(['/', '?', '#']).next())
            == Some(name)
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && name
            .strip_suffix(host)
            .is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
}

/// The levels a model really has. In Pi's map null means unsupported, a missing
/// entry means supported below `xhigh`, and another level's name means an alias.
fn efforts(row: &Value) -> Vec<String> {
    if row.get("reasoning") != Some(&Value::Bool(true)) {
        return vec![];
    }
    let map = row.get("thinkingLevelMap");
    let real = |level: &str| match map.and_then(|m| m.get(level)) {
        None => !matches!(level, "xhigh" | "max"),
        Some(Value::String(to)) => to == level || level == "off" && to == "none",
        Some(_) => false,
    };
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .filter(|level| real(level))
        .map(Into::into)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pi_receipt_requires_the_command_id_and_a_queued_disposition() {
        let wire = message("steer", "first\nsecond", "x");
        assert_eq!(wire.iter().filter(|c| **c == b'\n').count(), 1);
        let mut row: Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(row["message"], "first\nsecond");
        row = json!({"type":"response","command":"steer","success":true,"id":"x","data":{"disposition":"handled"}});
        assert!(matches!(&events(&row)[..], [Event::Declined(id)] if id == "x"));
        row["data"]["disposition"] = json!("queued");
        assert!(matches!(&events(&row)[..], [Event::Received(id)] if id == "x"));
        row["success"] = json!(false);
        assert!(matches!(&events(&row)[..], [Event::Declined(_)]));
        row["command"] = json!("prompt");
        assert!(matches!(&events(&row)[..], [Event::Error(_)]));
        assert!(matches!(
            &events(&json!({"type":"agent_settled","aborted":true}))[..],
            [Event::Error(_)]
        ));
    }

    #[test]
    fn the_plans_are_those_of_the_extension() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../../tests/fixtures/protocol.json")).unwrap();
        let plans: BTreeMap<&str, &str> = PLANS.iter().copied().collect();
        assert_eq!(json!(plans), contract["plans"]);
    }

    #[test]
    fn efforts_follow_the_map_of_each_model() {
        let of = |map: Value| efforts(&json!({"reasoning": true, "thinkingLevelMap": map}));
        assert_eq!(of(Value::Null), ["off", "minimal", "low", "medium", "high"]);
        // Taken from Pi 1.10.0: gpt-6.3-astra of openai-codex, and k-exaone.
        let astra = json!({"off": null, "minimal": "low", "low": "low", "medium": "medium",
            "high": "high", "xhigh": "xhigh", "max": "max"});
        assert_eq!(of(astra), ["low", "medium", "high", "xhigh", "max"]);
        let exaone =
            json!({"low": "low", "medium": null, "high": "high", "xhigh": null, "max": "max"});
        assert_eq!(of(exaone), ["off", "minimal", "low", "high", "max"]);
        assert!(efforts(&json!({"reasoning": false})).is_empty());
    }

    /// Pi streams every provider alike; this one is made from the captured stream with the
    /// provider and model of a Copilot login, which no live capture has yet.
    #[test]
    fn a_copilot_stream_decodes_with_the_model_it_served() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/streams");
        let raw = std::fs::read_to_string(dir.join("pi-github-copilot.jsonl")).unwrap();
        let events: Vec<_> = raw
            .lines()
            .flat_map(|l| events(&serde_json::from_str(l).unwrap()))
            .collect();
        assert!(
            events.contains(&Event::Served("github-copilot/claude-sonnet-9".into())),
            "{events:?}"
        );
        assert!(matches!(events.last(), Some(Event::Done(None))));
        assert!(!events.iter().any(|e| matches!(e, Event::Error(_))));
    }

    #[test]
    fn pressure_requires_a_positive_finite_measurement() {
        let active = "vllm:num_requests_running{engine=\"0\"} 2.0";
        assert!(load(active, 2).is_some());
        assert!(load(active, 3).is_none());
        let engines = "vllm:num_requests_running{engine=\"0\"} 1.0\nvllm:num_requests_running{engine=\"1\"} 1.0";
        assert!(load(engines, 2).is_some());
        assert!(load(engines, 3).is_none());
        let load = |body: &str| load(body, 2);
        assert!(load("vllm:num_requests_running 2.5\nvllm:num_requests_running_total 200\nvllm:num_requests_running inf").is_none());
        assert_eq!(
            load(
                "# HELP vllm:num_requests_waiting 4\nvllm:num_requests_waiting 0\nvllm:kv_cache_usage_perc 0.94"
            ),
            None
        );
        assert_eq!(
            load(
                "vllm:num_requests_waiting NaN\nvllm:num_requests_waiting_by_reason 3\nvllm:kv_cache_usage_perc 99"
            ),
            None
        );
        assert!(
            load("vllm:kv_cache_usage_perc{model_name=\"a b\"} 9.5e-1")
                .unwrap()
                .contains("KV cache")
        );
        assert!(
            load("vllm:num_requests_waiting 1")
                .unwrap()
                .contains("queue")
        );
    }

    #[test]
    fn where_an_endpoint_is_and_who_pays_for_it() {
        let own = ["gpu-box".to_string()];
        let cases: Vec<(String, bool)> =
            serde_json::from_str(include_str!("../../../../tests/fixtures/pi-loopback.json"))
                .unwrap();
        for (url, local) in cases {
            assert_eq!(
                location(&url, &own),
                if local {
                    Location::Local
                } else {
                    Location::Cloud
                },
                "{url}"
            );
        }
        for (url, at) in [
            ("http://GPU-box:8000/v1", Location::Remote),
            ("http://user@gpu-box/v1", Location::Remote),
            ("https://gpu-box.evil.test/v1", Location::Cloud),
            ("", Location::Cloud),
            ("http://127.8.9.10:1/v1", Location::Local),
            // An IPv4 loopback address written inside IPv6 is this computer too.
            ("http://[::ffff:127.0.0.1]:8000/v1", Location::Local),
            // Names that only begin like one, or that another parser reads otherwise.
            ("http://127.0.0.1.evil.test/v1", Location::Cloud),
            ("http://127.evil.test/v1", Location::Cloud),
            ("http://evil.test\\@127.0.0.1/v1", Location::Cloud),
            ("http://evil.test%2f@127.0.0.1/v1", Location::Local),
            ("http://127.0.0.1%2e/v1", Location::Cloud),
            ("http://gpu-box.:8000/v1", Location::Cloud),
        ] {
            assert_eq!(location(url, &own), at, "{url}");
        }
        // The address kept for a check carries no user name, password, query or fragment.
        assert_eq!(
            bare("http://user:pw@gpu-box:8000/v1?key=k#f"),
            "http://gpu-box:8000/v1"
        );
        assert_eq!(bare("http://127.0.0.1:8000/v1"), "http://127.0.0.1:8000/v1");
        assert_eq!(bare("http://localhost/v1"), "http://localhost:80/v1");
        // One server, however it is named.
        let one = [
            "http://localhost:8000/v1",
            "http://127.0.0.1:8000",
            "http://[::1]:8000/x",
        ];
        assert!(one.iter().all(|e| server(e) == "loopback:8000"));
        assert_eq!(server("http://gpu-box:8000/v1"), "gpu-box:8000");
        let model = ModelInfo::named("vllm/qwen-9");
        let ok = "HTTP/1.0 200 OK\r\ncontent-type: application/json\r\n\r\n";
        let list = listed(format!("{ok}{{\"data\":[{{\"id\":\"qwen-9\"}}]}}").as_bytes());
        let up = Listed {
            models: list.unwrap(),
            error: None,
        };
        assert!(health_of(&model, &up, 1).up);
        let other = health_of(&ModelInfo::named("vllm/other"), &up, 1);
        assert_eq!(other.why.as_deref(), Some("its server does not list other"));
        let refused = listed(b"HTTP/1.1 401 Unauthorized\r\n\r\n").unwrap_err();
        assert_eq!(refused, "its server answered 401 to GET /models");
        assert!(listed(format!("{ok}<html>").as_bytes()).is_err());
        let copilot = "https://api.individual.githubcopilot.com";
        assert_eq!(
            class("github-copilot", "oauth", copilot),
            Billing::Subscription
        );
        assert_eq!(
            class("github-copilot", "oauth", "https://proxy.test"),
            Billing::Unknown
        );
        assert_eq!(
            class("github-copilot", "api_key", copilot),
            Billing::Metered
        );
        assert_eq!(
            class("minimax", "oauth", "https://api.minimax.test"),
            Billing::Unknown
        );
        let openai = "https://api.openai.com/v1";
        assert_eq!(class("openai", "oauth", openai), Billing::Unknown);
        assert_eq!(class("openai", "api_key", openai), Billing::Metered);
    }

    /// A server that sends slowly or too much is given up within the second.
    #[tokio::test]
    async fn a_slow_or_endless_answer_is_given_up_in_time() {
        use std::io::{Read, Write};
        let serve = |send: fn(&mut std::net::TcpStream)| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let _ = stream.read(&mut [0; 1024]);
                    send(&mut stream);
                }
            });
            format!("http://127.0.0.1:{port}/v1")
        };
        let drip = serve(|s| {
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                if s.write_all(b" ").is_err() {
                    return;
                }
            }
        });
        let huge = serve(|s| {
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
            let _ = s.write_all(&vec![b' '; 300 * 1024]);
        });
        let good = serve(|s| {
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n{\"data\":[{\"id\":\"m\"}]}");
        });
        // The thread that reads is free again too, not only the run that waited for it.
        let began = std::time::Instant::now();
        let until = began + ANSWER;
        let slow = ask(&address(&drip).unwrap(), "/models", until).unwrap_err();
        assert!(began.elapsed() < Duration::from_millis(1300), "{slow}");
        let long = served(&huge).await.unwrap_err();
        assert!(long.contains("longer than 256 KiB"), "{long}");
        assert_eq!(served(&good).await.unwrap(), ["m"]);
        let tls = served("https://127.0.0.1:1/v1").await.unwrap_err();
        assert!(tls.contains("plain http"), "{tls}");
    }

    #[test]
    fn a_login_sent_to_another_endpoint_is_not_a_plan() {
        assert!(is_at("https://chatgpt.com/backend-api", "chatgpt.com"));
        assert!(is_at("https://api.githubcopilot.com", "githubcopilot.com"));
        for url in [
            "http://chatgpt.com/",
            "https://evilchatgpt.com/",
            "https://chatgpt.com.evil.test/",
            "https://evil.test/chatgpt.com",
            "https://x@evil.test:1/.chatgpt.com",
            "",
        ] {
            assert!(!is_at(url, "chatgpt.com"), "{url}");
        }
    }

    fn temp_store(tag: &str) -> (PathBuf, crate::store::Store) {
        let dir = std::env::temp_dir().join(format!(
            "oms-pi-test-{tag}-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        let store = crate::store::Store::open(&dir).unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn route_health_deduplicates_shared_endpoint_and_reuses_cache() {
        use std::io::{Read, Write};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().take(1).flatten() {
                stream.set_read_timeout(Some(ANSWER)).unwrap();
                let _ = stream.read(&mut [0; 1024]);
                seen.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(
                    b"HTTP/1.0 200 OK\r\n\r\n{\"data\":[{\"id\":\"a\"},{\"id\":\"b\"}]}",
                );
            }
        });
        let endpoint = format!("http://127.0.0.1:{port}/v1");
        let (dir, store) = temp_store("route-health-dedup");
        let mut models = vec![
            ModelInfo {
                endpoint: Some(endpoint.clone()),
                execution_location: Some(Location::Local),
                ..ModelInfo::named("vllm/a")
            },
            ModelInfo {
                endpoint: Some(endpoint.clone()),
                execution_location: Some(Location::Local),
                ..ModelInfo::named("vllm/missing")
            },
            ModelInfo::named("openai-codex/cloud"),
        ];
        models[0].last_verified_at = Some(crate::now());
        route_health(&store, &mut models, false).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(models[0].health.as_ref().is_some_and(|h| h.up));
        assert!(models[1].health.as_ref().is_some_and(|h| {
            !h.up
                && h.why
                    .as_deref()
                    .is_some_and(|w| w.contains("does not list missing"))
        }));
        assert_eq!(models[2].health, None);

        // Second sweep and single-model health()/kept_health() reuse the same cache entry.
        route_health(&store, &mut models, false).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let single = health(&store, &models[0], false).await.unwrap();
        assert_eq!(single, models[0].health.clone().unwrap());
        let expected = models.clone();
        models[0].health = None;
        models[1].health = Some(single);
        fill_health(&store, &mut models);
        assert_eq!(models[0].health, kept_health(&store, &models[0]));
        assert_eq!(models[0].health, expected[0].health);
        assert_eq!(models[1].health, expected[1].health);
        assert_eq!(models[2].health, None);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn route_health_bounds_concurrent_servers_and_total_deadline() {
        use std::io::{Read, Write};
        let fast = |id: &'static str| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().take(1).flatten() {
                    stream.set_read_timeout(Some(ANSWER)).unwrap();
                    let _ = stream.read(&mut [0; 1024]);
                    let reply =
                        format!("HTTP/1.0 200 OK\r\n\r\n{{\"data\":[{{\"id\":\"{id}\"}}]}}");
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            format!("http://127.0.0.1:{port}/v1")
        };
        let stalled: Vec<_> = (0..3)
            .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
            .collect();
        let stall = |i: usize| format!("http://{}/v1", stalled[i].local_addr().unwrap());
        let (dir, store) = temp_store("route-health-bound");
        let mut models = Vec::new();
        // 6 fast servers + 2 stalling servers = 8 checked, plus 1 extra server past the bound.
        for _ in 0..6 {
            models.push(ModelInfo {
                endpoint: Some(fast("ok")),
                ..ModelInfo::named("vllm/ok")
            });
        }
        for i in 0..2 {
            models.push(ModelInfo {
                endpoint: Some(stall(i)),
                ..ModelInfo::named("vllm/slow")
            });
        }
        models.push(ModelInfo {
            endpoint: Some(stall(2)),
            health: Some(Health {
                up: true,
                why: None,
                checked_at: 1,
            }),
            ..ModelInfo::named("vllm/extra")
        });
        for m in &mut models {
            m.last_verified_at = Some(crate::now());
        }
        let began = std::time::Instant::now();
        route_health(&store, &mut models, false).await;
        // Two stalling servers run concurrently within the ~1.25s total deadline (not 2s+).
        assert!(began.elapsed() < Duration::from_millis(1600));
        for m in &models[..6] {
            assert!(m.health.as_ref().is_some_and(|h| h.up));
        }
        for m in &models[6..8] {
            assert!(!m.health.as_ref().is_some_and(|h| h.up));
        }
        // Server beyond MAX_HEALTH_SERVERS stays unknown, never inferred or left stale.
        assert_eq!(models[8].health, None);
        models[8].endpoint = Some(fast("extra"));
        route_health(&store, &mut models, false).await;
        assert!(models[8].health.as_ref().is_some_and(|h| h.up));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn server_intervals_count_completed_observations_without_reusing_reset_values() {
        let parse = |engine, n, queue, ttft, generated| {
            parse_gauges(&format!(
                r#"vllm:request_queue_time_seconds_sum{{engine="{engine}"}} {queue}
vllm:request_queue_time_seconds_count{{engine="{engine}"}} {n}
vllm:time_to_first_token_seconds_sum{{engine="{engine}"}} {ttft}
vllm:time_to_first_token_seconds_count{{engine="{engine}"}} {n}
vllm:generation_tokens_total{{engine="{engine}"}} {generated}"#
            ))
            .unwrap()
        };
        // A counter exemplar describes one observation, not the sample.
        assert_eq!(parse_gauges("vllm:num_requests_waiting 1#bad"), None);
        assert_eq!(
            parse_gauges(
                "# HELP unrelated\nvllm:time_to_first_token_seconds_bucket{le=\"2\"} 0.99\nother:kv_cache_usage_perc 1"
            ),
            None
        );
        for labels in ["", r#"{engine="0",model_name="a\" # b}"}"#] {
            let scrape = |stamp: &str| {
                format!(r#"vllm:generation_tokens_total{labels} 45{stamp} # {{trace_id="x"}} 1"#)
            };
            assert_eq!(
                parse_gauges(&scrape("")).unwrap().generation_tokens_total,
                Some(45)
            );
            assert_eq!(parse_gauges(&scrape(" 1600000000000")), None);
        }
        let a = parse(0, 5, 1.0, 2.5, 45);
        let b = parse(0, 7, 1.5, 4.0, 145);
        assert_eq!(a.ttft_mean_ms, Some(500.0));
        assert_eq!(a.queue_mean_ms, Some(200.0));
        let elapsed = Duration::from_secs(2);
        assert_eq!(
            b.interval(&a, elapsed),
            Some(
                json!({"queue_mean_ms":250.0, "ttft_mean_ms":750.0, "generation_tokens_per_second":50.0})
            )
        );
        assert_eq!(a.interval(&b, elapsed), None);
        // Only tokens visibly fell, but the other counters may have reset
        // and caught up before the next scrape.
        assert_eq!(parse(0, 8, 2.0, 3.0, 3).interval(&a, elapsed), None);
        assert!(a.interval(&a, elapsed).unwrap()["ttft_mean_ms"].is_null());
        assert!(a.interval(&parse(1, 5, 1.0, 2.5, 45), elapsed).is_none());
        // Progress on the second engine must not hide resets on the first.
        let engines = |first, count, tokens, other| {
            parse_gauges(&format!(
                r#"vllm:request_queue_time_seconds_sum{{engine="0"}} {first}
vllm:request_queue_time_seconds_count{{engine="0"}} {count}
vllm:time_to_first_token_seconds_sum{{engine="0"}} 2
vllm:time_to_first_token_seconds_count{{engine="0"}} 5
vllm:generation_tokens_total{{engine="0"}} {tokens}
vllm:request_queue_time_seconds_sum{{engine="1"}} {other}
vllm:request_queue_time_seconds_count{{engine="1"}} {other}
vllm:time_to_first_token_seconds_sum{{engine="1"}} {other}
vllm:time_to_first_token_seconds_count{{engine="1"}} {other}
vllm:generation_tokens_total{{engine="1"}} {other}"#
            ))
            .unwrap()
        };
        let old = engines(2, 4, 50, 100);
        assert_eq!(
            engines(2, 4, 50, 200).interval(&old, elapsed).unwrap(),
            json!({"queue_mean_ms":1000.0,"ttft_mean_ms":1000.0,"generation_tokens_per_second":50.0})
        );
        for (sum, n, tokens) in [(1, 4, 50), (2, 3, 50), (2, 4, 1)] {
            assert_eq!(engines(sum, n, tokens, 200).interval(&old, elapsed), None);
        }
        let duplicate =
            parse_gauges("vllm:generation_tokens_total 3\nvllm:generation_tokens_total 3").unwrap();
        assert!(duplicate.generation_tokens_total.is_none());
    }

    #[tokio::test]
    async fn pressure_recheck_distinguishes_recovery_from_an_unreported_gauge() {
        use std::io::{Read, Write};
        let queue = "vllm:num_requests_waiting 1";
        let free = "vllm:num_requests_waiting 0";
        let high = "vllm:kv_cache_usage_perc 0.96";
        let low = "vllm:kv_cache_usage_perc 0.6";
        let both = format!("{queue}\n{high}");
        let busy_a = r#"vllm:num_requests_waiting{engine="a",model_name="x"} 3"#;
        let free_b = r#"vllm:num_requests_waiting{engine="b",model_name="x"} 0"#;
        let free_a = r#"vllm:num_requests_waiting{model_name="x",engine="a",pid="4"} 0"#;
        let high_a = r#"vllm:kv_cache_usage_perc{engine="a",model_name="x"} 0.96"#;
        let low_y = r#"vllm:kv_cache_usage_perc{engine="a",model_name="y"} 0.12"#;
        let low_a = r#"vllm:kv_cache_usage_perc{engine="a",model_name="x"} 0.12"#;
        for (first, second, expected) in [
            (busy_a, free_b, Some(queue)),
            (high_a, low_y, Some(high)),
            (busy_a, free_a, None),
            (high_a, low_a, None),
            (&format!("{busy_a}\n{free_b}"), free_a, None),
            (
                &format!("{busy_a}\n{high_a}"),
                &format!("{free_a}\n{low_y}"),
                Some(high),
            ),
            (
                &format!("{busy_a}\n{high_a}"),
                &format!("{free_b}\n{low_a}"),
                Some(queue),
            ),
            (queue, free, None),
            (high, low, None),
            (queue, "vllm:num_requests_running 1", Some(queue)),
            (high, free, Some(high)),
            (&both, free, Some(high)),
            (
                queue,
                "vllm:num_requests_waiting 0 1\nvllm:generation_tokens_total 8",
                Some(queue),
            ),
            (
                queue,
                "vllm:num_requests_running 2",
                Some("vllm:num_requests_running 2"),
            ),
        ] {
            let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/v1", socket.local_addr().unwrap());
            let replies = [first, second].map(str::to_owned);
            let (done, read) = std::sync::mpsc::sync_channel(1);
            std::thread::spawn(move || {
                for (body, incoming) in replies.into_iter().zip(socket.incoming()) {
                    let mut conn = incoming.unwrap();
                    conn.set_read_timeout(Some(ANSWER)).unwrap();
                    let _ = conn.read(&mut [0; 1024]);
                    write!(conn, "HTTP/1.0 200 OK\r\n\r\n{body}\n").unwrap();
                }
                done.send(()).unwrap();
            });
            assert_eq!(
                pressure(&url, 2, true).await,
                expected.and_then(|s| load(s, 2)),
                "{first} then {second}"
            );
            read.recv_timeout(ANSWER).unwrap();
        }
    }

    #[tokio::test]
    async fn gauges_and_pressure_parse_and_reject_invalid_metrics() {
        use std::io::{Read, Write};
        // Reject invalid values and return None when no valid gauge is present.
        assert_eq!(parse_gauges(""), None);
        let now = crate::millis();
        assert_eq!(
            parse_gauges(&format!("vllm:num_requests_waiting 3 {now}"))
                .unwrap()
                .waiting,
            Some(3)
        );
        for stamp in [
            "unknown".to_string(),
            (now - 60_000).to_string(),
            (now + 60_000).to_string(),
        ] {
            assert_eq!(
                parse_gauges(&format!(
                    "vllm:num_requests_running 5 {stamp}\nvllm:generation_tokens_total 90 {stamp}"
                )),
                None
            );
        }
        assert_eq!(
            parse_gauges(
                "vllm:num_requests_running -1\n\
                 vllm:num_requests_running 1.5\n\
                 vllm:num_requests_running NaN\n\
                 vllm:num_requests_running inf\n\
                 vllm:num_requests_waiting -2\n\
                 vllm:num_requests_waiting 0.5\n\
                 vllm:kv_cache_usage_perc -0.1\n\
                 vllm:kv_cache_usage_perc 1.01\n\
                 vllm:kv_cache_usage_perc 99"
            ),
            None
        );
        let parsed = parse_gauges(
            "# HELP vllm:num_requests_running 9\n\
             vllm:num_requests_running{engine=\"0\"} 2.0\n\
             vllm:num_requests_waiting{engine=\"0\"} 0\n\
             vllm:kv_cache_usage_perc{model_name=\"a b\"} 5.0e-1\n\
             vllm:kv_cache_usage_perc 99",
        )
        .unwrap();
        assert_eq!(
            parsed,
            Load {
                running: Some(2),
                waiting: Some(0),
                kv_fraction: Some(0.5),
                ..Load::default()
            }
        );
        assert_eq!(
            serde_json::to_value(parsed).unwrap(),
            json!({"running": 2, "waiting": 0, "kv_fraction": 0.5})
        );
        // `[local] workers` is a limit of the server, so its engines and models add up,
        // but nothing that may be the same requests again.
        for (samples, count) in [
            // One request on each of two engines.
            (
                r#"{engine="0",model_name="m"} 1;{engine="1",model_name="m"} 1"#,
                2,
            ),
            (r#"{engine="0"} 0;{engine="1"} 0"#, 0),
            // Two models behind one address, also from a front that names no engine.
            (
                r#"{engine="0",model_name="a"} 1;{engine="0",model_name="b"} 1"#,
                2,
            ),
            (r#"{model_name="a"} 1;{model_name="b"} 1"#, 2),
            // Two exporters describing the same engine are not two schedulers.
            (r#"{engine="0",pid="1"} 1;{engine="0",pid="2"} 1"#, 1),
            (r#"{replica="a"} 1;{replica="b"} 1"#, 1),
            // Each engine and model counts, at the largest reading an exporter has of it.
            (
                r#"{engine="0",model_name="a",pid="1"} 1;{engine="0",model_name="b",pid="1"} 2;{pid="2",engine="0",model_name="a"} 3;{engine="1",model_name="a",pid="2"} 1"#,
                6,
            ),
            (r#"{engine="0",pid="1"} 1;{engine="1"} 1"#, 2),
            // Neither a name nor a value that only holds `engine` is one.
            (
                r#"{engine_id="1"} 1;{engine_id="2"} 1;{my_engine="3"} 1"#,
                1,
            ),
            (
                r#"{pid=",engine=\"1\"",engine="0"} 1;{pid=",engine=\"2\"",engine="0"} 1"#,
                1,
            ),
            // Two names may differ only after an escaped quote.
            (r#"{model_name="a\"b"} 1;{model_name="a\"c"} 1"#, 2),
            // An empty label is a missing one, and labels cut short name nothing.
            (
                r#"{engine="",model_name="m"} 2;{engine="0",model_name="m"} 1;{engine="1",model_name="m"} 1"#,
                2,
            ),
            (r#"{engine="0} 1;{engine="1} 1;{engine="2" 1"#, 1),
            // One series, repeated and with its labels in another order.
            (
                r#"{engine="0",model_name="m"} 1;{model_name="m",engine="0"} 1;{ engine = "0", model_name="m", } 1"#,
                1,
            ),
            (
                r#"{engine="0"} 1;{engine="0"} 3;{engine="1"} 1;{engine="0"} 2"#,
                4,
            ),
            // Without an engine it may be the total of those with one, in any order.
            (r#" 1;{engine="0"} 1"#, 1),
            (r#" 2;{engine="0"} 1;{engine="1"} 1"#, 2),
            (r#"{engine="0"} 1;{engine="1"} 1;{model_name="m"} 1; 1"#, 2),
            (r#"{model_name="m"} 3;{engine="0",model_name="m"} 1"#, 3),
            // Values that hold what ends a label, and an `engine` that is none.
            (
                r#"{model_name="a,engine=\"1\"} \\",engine="0"} 1;{engine="0",model_name="a,engine=\"1\"} \\"} 1"#,
                1,
            ),
            (r#"{model_name="a,b"} 1;{model_name="c"} 1"#, 2),
            // An engine whose reading is unusable adds nothing.
            (
                r#"{engine="0"} NaN;{engine="1"} 1;{engine="2"} -1;{engine="3"} 0.5"#,
                1,
            ),
        ] {
            let of = |metric: &str| {
                let line = |s: &str| format!("vllm:num_requests_{metric}{s}\n");
                parse_gauges(&samples.split(';').map(line).collect::<String>()).unwrap()
            };
            assert_eq!(of("running").running, Some(count), "{samples}");
            assert_eq!(of("waiting").waiting, Some(count), "{samples}");
        }
        // As many as fit in one answer cannot wrap around to a free server.
        let most: String = (0..5000)
            .map(|i| format!("vllm:num_requests_running{{engine=\"{i}\"}} 9007199254740991\n"))
            .collect();
        assert!(most.len() > MOST_ANSWER && load(&most, 64).is_some());
        // One full engine is not averaged away by an idle one.
        for uneven in [[0.96, 0.5], [0.5, 0.96]] {
            let line =
                |i: usize| format!("vllm:kv_cache_usage_perc{{engine=\"{i}\"}} {}\n", uneven[i]);
            assert!(load(&(line(0) + &line(1)), 2).unwrap().contains("KV cache"));
        }

        let serve = |reply: &'static [u8]| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let requests = if reply.starts_with(b"HTTP/1.0 200 OK\r\n\r\n") {
                    3
                } else {
                    1
                };
                for mut stream in listener.incoming().take(requests).flatten() {
                    stream.set_read_timeout(Some(ANSWER)).unwrap();
                    let _ = stream.read(&mut [0; 1024]);
                    let _ = stream.write_all(reply);
                }
            });
            port
        };
        let ok_port = serve(
            b"HTTP/1.0 200 OK\r\n\r\n\
              vllm:num_requests_running{engine=\"0\"} 1\n\
              vllm:num_requests_waiting 0\n\
              vllm:kv_cache_usage_perc 0.42\n",
        );
        let endpoint = format!("http://127.0.0.1:{ok_port}/v1");
        assert_eq!(
            gauges(&endpoint).await,
            Some(Load {
                running: Some(1),
                waiting: Some(0),
                kv_fraction: Some(0.42),
                ..Load::default()
            })
        );
        assert_eq!(pressure(&endpoint, 2, false).await, None);
        assert!(pressure(&endpoint, 1, true).await.is_some());

        // Non-loopback, TLS, non-/v1 path, and non-200 status return None.
        assert_eq!(gauges("http://gpu-box:8000/v1").await, None);
        assert_eq!(
            gauges(&format!("https://127.0.0.1:{ok_port}/v1")).await,
            None
        );
        assert_eq!(
            gauges(&format!("http://127.0.0.1:{ok_port}/v2")).await,
            None
        );
        let stale = serve(b"HTTP/1.0 200 OK\r\naGe: 90\r\n\r\nvllm:num_requests_waiting 7\n");
        assert_eq!(gauges(&format!("http://127.0.0.1:{stale}/v1")).await, None);
        let err_port = serve(b"HTTP/1.0 500 Internal Server Error\r\n\r\n");
        assert_eq!(
            gauges(&format!("http://127.0.0.1:{err_port}/v1")).await,
            None
        );
    }
}
