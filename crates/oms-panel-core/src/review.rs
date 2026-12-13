//! Review/council metadata and resumable settlement claims.
use crate::{Error, Result, Store, Value, require};
use oms_command_peer::native_model::{self, EffortSupport};
use std::path::Path;
use std::time::Duration;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Candidate {
    pub patch: String,
    pub sha256: String,
    pub base: String,
}
impl Candidate {
    pub fn validate(&self) -> Result<()> {
        crate::storage::path(Path::new(&self.patch))?;
        require(
            self.patch.starts_with(".oms/artifacts/")
                && crate::hex(&self.sha256, 64)
                && (7..=64).contains(&self.base.len())
                && self
                    .base
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase()),
            "candidate requires linked patch digest and recorded base",
        )
    }
}
pub fn council_metadata(
    task: &str,
    label: &str,
    rounds: usize,
    seats: &[crate::routing::Candidate],
) -> Result<Value> {
    crate::identifier(task)?;
    require(
        (1..=2).contains(&rounds),
        "council rounds must be 1 or 2; use CouncilRequest for lenses/until-agreement",
    )?;
    let seats = budget_seats(seats.to_vec(), rounds, false)?;
    Ok(
        serde_json::json!({"schema":1,"kind":"oms-panel-council","task_id":task,"label":crate::eventlog::clean(label,120),"rounds":rounds,"seats":seats,"executes":false}),
    )
}

#[derive(Clone, Debug)]
pub struct CouncilRequest {
    pub owner: String,
    pub task_id: String,
    pub label: String,
    pub prompt: String,
    pub thread: Option<String>,
    pub rounds: Option<usize>,
    pub workload: String,
    pub lenses: Option<Vec<String>>,
    pub until_agreement: bool,
    pub max_rounds: Option<usize>,
    pub allow_partial: bool,
    pub dry_run: bool,
    pub room: Option<String>,
    pub main_attempt: Option<String>,
    pub participant: Option<String>,
}
fn budget_seats(
    mut seats: Vec<crate::routing::Candidate>,
    rounds: usize,
    lenses: bool,
) -> Result<Vec<crate::routing::Candidate>> {
    for seat in &seats {
        crate::routing::valid_route(seat)?;
    }
    if !lenses {
        let mut first = std::collections::BTreeSet::new();
        let duplicate = seats
            .iter()
            .map(|v| !first.insert(v.provider.clone()))
            .collect::<Vec<_>>();
        for index in (0..seats.len()).rev() {
            if seats.len().saturating_mul(rounds + 1) <= 12 {
                break;
            }
            if duplicate[index] {
                seats.remove(index);
            }
        }
    }
    require(
        !seats.is_empty() && seats.len().saturating_mul(rounds + 1) <= 12,
        "council exceeds the 12-call budget",
    )?;
    require(
        seats
            .iter()
            .map(|v| &v.provider)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            >= 2,
        "council requires two independent provider families",
    )?;
    let mut seen = std::collections::BTreeSet::new();
    let (mut first, repeated): (Vec<_>, Vec<_>) = seats
        .into_iter()
        .partition(|v| seen.insert(v.provider.clone()));
    first.extend(repeated);
    Ok(first)
}
/// PeerAsk refuses two seats with one provider and model. Per resolved route the
/// highest-tier seat that resolved stays; every other seat on that route is a
/// duplicate, so a lower tier's catalog or effort failure cannot abort the council.
/// Input rows are (tier rank, provider, resolved model, resolved successfully).
fn duplicate_seats(seats: &[(usize, &str, &str, bool)]) -> Vec<bool> {
    let mut best = std::collections::BTreeMap::new();
    for (index, &(rank, provider, model, resolved)) in seats.iter().enumerate() {
        if resolved {
            let entry = best.entry((provider, model)).or_insert((rank, index));
            if rank > entry.0 {
                *entry = (rank, index);
            }
        }
    }
    seats
        .iter()
        .enumerate()
        .map(|(index, &(rank, provider, model, _))| {
            best.get(&(provider, model))
                .is_some_and(|&(kept, at)| at != index && kept >= rank)
        })
        .collect()
}
/// Build the exact PeerAsk argv without executing provider calls.
pub fn council_plan(
    repo: &Path,
    request: &CouncilRequest,
    policy: &crate::routing::Policy,
    service: &dyn crate::Services,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Value> {
    // Council seats are not phase2-bound; refuse rather than seat legacy routes.
    require(
        policy.profile.is_none(),
        "council does not support a routing profile",
    )?;
    crate::identifier(&request.task_id)?;
    require(
        !request.label.trim().is_empty() && !request.label.chars().any(char::is_control),
        "council needs a task title",
    )?;
    require(
        !request.prompt.trim().is_empty()
            && request.prompt.len() <= crate::dispatch::MAX_PROMPT
            && !request.prompt.contains('\0'),
        "council needs a bounded prompt",
    )?;
    crate::outbound(request.prompt.as_bytes())?;
    require(
        request.label.chars().count() <= 120,
        "council title exceeds 120 characters",
    )?;
    crate::outbound(request.label.as_bytes())?;
    require(
        ["routine", "deep", "frontier"].contains(&request.workload.as_str()),
        "invalid council workload",
    )?;
    require(
        request.until_agreement || request.max_rounds.is_none(),
        "--max-rounds requires --until-agreement",
    )?;
    let rounds = if request.until_agreement {
        require(
            request.lenses.is_none() && request.rounds.is_none(),
            "--until-agreement cannot combine with --lenses or --rounds",
        )?;
        let rounds = request.max_rounds.unwrap_or(4);
        require((1..=6).contains(&rounds), "--max-rounds must be 1 to 6")?;
        rounds
    } else if let Some(lenses) = &request.lenses {
        require(
            request.rounds.unwrap_or(0) == 0 && (2..=12).contains(&lenses.len()),
            "--lenses requires --rounds 0 and 2..12 lenses",
        )?;
        let mut seen = std::collections::BTreeSet::new();
        for lens in lenses {
            require(
                !lens.is_empty()
                    && lens.len() <= 32
                    && lens
                        .bytes()
                        .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || v == b'-')
                    && seen.insert(lens),
                "lenses must be unique [a-z0-9-] names of 1..32 characters",
            )?;
        }
        0
    } else {
        let rounds = request.rounds.unwrap_or(1);
        require((1..=2).contains(&rounds), "council rounds must be 1 or 2")?;
        rounds
    };
    // Each seat carries its tier rank so a duplicate resolved route keeps the higher tier.
    let tier = |name: &str| -> Result<Vec<_>> {
        let rank = ["routine", "deep", "frontier"]
            .iter()
            .position(|v| *v == name)
            .map_or(0, |v| v + 1);
        Ok(policy
            .tiers
            .get(name)
            .ok_or_else(|| Error::new("council tier absent"))?
            .iter()
            .map(|seat| (rank, seat.clone()))
            .collect())
    };
    let mut seats = tier(if request.workload == "routine" {
        "routine"
    } else {
        "deep"
    })?;
    if request.workload != "routine" {
        seats.extend(tier(if request.workload == "frontier" {
            "frontier"
        } else {
            "routine"
        })?);
    }
    for extra in &policy.council.extra {
        if seats.iter().all(|(_, v)| v.provider != extra.provider) {
            seats.push((0, extra.clone()));
        }
    }
    // Council requests have no trusted public-repository authorization input.
    let mut skipped: Vec<_> = seats
        .iter()
        .filter(|(_, seat)| seat.public_only)
        .map(|(_, seat)| {
            serde_json::json!({
                "provider": seat.provider,
                "model": seat.model,
                "reason": "council requires private routes",
            })
        })
        .collect();
    seats.retain(|(_, seat)| !seat.public_only);
    require(!seats.is_empty(), "council requires private routes")?;
    let providers = seats
        .iter()
        .map(|(_, v)| v.provider.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(",");
    let catalog = crate::services::query(
        service,
        crate::NativeCommand::ProviderCatalog,
        repo,
        &["--providers", &providers, "--json"],
        stop,
    )?;
    let rows = if catalog.is_array() {
        crate::value::array(&catalog)
    } else {
        crate::value::array(&catalog["providers"])
    };
    let allow_partial = request.allow_partial
        || std::env::var_os("OMS_COUNCIL_ALLOW_PARTIAL").is_some_and(|v| v == "1");
    let mut resolved = Vec::new();
    let mut catalog_evidence = Vec::new();
    for (rank, seat) in seats {
        let mut evidence = serde_json::json!({
            "provider": seat.provider,
            "configured_model": seat.model,
            "catalog_status": "missing",
        });
        let resolution = (|| -> Result<(String, String)> {
            let row = rows
                .iter()
                .find(|v| v["provider"] == seat.provider)
                .ok_or_else(|| Error::new("catalog lookup failed"))?;
            evidence["catalog_status"] = "unavailable".into();
            let report = crate::routing::ProviderEvidence::from_catalog_row(row)?;
            evidence["reported_probe"] = serde_json::json!(report.reported_probe);
            evidence["catalog_age_seconds"] = serde_json::json!(report.catalog_age_seconds);
            evidence["probe_age_seconds"] = serde_json::json!(report.probe_age_seconds);
            require(
                row["installed"] == true || row["present"] == true,
                "provider is not installed",
            )?;
            require(row["usable"] != false, "provider is reported unusable")?;
            let (field, models) = ["routable", "catalog_models", "models"]
                .into_iter()
                .find_map(|field| row.get(field).map(|models| (field, models)))
                .ok_or_else(|| Error::new("model catalog unavailable"))?;
            evidence["model_source"] = field.into();
            evidence["catalog_status"] = "malformed".into();
            let models = models
                .as_array()
                .ok_or_else(|| Error::new("malformed model catalog"))?
                .iter()
                .map(|v| {
                    let value = v
                        .as_str()
                        .ok_or_else(|| Error::new("malformed model catalog"))?;
                    if seat.provider == "antigravity" {
                        return native_model::agy_catalog_selector(value)
                            .map(str::to_owned)
                            .ok_or_else(|| Error::new("malformed model catalog"));
                    }
                    require(
                        !value.is_empty()
                            && value
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"-._/:".contains(&c)),
                        "malformed model catalog",
                    )?;
                    Ok(value.to_owned())
                })
                .collect::<Result<Vec<_>>>()?;
            let fallback = models.is_empty()
                && seat.provider == "claude"
                && report.reported_probe.as_deref() == Some("unsupported");
            evidence["catalog_status"] = if fallback {
                "unsupported"
            } else if models.is_empty() {
                "empty"
            } else {
                "available"
            }
            .into();
            let effort = native_model::normalized_effort(&seat.effort);
            let model = if fallback {
                crate::routing::valid_route(&seat)?;
                crate::routing::resolve_route_model(
                    Some(&report),
                    &seat.provider,
                    &seat.model,
                    effort,
                )
                .map_err(Error::new)?
            } else {
                require(!models.is_empty(), "empty model catalog")?;
                let model =
                    crate::routing::routable_route_model(&seat.provider, &seat.model, &models)?;
                let model = crate::routing::resolve_route_model(
                    Some(&report),
                    &seat.provider,
                    &model,
                    effort,
                )
                .map_err(Error::new)?;
                let claude_alias = seat.provider == "claude"
                    && crate::routing::route_family(&seat.provider, &model)
                        .is_some_and(|(_, version)| version == [u64::MAX]);
                require(
                    claude_alias || models.contains(&model),
                    "resolved model absent from routable catalog",
                )?;
                model
            };
            evidence["resolved_model"] = serde_json::json!(model);
            evidence["model_selection"] = if fallback { "configured" } else { "catalog" }.into();
            native_model::validate_effort(&seat.provider, &model, effort).map_err(Error::new)?;
            evidence["requested_effort"] =
                serde_json::json!((!effort.is_empty()).then_some(effort));
            let support = report.effort_support(&seat.provider, &model, effort, None);
            evidence["effort_support"] = match support {
                EffortSupport::Fixed => "fixed",
                EffortSupport::ProviderDefault => "provider_default",
                EffortSupport::ReportedSupported => "reported_supported",
                EffortSupport::ReportedUnsupported => "reported_unsupported",
                EffortSupport::Unknown => "unknown",
            }
            .into();
            require(
                support != EffortSupport::ReportedUnsupported,
                "resolved model does not report support for council reasoning effort",
            )?;
            Ok((model, effort.into()))
        })();
        let route = evidence["resolved_model"]
            .as_str()
            .unwrap_or(&seat.model)
            .to_owned();
        catalog_evidence.push(evidence);
        resolved.push((rank, seat, route, resolution));
    }
    let duplicate = duplicate_seats(
        &resolved
            .iter()
            .map(|(rank, seat, route, resolution)| {
                (
                    *rank,
                    seat.provider.as_str(),
                    route.as_str(),
                    resolution.is_ok(),
                )
            })
            .collect::<Vec<_>>(),
    );
    let mut kept = Vec::new();
    for ((_, mut seat, route, resolution), duplicate) in resolved.into_iter().zip(duplicate) {
        if duplicate {
            skipped.push(serde_json::json!({
                "provider": seat.provider,
                "model": route,
                "reason": "duplicate resolved council seat",
            }));
            continue;
        }
        match resolution {
            Ok((model, effort)) => {
                seat.model = model;
                seat.effort = effort;
                kept.push(seat);
            }
            Err(e) if allow_partial => skipped.push(
                serde_json::json!({"provider":seat.provider,"model":seat.model,"reason":e.message}),
            ),
            Err(e) => {
                return Err(Error::new(format!(
                    "council: {} seat unavailable: {}",
                    seat.provider, e.message
                )));
            }
        }
    }
    let mut seats = budget_seats(kept, rounds, request.lenses.is_some())?;
    // One blind seat per lens, never repeating a route: surplus lenses are dropped.
    let lenses = request.lenses.as_ref().map(|lenses| {
        let used = lenses.len().min(seats.len());
        seats.truncate(used);
        lenses.split_at(used)
    });
    if let Some((used, _)) = lenses {
        let families = seats
            .iter()
            .map(|v| &v.provider)
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        require(
            families >= 2 && (allow_partial || used.len() < 3 || families >= 3),
            "council lenses require independent provider families (three for 3+ lenses)",
        )?;
    }
    let thread = if let Some(thread) = &request.thread {
        crate::identifier(thread)?;
        thread.clone()
    } else if request.lenses.is_some() {
        "panel-council".into()
    } else {
        format!("panel-council-{}", &url_uuid_v5(&request.task_id)[..24])
    };
    let thread = if request.lenses.is_some() {
        format!(
            "{}-{}",
            &thread[..thread.len().min(126)],
            crate::value::unique()?
        )
    } else {
        thread
    };
    let targets = seats
        .iter()
        .map(|v| {
            let effort = if v.effort.is_empty() {
                "auto"
            } else {
                &v.effort
            };
            format!("{}:effort={effort}:model={}", v.provider, v.model)
        })
        .collect::<Vec<_>>()
        .join(",");
    let mut argv = vec!["--providers".to_owned(), targets];
    if request.until_agreement {
        argv.extend([
            "--until-agreement".into(),
            "--max-rounds".into(),
            rounds.to_string(),
        ]);
    } else {
        argv.extend(["--debate".into(), rounds.to_string()]);
    }
    argv.extend([
        "--deliberation".into(),
        "--require-complete".into(),
        "--no-task".into(),
        "--no-memory".into(),
        "--prompt".into(),
        request.prompt.clone(),
        "--thread".into(),
        thread.clone(),
    ]);
    let primary = seats.len() * (rounds + 1);
    let mut plan = serde_json::json!({"schema":1,"kind":"oms-panel-council-plan","argv":argv,"thread":thread,"seats":seats.len(),"seat_routes":seats,"catalog_evidence":catalog_evidence,"families":seats.iter().map(|v| &v.provider).collect::<std::collections::BTreeSet<_>>().len(),"primary_calls":primary,"max_format_repairs":primary,"max_calls":primary*2,"skipped":skipped,"executes":false});
    if let Some((used, dropped)) = lenses {
        plan["lenses"] = serde_json::json!(used);
        plan["dropped_lenses"] = serde_json::json!(dropped);
    }
    Ok(plan)
}

/// RFC 4122 URL namespace UUID, using RFC 3174 SHA-1 only for name identity.
fn url_uuid_v5(name: &str) -> String {
    let mut bytes = vec![
        0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30,
        0xc8,
    ];
    bytes.extend_from_slice(name.as_bytes());
    let bits = (bytes.len() as u64).wrapping_mul(8);
    bytes.push(0x80);
    while bytes.len() % 64 != 56 {
        bytes.push(0);
    }
    bytes.extend_from_slice(&bits.to_be_bytes());
    let mut state = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for block in bytes.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (slot, chunk) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*chunk);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in words.into_iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | ((!b) & d), 0x5a827999),
                20..40 => (b ^ c ^ d, 0x6ed9eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut uuid = [0u8; 16];
    for (chunk, word) in uuid.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    uuid[6] = (uuid[6] & 0x0f) | 0x50;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    uuid.iter().map(|v| format!("{v:02x}")).collect()
}

#[cfg(test)]
mod uuid_tests {
    #[test]
    fn url_namespace_vectors() {
        for (name, expected) in [
            ("", "1b4db7eb40575ddf91e036dec72071f5"),
            ("python.org", "7af94e2b4dd950f09c9a8a48519bdef0"),
            (
                "https://www.widgets.com",
                "423435676fc35a6a80a283d9a01cadaa",
            ),
            ("한글", "518e75929d3c5384be103e828da44b67"),
        ] {
            assert_eq!(super::url_uuid_v5(name), expected);
        }
    }
}
#[cfg(test)]
mod council_seat_tests {
    use crate::services::{CommandOutput, ExecutionRequest, NativeCommand, PeerExecutor, Services};
    use serde_json::{Value, json};
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn duplicate_resolved_seats_keep_the_highest_resolved_tier() {
        let sol = "gpt-6.2-sol";
        let agy = "gemini-4-carbon-high";
        assert_eq!(
            super::duplicate_seats(&[
                (2, "claude", "opus", true),
                (2, "codex", sol, true),
                (2, "antigravity", agy, true),
                (1, "claude", "sonnet", true),
                (1, "codex", sol, false),
                (3, "antigravity", agy, true),
            ]),
            [false, false, true, false, true, false]
        );
        // A failed higher tier is not hidden by a lower duplicate that resolved.
        assert_eq!(
            super::duplicate_seats(&[(2, "codex", sol, false), (1, "codex", sol, true)]),
            [false, false]
        );
    }

    struct Catalog(Value);
    impl PeerExecutor for Catalog {
        fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> crate::Result<CommandOutput> {
            Err(crate::Error::new("no subprocesses in council unit test"))
        }
    }
    impl Services for Catalog {
        fn command(
            &self,
            command: NativeCommand,
            _: &Path,
            _: &[OsString],
            _: &AtomicBool,
        ) -> crate::Result<CommandOutput> {
            assert!(matches!(command, NativeCommand::ProviderCatalog));
            Ok(CommandOutput {
                stdout: serde_json::to_vec(&self.0).unwrap(),
                cleanup_complete: true,
                output_complete: true,
                ..Default::default()
            })
        }
    }
    fn catalog(sol_efforts: Value) -> Catalog {
        Catalog(json!({"providers":[
            {"provider":"claude", "present":true, "catalog_probe":"unsupported", "catalog_models":[]},
            {"provider":"codex", "present":true, "catalog_models":["gpt-6.2-sol"], "model_effort_scales":{"gpt-6.2-sol":sol_efforts}},
            {"provider":"antigravity", "present":true, "routable":["gemini-4-carbon-high\tGemini 4 Carbon (High)"], "model_effort_scales":{"gemini-4-carbon":["high"]}, "selectors":{"gemini-4-carbon":{"high":"gemini-4-carbon-high"}}}
        ]}))
    }
    fn deep_request(lenses: Option<&[&str]>) -> super::CouncilRequest {
        // allow_partial would let a failing seat be skipped and hide the abort under test.
        assert!(
            std::env::var_os("OMS_COUNCIL_ALLOW_PARTIAL").is_none(),
            "unset OMS_COUNCIL_ALLOW_PARTIAL to run the council seat tests"
        );
        super::CouncilRequest {
            owner: "codex".into(),
            task_id: "task-1".into(),
            label: "council".into(),
            prompt: "Review private repository changes".into(),
            thread: None,
            rounds: Some(if lenses.is_some() { 0 } else { 1 }),
            workload: "deep".into(),
            lenses: lenses.map(|v| v.iter().map(|&v| v.to_owned()).collect()),
            until_agreement: false,
            max_rounds: None,
            allow_partial: false,
            dry_run: true,
            room: None,
            main_attempt: None,
            participant: None,
        }
    }
    fn council_with(
        policy: &crate::routing::Policy,
        request: &super::CouncilRequest,
        service: &Catalog,
    ) -> crate::Result<Value> {
        super::council_plan(
            Path::new("."),
            request,
            policy,
            service,
            &AtomicBool::new(false),
        )
    }
    fn council(request: &super::CouncilRequest, service: &Catalog) -> crate::Result<Value> {
        council_with(
            &crate::routing::Policy::bundled().unwrap(),
            request,
            service,
        )
    }

    #[test]
    fn deep_council_skips_a_lower_tier_duplicate_before_its_effort_fails() {
        let plan = council(&deep_request(None), &catalog(json!(["high"]))).unwrap();
        assert_eq!(
            plan["argv"][1],
            "claude:effort=high:model=opus,codex:effort=high:model=gpt-6.2-sol,antigravity:effort=high:model=gemini-4-carbon-high,claude:effort=medium:model=sonnet"
        );
        assert_eq!(plan["primary_calls"], 8);
        assert_eq!(plan["max_calls"], 16);
        assert_eq!(
            plan["skipped"][1],
            json!({"provider":"codex","model":"gpt-6.2-sol","reason":"duplicate resolved council seat"})
        );
        // Distinct configured IDs that resolve to one catalog model are one route.
        let mut policy = crate::routing::Policy::bundled().unwrap();
        let routine = policy.tiers.get_mut("routine").unwrap();
        routine
            .iter_mut()
            .find(|v| v.provider == "codex")
            .unwrap()
            .model = "gpt-6.1-sol".into();
        let mut service = catalog(json!(["high"]));
        service.0["providers"][1]["catalog_models"] = json!(["gpt-6.1-sol", "gpt-6.2-sol"]);
        let converged = council_with(&policy, &deep_request(None), &service).unwrap();
        assert_eq!(converged["argv"], plan["argv"]);
        assert_eq!(converged["skipped"], plan["skipped"]);
        assert_eq!(
            converged["catalog_evidence"][4]["configured_model"],
            "gpt-6.1-sol"
        );
        assert_eq!(
            converged["catalog_evidence"][4]["resolved_model"],
            "gpt-6.2-sol"
        );
        // The kept higher-tier seat still aborts the council when it is unsupported.
        assert_eq!(
            council(&deep_request(None), &catalog(json!(["medium"])))
                .unwrap_err()
                .message,
            "council: codex seat unavailable: resolved model does not report support for council reasoning effort"
        );
    }

    #[test]
    fn lenses_are_capped_at_the_distinct_routes() {
        let request = deep_request(Some(&["a", "b", "c", "d", "e"]));
        let plan = council(&request, &catalog(json!(["medium", "high"]))).unwrap();
        let targets = plan["argv"][1]
            .as_str()
            .unwrap()
            .split(',')
            .collect::<Vec<_>>();
        assert_eq!(
            targets,
            [
                "claude:effort=high:model=opus",
                "codex:effort=high:model=gpt-6.2-sol",
                "antigravity:effort=high:model=gemini-4-carbon-high",
                "claude:effort=medium:model=sonnet",
            ]
        );
        assert_eq!(plan["lenses"], json!(["a", "b", "c", "d"]));
        assert_eq!(plan["dropped_lenses"], json!(["e"]));
        assert_eq!(plan["primary_calls"], 4);
    }
}
pub fn council_execute(
    repo: &Path,
    request: &CouncilRequest,
    policy: &crate::routing::Policy,
    service: &dyn crate::Services,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Value> {
    let mut plan = council_plan(repo, request, policy, service, stop)?;
    if request.dry_run {
        return Ok(plan);
    }
    crate::parent_only()?;
    require(
        ["codex", "claude", "antigravity", "pi"].contains(&request.owner.as_str()),
        "invalid council owner",
    )?;
    if let Some(parent) = &request.main_attempt {
        crate::identifier(parent)?;
        let row = crate::services::query(
            service,
            crate::NativeCommand::Events,
            repo,
            &["show", "--attempt", parent, "--json"],
            stop,
        )?;
        require(
            row["attempt_id"] == *parent
                && row["tool"] == "panel-main"
                && row["provider"] == request.owner
                && row["terminal"] == false,
            "council main identity does not match an active owner",
        )?;
        if let Some(room) = &request.room {
            require(
                row["refs"]["panel_room_id"] == *room
                    && request.participant.as_deref() == Some(crate::state::main_participant(&row)),
                "council main room binding differs",
            )?;
        }
    }
    if request.room.is_some() {
        require(
            request.main_attempt.is_some() && request.participant.is_some(),
            "room council requires an owning main",
        )?;
    }
    if let Some(room_id) = &request.room {
        crate::identifier(room_id)?;
        let room = crate::services::query(
            service,
            crate::NativeCommand::Room,
            repo,
            &["show", "--id", room_id, "--exact", "--json"],
            stop,
        )?;
        let mut joined_mains = crate::value::array(&room["participants"])
            .iter()
            .filter(|v| v["role"] == "main" && v["joined"] == true);
        require(
            room["id"] == *room_id
                && room["closed"] == false
                && room["successor"].is_null()
                && joined_mains.next().is_some_and(|v| {
                    v["participant"].as_str() == request.participant.as_deref()
                        && v["provider"] == request.owner
                })
                && joined_mains.next().is_none(),
            "council owner is not joined to an open room",
        )?;
        let attempts = crate::services::query(
            service,
            crate::NativeCommand::Events,
            repo,
            &["list", "--json"],
            stop,
        )?;
        let mains =
            crate::state::active_mains(crate::value::array(&attempts), room_id, &request.owner);
        require(
            mains.len() == 1 && mains[0]["attempt_id"].as_str() == request.main_attempt.as_deref(),
            "select a unique active main before starting a council",
        )?;
    }
    let mut start = crate::services::args(&[
        "start",
        "--provider",
        &request.owner,
        "--tool",
        "panel-council",
        "--task-id",
        &request.task_id,
        "--ref",
        "panel_role=advisor",
        "--ref",
        &format!("panel_owner={}", request.owner),
        "--ref",
        &format!("panel_label={}", request.label),
        "--ref",
        "panel_purpose=advise",
        "--ref",
        "panel_location=repository",
        "--ref",
        &format!(
            "panel_thread={}",
            plan["thread"].as_str().unwrap_or_default()
        ),
        "--then",
        "starting",
        "--then",
        "working",
    ]);
    if let Some(main) = &request.main_attempt {
        start.extend(["--parent-attempt-id".into(), main.into()]);
    }
    if let Some(room) = &request.room {
        start.extend(["--ref".into(), format!("panel_room_id={room}").into()]);
    }
    if let Some(participant) = &request.participant {
        start.extend([
            "--ref".into(),
            format!("panel_room_participant={participant}").into(),
        ]);
    }
    let started = service.command(crate::NativeCommand::Events, repo, &start, stop)?;
    started.success()?;
    let attempt = String::from_utf8(started.stdout)
        .map_err(Error::new)?
        .trim()
        .to_owned();
    crate::identifier(&attempt)?;
    let argv = crate::value::array(&plan["argv"])
        .iter()
        .map(|v| {
            v.as_str()
                .map(std::ffi::OsString::from)
                .ok_or_else(|| Error::new("malformed council argv"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut execution = crate::services::ExecutionRequest::new(argv, repo);
    execution.heartbeat = Some(crate::services::ActivityHeartbeat {
        repo: repo.to_path_buf(),
        attempt: attempt.clone(),
        actor: "panel-council".into(),
    });
    execution.remove_environment = crate::services::args(&[
        "OMS_ATTEMPT_ID",
        "OMS_OPERATION_ID",
        "OMS_COUNCIL_LENSES",
        "OMS_PANEL_EXPLICIT_TARGET",
    ]);
    execution.environment = vec![
        ("OMS_TASK_ID".into(), request.task_id.clone().into()),
        ("OMS_PANEL_DISPATCH".into(), "1".into()),
        ("OMS_PANEL_ROLE".into(), "advisor".into()),
        ("OMS_PANEL_STRATEGY".into(), "advisor".into()),
        ("OMS_PANEL_PURPOSE".into(), "advise".into()),
        ("OMS_PANEL_WORKLOAD".into(), "main".into()),
        ("OMS_PANEL_LABEL".into(), request.label.clone().into()),
    ];
    if request.lenses.is_some() {
        let lenses = crate::value::array(&plan["lenses"])
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(",");
        execution
            .environment
            .push(("OMS_COUNCIL_LENSES".into(), lenses.into()));
    }
    let outcome = service.command_context(crate::NativeCommand::PeerAsk, &execution, stop);
    let output = outcome.map_err(|e| Error {
        publication_uncertain: true,
        ..Error::new(format!(
            "council {attempt} execution unconfirmed; preserve live lifecycle and reconcile: {}",
            e.message
        ))
    })?;
    require(
        output.cleanup_complete,
        "council cleanup unconfirmed; preserve live lifecycle and reconcile",
    )
    .map_err(|e| Error {
        publication_uncertain: true,
        ..e
    })?;
    let passed = output.success().is_ok();
    let cancelled = stop.load(std::sync::atomic::Ordering::Acquire) || output.code == 130;
    let mut finish = crate::services::args(&["transition", "--attempt", &attempt, "--state"]);
    if passed {
        finish.extend(crate::services::args(&[
            "verifying",
            "--then",
            "review",
            "--then",
            "done",
            "--reason-code",
            "council_complete",
        ]));
    } else {
        finish.extend(crate::services::args(&[
            if cancelled { "cancelled" } else { "failed" },
            "--reason-code",
            "council_incomplete",
        ]));
    }
    service
        .command(
            crate::NativeCommand::Events,
            repo,
            &finish,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .and_then(|v| v.success())
        .map_err(|e| Error {
            publication_uncertain: true,
            ..Error::new(format!(
                "council {attempt} requires lifecycle reconciliation: {}",
                e.message
            ))
        })?;
    output
        .success()
        .map_err(|error| council_publication_error(&output, &plan).unwrap_or(error))?;
    plan["executes"] = true.into();
    plan["attempt_id"] = attempt.into();
    plan["exit"] = output.code.into();
    Ok(plan)
}

fn council_publication_error(
    output: &crate::services::CommandOutput,
    plan: &Value,
) -> Option<Error> {
    if output.code == 0
        || !output.stdout.is_empty()
        || !output.cleanup_complete
        || !output.output_complete
        || output.limited
        || output.stderr.len() > 256
    {
        return None;
    }
    // PeerAsk runs in a subprocess for Council. Accept its complete, fixed
    // diagnostic and rebuild it from the admitted seat and allowed stage.
    let stderr = std::str::from_utf8(&output.stderr).ok()?;
    // The public CLI adds a usage hint to exit status 2.
    let stderr = if output.code == 2 {
        stderr
            .strip_suffix("hint: run `oms peer-ask --help` for usage\n")
            .unwrap_or(stderr)
    } else {
        stderr
    };
    let diagnostic = stderr
        .strip_prefix("error: council seat ")?
        .strip_suffix(" failed; reconcile before retrying\n")?;
    let (seat, detail) = diagnostic.split_once(" round ")?;
    let (round, stage) = detail.split_once(": ")?;
    let [digit @ b'0'..=b'5'] = round.as_bytes() else {
        return None;
    };
    let round = usize::from(*digit - b'0');
    let max_round = match plan["argv"].as_array()?.as_slice() {
        [_, _, flag, count, ..] if flag == "--debate" => count.as_str()?.parse().ok()?,
        [_, _, flag, limit, count, ..]
            if flag == "--until-agreement" && limit == "--max-rounds" =>
        {
            count.as_str()?.parse::<usize>().ok()?.checked_sub(1)?
        }
        _ => return None,
    };
    if round > max_round {
        return None;
    }
    let provider = plan["seat_routes"]
        .as_array()?
        .iter()
        .filter_map(|route| route["provider"].as_str())
        .find(|provider| *provider == seat)?;
    let stage = ["artifact write", "artifact index write", "thread append"]
        .into_iter()
        .find(|allowed| *allowed == stage)?;
    Some(Error {
        publication_uncertain: true,
        ..Error::new(format!(
            "council seat {provider} round {round}: {stage} failed"
        ))
    })
}

pub fn stopped_worker_proof(repo: &Path, worker: &Value, attempts: &[Value]) -> Result<Value> {
    crate::control::stopped(repo, worker, attempts)
}

#[derive(Debug, Clone, Default)]
pub struct SettleReviewRequest {
    pub owner: Option<String>,
    pub owner_attempt: Option<String>,
    pub explicit: Vec<String>,
    pub reason: Option<String>,
    pub apply: bool,
    pub legacy: bool,
    pub legacy_older_than: Option<f64>,
    pub standalone: bool,
    pub older_than: Option<f64>,
    pub aged_days: Option<f64>,
}

/// Validate a human or generated review settlement reason against the native
/// Events `panel_review_reason` ref contract before dry-run or apply.
fn validate_review_reason_ref(reason: &str) -> Result<()> {
    use crate::native::operations::value::{V, obj};
    let row = obj([
        ("schema", 1usize.into()),
        ("event_id", "aevt_0".into()),
        ("ts", "2000-01-01T00:00:00Z".into()),
        ("attempt_id", "att_0".into()),
        ("seq", 1usize.into()),
        ("event_type", "attempt.state_changed".into()),
        ("from_state", "review".into()),
        ("to_state", "cancelled".into()),
        ("refs", obj([("panel_review_reason", V::from(reason))])),
    ]);
    crate::native::operations::validate_event_row(&row, 0)
        .map_err(|err| Error::new(format!("invalid panel_review_reason ref: {err}")))
}

pub fn settle_review(
    repo: &Path,
    request: &SettleReviewRequest,
    service: &dyn crate::Services,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Value> {
    use crate::services::{NativeCommand, query};
    use crate::value::{array, text};
    use std::collections::{BTreeMap, BTreeSet};

    crate::parent_only()?;
    if let Some(owner) = &request.owner {
        crate::identifier(owner)?;
    }
    if let Some(att) = &request.owner_attempt {
        crate::identifier(att)?;
    }
    for ident in &request.explicit {
        crate::identifier(ident)?;
    }
    require(
        !request.legacy || request.owner_attempt.is_some(),
        "--legacy requires --owner-attempt",
    )?;
    require(
        request.legacy_older_than.is_none() || request.legacy,
        "--legacy-older-than requires --legacy",
    )?;
    require(
        !request.standalone
            || (request.owner.is_none()
                && request.owner_attempt.is_none()
                && request.explicit.is_empty()
                && request.reason.is_none()
                && !request.legacy),
        "--standalone cannot be combined with owner or attempt selection",
    )?;
    if let Some(days) = request.aged_days {
        require(
            days.is_finite() && days >= 7.0,
            "--aged-days must be finite and at least 7",
        )?;
        require(
            request.older_than.is_none() && request.explicit.is_empty() && request.reason.is_none(),
            "--aged-days cannot be combined with --older-than, --attempt or --reason",
        )?;
        validate_review_reason_ref(&format!(
            "aged verifying without owner decision ({days} days)"
        ))?;
    }
    require(
        request.older_than.is_none() || request.standalone,
        "--older-than requires --standalone",
    )?;
    require(
        !request.standalone || request.older_than.is_some() || request.aged_days.is_some(),
        "--standalone requires --older-than DAYS or --aged-days DAYS",
    )?;
    for (flag, val) in [
        ("--legacy-older-than", request.legacy_older_than),
        ("--older-than", request.older_than),
    ] {
        if let Some(hours_or_days) = val {
            require(
                hours_or_days.is_finite() && hours_or_days > 0.0,
                &format!("{flag} must be finite and positive"),
            )?;
        }
    }
    if let Some(days) = request.older_than {
        validate_review_reason_ref(&format!("standalone review older than {days} days"))?;
    }
    if !request.explicit.is_empty() {
        let reason = request.reason.as_deref().unwrap_or("");
        require(
            !reason.is_empty() && reason.len() <= 200 && !reason.chars().any(|c| (c as u32) < 32),
            "--attempt requires a one-line --reason of 1..200 characters",
        )?;
        validate_review_reason_ref(reason)?;
    } else {
        require(request.reason.is_none(), "--reason requires --attempt")?;
    }

    let store = Store::open(repo)?;
    let _tx = if request.apply {
        Some(store.transaction("panel-results", Duration::from_secs(10))?)
    } else {
        None
    };

    let attempts_val = query(
        service,
        NativeCommand::Events,
        repo,
        &["list", "--json"],
        stop,
    )?;
    let attempts = array(&attempts_val);
    let artifacts = crate::results::index_rows(repo)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(Error::new)?
        .as_secs_f64();

    let plan_path = store.repo().join(".oms/plan/tasks.json");
    let plan_exists = std::fs::symlink_metadata(&plan_path).is_ok();
    let plan = if plan_exists {
        store.json(Path::new(".oms/plan/tasks.json"), 4 * 1024 * 1024, true)
    } else {
        Ok(None)
    };
    let (plan_unreadable, plan_id) = match plan {
        Ok(Some(v)) => match v["plan_id"].as_str() {
            Some(id) if !id.is_empty() => (false, Some(id.to_owned())),
            _ => (true, None),
        },
        Ok(None) => (plan_exists, None),
        Err(_) => (true, None),
    };

    let mut parents = BTreeSet::new();
    let mut legacy_parents = BTreeSet::new();
    let legacy_hours = request
        .legacy
        .then(|| request.legacy_older_than.unwrap_or(24.0));
    if !request.standalone {
        for row in attempts
            .iter()
            .filter(|v| v["tool"] == "panel-main" || v["refs"]["panel_role"] == "main")
        {
            let aid = text(row, "attempt_id");
            if aid.is_empty() {
                continue;
            }
            if let Some(req_att) = &request.owner_attempt
                && &aid != req_att
            {
                continue;
            }
            let row_owner = row["refs"]["panel_owner"]
                .as_str()
                .filter(|v| !v.is_empty())
                .or_else(|| row["provider"].as_str())
                .unwrap_or_default();
            if let Some(req_owner) = &request.owner
                && row_owner != req_owner
            {
                continue;
            }
            let dead = crate::state::TERMINAL_STATES.contains(&text(row, "state").as_str());
            if !dead {
                parents.insert(aid);
            } else if let Some(hours) = legacy_hours {
                let age_hours = crate::metrics::stamp(&row["created_at"])
                    .map(|t| (now - t) / 3600.0)
                    .unwrap_or(0.0);
                if age_hours >= hours {
                    parents.insert(aid.clone());
                    legacy_parents.insert(aid);
                }
            }
        }
    }

    let mut decisions: BTreeMap<String, (Value, Value)> = BTreeMap::new();
    if request.aged_days.is_none() && !request.standalone {
        for row in &artifacts {
            if row["kind"] != "panel-result" {
                continue;
            }
            let task = text(row, "task_id");
            if task.is_empty() {
                continue;
            }
            if let Ok(bytes) = crate::results::indexed_artifact(&store, row)
                && let Ok(payload) = crate::decode(&bytes, 1024 * 1024)
            {
                let main_att = text(&payload, "main_attempt_id");
                if !main_att.is_empty() && parents.contains(&main_att) {
                    decisions.insert(task, (payload, row.clone()));
                }
            }
        }
    }

    let explicit_set: BTreeSet<&str> = request.explicit.iter().map(String::as_str).collect();
    let panel_caller = std::env::var_os("OMS_ROOM_REPO")
        .and_then(|path| std::fs::canonicalize(path).ok())
        .filter(|path| path == store.repo())
        .and_then(|_| std::env::var("OMS_ROOM_PARTICIPANT").ok())
        .filter(|caller| !caller.is_empty());
    let eligible_states: &[&str] = if request.aged_days.is_some() {
        &["working", "verifying", "blocked", "review"]
    } else {
        &["review"]
    };

    let mut report = serde_json::json!({
        "candidates": [],
        "pending": [],
        "errors": [],
        "applied": [],
        "superseded": [],
        "terminal": 0u64,
        "executes": request.apply,
    });
    let mut terminal_count = 0u64;

    for row in attempts {
        if row["refs"]["panel_role"] != "worker" || row["refs"]["panel_access"] != "write" {
            continue;
        }
        let ident = text(row, "attempt_id");
        let parent = text(row, "parent_attempt_id");
        let state = text(row, "state");
        if crate::state::TERMINAL_STATES.contains(&state.as_str()) {
            terminal_count += 1;
        }
        let explicit_chosen = explicit_set.contains(ident.as_str());
        if !request.standalone
            && (!parents.contains(&parent)
                || (explicit_chosen
                    && (parents.len() != 1
                        || panel_caller
                            .as_ref()
                            .is_some_and(|caller| caller != &parent))))
        {
            continue;
        }
        if !eligible_states.contains(&state.as_str()) && !explicit_chosen {
            continue;
        }
        let task = text(row, "task_id");
        // Landing settles only owner-decision sweeps; standalone, aged and explicit sweeps keep
        // their own selection.
        let landed = !request.standalone
            && request.aged_days.is_none()
            && request.explicit.is_empty()
            && state == "review"
            && crate::control::admission(&artifacts, row).is_some();

        let mut target: Option<(&str, &str)> = None;
        let mut selection_reason: Option<String> = None;

        if landed {
            target = Some(("done", "landed_patch"));
            selection_reason = Some("landed_patch".into());
        } else if let Some(days) = request.aged_days {
            let stamp = crate::metrics::stamp(&row["updated_at"])
                .or_else(|| crate::metrics::stamp(&row["created_at"]));
            let age_days = stamp.map(|t| (now - t) / 86400.0).unwrap_or(0.0);
            if age_days >= days {
                target = Some(("cancelled", "aged_unsettled"));
                selection_reason =
                    Some(format!("aged {state} without owner decision ({days} days)"));
            }
        } else if request.standalone {
            if let Some(days) = request.older_than {
                let stamp = crate::metrics::stamp(&row["updated_at"])
                    .or_else(|| crate::metrics::stamp(&row["created_at"]));
                let age_days = stamp.map(|t| (now - t) / 86400.0).unwrap_or(0.0);
                if age_days >= days {
                    target = Some(("cancelled", "standalone_older"));
                    selection_reason = Some(format!("standalone review older than {days} days"));
                }
            }
        } else if explicit_chosen {
            target = Some(("cancelled", "owner_explicit_settle"));
            selection_reason = request.reason.clone();
        } else if let Some((payload, _)) = decisions.get(&task) {
            let same_plan = plan_id
                .as_ref()
                .is_none_or(|id| payload["plan_id"].as_str().is_none_or(|p| p == id));
            if same_plan {
                let superseded = crate::value::array(&payload["superseded_attempts"])
                    .iter()
                    .any(|v| v["attempt_id"] == ident);
                if superseded {
                    target = Some(("cancelled", "owner_superseded"));
                    selection_reason = Some("owner_superseded".into());
                    report["superseded"]
                        .as_array_mut()
                        .unwrap()
                        .push(ident.clone().into());
                } else {
                    match payload["outcome"].as_str() {
                        Some("accepted") => {
                            target = Some(("done", "owner_accepted"));
                            selection_reason = Some("owner_accepted".into());
                        }
                        Some("completed") => {
                            target = Some(("done", "owner_completed"));
                            selection_reason = Some("owner_completed".into());
                        }
                        Some("rejected") => {
                            target = Some(("cancelled", "owner_rejected"));
                            selection_reason = Some("owner_rejected".into());
                        }
                        _ => {}
                    }
                }
            }
        }

        if plan_unreadable && target.is_some() && !landed {
            target = None;
        }
        let stopped_ok = crate::control::stopped(repo, row, attempts).is_ok();
        let exit_proven = artifacts
            .iter()
            .any(|art| art["attempt_id"] == ident && art["exit"].is_i64())
            || row["exit"].is_i64();

        if let Some((dest_state, reason_code)) = target
            && eligible_states.contains(&state.as_str())
            && (stopped_ok
                || exit_proven
                || landed
                || legacy_parents.contains(&parent)
                || request.standalone)
        {
            if let Some(reason_text) = &selection_reason {
                validate_review_reason_ref(reason_text)?;
            }
            report["candidates"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "attempt_id": ident,
                    "task_id": task,
                    "from_state": state,
                    "to_state": dest_state,
                    "reason_code": reason_code,
                    "reason": selection_reason,
                }));
            if request.apply {
                let apply_res = (|| -> Result<()> {
                    let seq = row["sequence"]
                        .as_u64()
                        .ok_or_else(|| Error::new("worker sequence unavailable"))?;
                    let key = format!(
                        "settle-review-{}",
                        crate::digest(
                            format!("{ident}:{state}:{dest_state}:{reason_code}").as_bytes()
                        )
                    );
                    let mut args = crate::services::args(&[
                        "transition",
                        "--attempt",
                        &ident,
                        "--state",
                        dest_state,
                        "--expected-state",
                        &state,
                        "--expected-seq",
                        &seq.to_string(),
                        "--actor",
                        "panel-review-settlement",
                        "--reason-code",
                        reason_code,
                        "--idempotency-key",
                        &key,
                    ]);
                    if let Some(reason_text) = &selection_reason {
                        args.extend([
                            "--ref".into(),
                            format!("panel_review_reason={reason_text}").into(),
                        ]);
                    }
                    service
                        .command(NativeCommand::Events, repo, &args, stop)?
                        .success()
                })();
                match apply_res {
                    Ok(()) => report["applied"].as_array_mut().unwrap().push(ident.into()),
                    Err(e) => report["errors"]
                        .as_array_mut()
                        .unwrap()
                        .push(serde_json::json!({
                            "attempt_id": ident,
                            "error": crate::eventlog::clean(&e.message, 240),
                        })),
                }
            }
        } else {
            let pending_reason = if target.is_none() {
                if plan_unreadable {
                    "plan_unreadable"
                } else {
                    "rework"
                }
            } else if state == "blocked" {
                "aged_days_required"
            } else {
                "not_in_review"
            };
            let mut item = serde_json::json!({
                "attempt_id": ident,
                "task_id": task,
                "state": state,
                "reason": pending_reason,
            });
            if let Some(days) = request.aged_days {
                item["aged_days"] = days.into();
            } else if let Some(days) = request.older_than {
                item["older_than_days"] = days.into();
            }
            report["pending"].as_array_mut().unwrap().push(item);
        }
    }
    report["terminal"] = terminal_count.into();
    Ok(report)
}

#[cfg(test)]
mod settle_review_tests {
    use super::validate_review_reason_ref;

    #[test]
    fn review_reason_ref_matches_native_events_contract() {
        for valid in [
            "superseded attempt",
            "reworked in PR #332",
            "replaced src/review.rs",
            "score=0 retry",
            "a..b/c",
            "replaced ../old",
            "대체된 시도",
        ] {
            assert!(
                validate_review_reason_ref(valid).is_ok(),
                "expected valid panel_review_reason ref: {valid:?}"
            );
        }

        let oversized = "x".repeat(241);
        for invalid in [
            "/abs/path",
            "\\unc\\path",
            "C:/drive/path",
            "d:\\drive\\path",
            "..",
            "../escape",
            "a/../b",
            "a/..",
            "line1\nline2",
            "line1\rline2",
            oversized.as_str(),
        ] {
            let Err(err) = validate_review_reason_ref(invalid) else {
                panic!("expected malformed ref rejection: {invalid:?}");
            };
            assert!(
                err.message.contains("invalid panel_review_reason ref"),
                "unexpected error for {invalid:?}: {}",
                err.message
            );
        }
    }
}
