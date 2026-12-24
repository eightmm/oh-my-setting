//! One catalog for routing and display. Drop superseded releases on each login
//! before picking profile defaults. The compact view can still group variants.
use crate::{
    bench::ago,
    config::{Config, Project},
    provider::{Auth, Billing, Location, ModelInfo, State, Status},
    routing::{self, Want},
    types::{Action, Mode, Profile},
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

/// A model run this recently stays in view.
const RECENT: i64 = 30 * 86_400;

/// One account's models, as lines to print under its heading.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Shelf {
    pub id: String,
    /// Current models in columns, one line for each named-only group.
    pub lines: Vec<String>,
    /// Every model, a row each.
    pub all: Vec<String>,
    /// Kept for older clients. Superseded models are absent from both views.
    pub hidden: usize,
    /// The model and efforts of each row of `lines`, then its one-line groups:
    /// what two views are compared by, not the tags of one account.
    #[serde(skip)]
    rows: Vec<(String, String)>,
    #[serde(skip)]
    groups: Vec<String>,
}

/// The two sides of a version slot include the namespace and all variants.
/// A floating ID wins over dated snapshots of that same release.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Release {
    version: Vec<u32>,
    // Yearless snapshots tie; the month alone cannot establish their order.
    date: Option<time::Date>,
}

// No version slot (None) is different from a trailing version (Some("")).
fn parse(id: &str) -> ((&str, Option<&str>), Release) {
    use regex::Regex;
    use std::sync::LazyLock;
    use time::{Date, format_description::parse_borrowed};
    static DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"-(20[0-9]{2}-?[0-9]{2}-?[0-9]{2})$").unwrap());
    // The first version only. Leave sizes (32b), context (128k), quantization
    // (fp8), suffixes and a second model in a composite name alone.
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^[a-zA-Z]+|-[kmov]?)([0-9]+(?:[.-][0-9]+)*)(?:-|\[|$)").unwrap()
    });
    let base = id.rsplit('/').next().unwrap();
    let mut release = Release {
        version: Vec::new(),
        date: Some(Date::MAX),
    };
    let mut name = id;
    if let Some(c) = DATE.captures(base) {
        let form = if c[1].len() == 8 {
            "[year][month][day]"
        } else {
            "[year]-[month]-[day]"
        };
        let Ok(date) = Date::parse(&c[1], &parse_borrowed::<2>(form).unwrap()) else {
            // Do not reinterpret an invalid date as a very large version.
            return ((id, None), release);
        };
        release.date = Some(date);
        name = &id[..id.len() - c[0].len()];
    }
    let leaf = name.rsplit('/').next().unwrap();
    if let Some(c) = VERSION.captures(leaf)
        && let Some(mut version) = c[1]
            .split(['.', '-'])
            .map(|s| s.parse().ok())
            .collect::<Option<Vec<_>>>()
    {
        let v = c.get(1).unwrap();
        // A trailing -MMDD on a version (v3-0324) is not a minor version
        // greater than v3.1. Do not apply this to dotted versions or sizes.
        if name == id
            && v.end() == leaf.len()
            && let Some((_, mmdd)) = v.as_str().rsplit_once('-')
            && mmdd.len() == 4
            && mmdd.bytes().all(|b| b.is_ascii_digit())
            && let Ok(month) = mmdd[..2].parse::<u8>().unwrap().try_into()
            && Date::from_calendar_date(2000, month, mmdd[2..].parse().unwrap()).is_ok()
        {
            version.pop();
            release.date = None;
        }
        release.version = version;
        return (
            (
                &name[..name.len() - leaf.len() + v.start()],
                Some(&leaf[v.end()..]),
            ),
            release,
        );
    }
    ((name, None), release)
}

// An alias label can retire an older release of its own family, but it
// cannot establish a snapshot date, variant or a new executable model ID.
fn alias_release(m: &ModelInfo) -> Option<(String, Vec<u32>)> {
    let version = m
        .alias_version
        .as_ref()?
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    Some((format!("claude-{}-", m.id), version))
}

/// Applied once when a live or cached reading enters the manager. Keep provider
/// order for unrelated releases and ties. Never compare separate payers or hosts.
pub(crate) fn current(models: &mut Vec<ModelInfo>) {
    if models.len() < 2 {
        return;
    }
    let mut newest = HashMap::new();
    let mut keep = vec![true; models.len()];
    for (i, m) in models.iter().enumerate() {
        let (family, release) = parse(&m.id);
        let key = (
            family,
            &m.vendor,
            m.billing,
            m.execution_location,
            &m.endpoint,
        );
        let (best, rows) = newest
            .entry(key)
            .or_insert_with(|| (release.clone(), Vec::new()));
        if release > *best {
            for old in rows.drain(..) {
                keep[old] = false;
            }
            *best = release;
        } else if release < *best {
            keep[i] = false;
            continue;
        }
        rows.push(i);
    }
    for m in models.iter() {
        if let Some((prefix, version)) = alias_release(m)
            && let Some((best, rows)) = newest.get(&(
                (prefix.as_str(), Some("")),
                &m.vendor,
                m.billing,
                m.execution_location,
                &m.endpoint,
            ))
            && best.version < version
        {
            for &i in rows {
                keep[i] = false;
            }
        }
    }
    let mut keep = keep.into_iter();
    models.retain(|_| keep.next().unwrap());
}

/// Claude also accepts unlisted full IDs. Do not let that escape hatch restore
/// an obsolete version after filtering, even with a different date spelling.
pub(crate) fn superseded(id: &str, models: &[ModelInfo]) -> bool {
    // An unlisted Claude context modifier must not revive a retired base
    // ID. Explicitly listed context variants are matched before this check.
    let retired = |name: &str| {
        let (family, release) = parse(name);
        models.iter().any(|m| {
            let (other, known) = parse(&m.id);
            (family == other && release < known)
                || alias_release(m).is_some_and(|(prefix, version)| {
                    family == (prefix.as_str(), Some("")) && release.version < version
                })
        })
    };
    retired(id) || id.strip_suffix("[1m]").is_some_and(retired)
}

/// Whether `served` is another release of this alias than the one its label shows
/// now. Without a label, or for a name of another form, nothing says so.
pub(crate) fn moved_from(m: &ModelInfo, served: &str) -> bool {
    alias_release(m).is_some_and(|(prefix, version)| {
        let (family, release) = parse(served);
        family == (prefix.as_str(), Some("")) && release.version != version
    })
}

/// On this computer or one of the user's.
fn local(m: &ModelInfo) -> bool {
    matches!(
        m.execution_location,
        Some(Location::Local | Location::Remote)
    ) || m.billing == Some(Billing::Local)
}

/// How a model is paid for when that is not the account's own plan or key, which
/// routing reads the same way: such a model, and one on the user's computers,
/// runs only when a request names it.
pub(crate) fn elsewhere(status: &Status, m: &ModelInfo) -> Option<Billing> {
    m.billing.filter(|b| {
        !(*b == status.billing && matches!(b, Billing::Subscription | Billing::Metered))
    })
}

fn billed(billing: Billing) -> &'static str {
    match billing {
        Billing::Metered => "API key, metered",
        Billing::Subscription => "another plan",
        Billing::Local => "local",
        Billing::Unknown => "billing unknown",
    }
}

fn only_when(billing: Billing) -> &'static str {
    match billing {
        Billing::Metered => "run only when named, with the user's yes",
        _ => "run only when named",
    }
}

/// `low…xhigh` for a range, the words for one or two.
fn efforts(m: &ModelInfo) -> String {
    match m.efforts.as_slice() {
        [first, .., last] if m.efforts.len() > 2 => format!("{first}…{last}"),
        all => all.join(" "),
    }
}

/// What automatic routing would pick on this account for each profile, as the
/// tag each pick gets.
/// They follow the settings, not what is left now: a spent plan keeps its marks.
fn picks(status: &Status, cfg: &Config) -> BTreeMap<String, Vec<&'static str>> {
    let mut out: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    let status = &Status {
        quota: None,
        state: State::Available,
        ..status.clone()
    };
    let default = Action::Ask.default_profile();
    for (profile, tag) in [
        (Profile::Fast, "fast"),
        (Profile::Balanced, "balanced"),
        (Profile::Deep, "deep"),
    ] {
        let want = Want {
            requirements: Default::default(),
            action: Action::Ask,
            mode: Mode::ReadOnly,
            profile,
            provider: None,
            model: None,
            effort: None,
            main_provider: None,
            author: None,
            resume: false,
            paid: None,
            local: None,
            local_named: true,
            profile_named: true,
            task_bytes: 0,
            diff_bytes: Some(0),
        };
        let ids = [status.id.as_str()];
        let plan = routing::plan(
            &want,
            &ids,
            std::slice::from_ref(status),
            cfg,
            &Project::default(),
            &|_| false,
            None,
        );
        if let Some(choice) = plan.ok().and_then(|p| p.choices.into_iter().next()) {
            let tag = if profile == default { "default" } else { tag };
            out.entry(choice.model.id).or_default().push(tag);
        }
    }
    out
}

/// Rows in columns: model, efforts, then what marks it.
fn columns(rows: &[(String, String, Vec<String>)]) -> Vec<String> {
    let wide = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
    let effort = rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(0);
    rows.iter()
        .map(|(id, efforts, tags)| {
            let mut line = format!("  {id:<wide$}");
            if effort > 0 {
                line.push_str(&format!("  {efforts:<effort$}"));
            }
            format!("{line}  {}", tags.join(", "))
                .trim_end()
                .to_string()
        })
        .collect()
}

/// Each account's models, the view and all of them. Accounts whose view is the
/// same as an earlier one's say so instead of repeating it.
pub fn shelves(statuses: &[Status], cfg: &Config, now: i64) -> Vec<Shelf> {
    let mut out: Vec<Shelf> = Vec::new();
    for status in statuses.iter().filter(|s| s.installed()) {
        let mut shelf = shelf(status, cfg, now);
        let same = out.iter().find(|first| {
            first.groups == shelf.groups
                && first
                    .rows
                    .iter()
                    .map(|r| &r.0)
                    .eq(shelf.rows.iter().map(|r| &r.0))
        });
        if let Some(first) = same.filter(|_| !shelf.rows.is_empty()) {
            // Same models, but show any rows whose efforts differ.
            let previous: HashSet<_> = first.rows.iter().collect();
            shelf.lines = shelf
                .rows
                .iter()
                .zip(shelf.lines)
                .filter_map(|(row, line)| (!previous.contains(row)).then_some(line))
                .collect();
            let heading = if shelf.lines.is_empty() {
                format!("  same as {}", first.id)
            } else {
                format!("  same models as {}, but:", first.id)
            };
            shelf.lines.insert(0, heading);
        }
        out.push(shelf);
    }
    out
}

fn shelf(status: &Status, cfg: &Config, now: i64) -> Shelf {
    let picked = picks(status, cfg);
    let recent = |m: &ModelInfo| {
        m.last_verified_at
            .filter(|at| now - at <= RECENT)
            .map(|at| format!("used {} ago", ago(now - at)))
    };
    let tags = |m: &ModelInfo| {
        let mut tags: Vec<String> = picked
            .get(&m.id)
            .into_iter()
            .flatten()
            .map(|t| t.to_string())
            .collect();
        let bill = elsewhere(status, m);
        match m.execution_location {
            Some(Location::Remote) => tags.push("on your host".into()),
            _ if local(m) => tags.push("local".into()),
            _ => {}
        }
        match bill {
            Some(_) if local(m) => tags.push("only when named".into()),
            Some(b) => tags.push(format!("{}, only when named", billed(b))),
            None => {}
        }
        if status.provider == "agy" {
            let vendor = m.vendor.as_deref().unwrap_or("unknown");
            let pool = m.quota_group.as_deref().unwrap_or("unknown");
            tags.push(format!("{vendor}, AGY quota: {pool}"));
        }
        tags.extend(recent(m));
        tags
    };
    let label = |m: &ModelInfo| match &m.alias_version {
        Some(version) => format!("{} ({version})", m.id),
        None => m.id.clone(),
    };
    let all = columns(
        &status
            .models
            .iter()
            .map(|m| (label(m), efforts(m), tags(m)))
            .collect::<Vec<_>>(),
    );
    let mut shelf = Shelf {
        id: status.id.clone(),
        all,
        ..Shelf::default()
    };
    let count = |n: usize| format!("{n} model{}", if n == 1 { "" } else { "s" });
    // An account that cannot run unattended is one line.
    if status.auth == Auth::Required {
        shelf.lines = vec![format!("  login required: {}", count(status.models.len()))];
        return shelf;
    }
    if status.billing == Billing::Metered {
        let only = only_when(Billing::Metered);
        shelf.lines = vec![format!(
            "  API key, metered: {}, {only}",
            count(status.models.len())
        )];
        return shelf;
    }
    // So is each inner provider (Pi's `openai/…`) whose models are all paid for otherwise.
    let mut inner: Vec<(&str, Vec<&ModelInfo>)> = Vec::new();
    for m in &status.models {
        let key = m.id.rsplit_once('/').map_or("", |(p, _)| p);
        match inner.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(m),
            None => inner.push((key, vec![m])),
        }
    }
    let mut groups = Vec::new();
    let mut open: Vec<&ModelInfo> = Vec::new();
    for (key, list) in inner {
        // Models on the user's computers stay rows, marked.
        let bill = elsewhere(status, list[0]);
        let same = list
            .iter()
            .all(|m| elsewhere(status, m) == bill && !local(m));
        match bill.filter(|_| same) {
            Some(b) => {
                let name = if key.is_empty() {
                    status.id.as_str()
                } else {
                    key
                };
                groups.push(format!(
                    "  {name} ({}): {}, {}",
                    billed(b),
                    count(list.len()),
                    only_when(b)
                ));
            }
            _ => open.extend(list),
        }
    }
    let index: HashMap<_, _> = open
        .iter()
        .enumerate()
        .map(|(i, m)| (m.id.as_str(), i))
        .collect();
    let mut variants = vec![Vec::new(); open.len()];
    let mut shown = vec![true; open.len()];
    for (at, m) in open.iter().enumerate() {
        if status.provider != "agy"
            && !picked.contains_key(&m.id)
            && recent(m).is_none()
            && let Some((base, word)) = m.id.rsplit_once('-')
            && word.starts_with(|c: char| c.is_ascii_alphabetic())
            && !word.contains('/')
            && let Some(&parent) = index.get(base)
            && !base
                .rsplit_once('-')
                .is_some_and(|(root, _)| index.contains_key(root))
        {
            variants[parent].push(word);
            shown[at] = false;
        }
    }
    let mut rows = Vec::new();
    for (at, variants) in variants.into_iter().enumerate() {
        if !shown[at] {
            continue;
        }
        let mut marks = tags(open[at]);
        if !variants.is_empty() {
            marks.push(format!("+{}", variants.join(", ")));
        }
        rows.push((label(open[at]), efforts(open[at]), marks));
    }
    shelf.lines = columns(&rows);
    shelf.rows = rows
        .into_iter()
        .map(|(id, efforts, _)| (id, efforts))
        .collect();
    shelf.groups = groups.clone();
    shelf.lines.extend(groups);
    shelf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, efforts: &[&str]) -> ModelInfo {
        ModelInfo {
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            ..ModelInfo::named(id)
        }
    }

    fn account(id: &str, provider: &str, mut models: Vec<ModelInfo>) -> Status {
        current(&mut models);
        Status {
            provider: provider.into(),
            program: Some("/bin/true".into()),
            auth: Auth::Ok,
            billing: Billing::Subscription,
            models,
            ..Status::new(id, "openai")
        }
    }

    fn ids(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.split_whitespace().next().unwrap_or_default().to_string())
            .collect()
    }

    #[test]
    fn releases_are_numeric_and_only_compete_inside_the_same_lineup() {
        let kept = [
            "p/gpt-9.10-sol",
            "q/gpt-9.1-sol",
            "p/gpt-8-sol-mini",
            "p/gpt-9.2-luna",
            "p/gpt-4o",
            "opus",
            "claude-opus-9-10",
            "m-k3",
            "m-m2.5",
            "vllm/qwen4-32b",
            "vllm/qwen3-7b",
            "vllm/qwen3-32b-fp8",
            "o3",
            "123",
            "124",
            "alpha-20260112",
            "alpha-20261399",
            "alpha-2026-02-29",
            "alpha-2026-0112",
            "beta-20240229",
            "beta-2024-02-29",
            "openrouter/deepseek/deepseek-chat-v3.1",
            "chat-v4-1225",
            "chat-v4-0102",
            "other-v4.1024",
            "claude-opus-4-3[1m]",
            "claude-3-12.5",
        ];
        let obsolete = [
            "p/gpt-9.9-sol",
            "p/gpt-4o-2024-08-06",
            "claude-opus-9.2-20260101",
            "claude-opus-9-10-20260101",
            "vllm/qwen3-32b",
            "o1",
            "alpha-2025-12-30",
            "beta-20240228",
            "openrouter/deepseek/deepseek-chat-v3-0324",
            "other-v4.4",
            "claude-opus-4-1[1m]",
            "claude-3-1.25",
        ];
        for reverse in [false, true] {
            let mut models = kept
                .iter()
                .chain(&obsolete)
                .map(|id| model(id, &[]))
                .collect::<Vec<_>>();
            if reverse {
                models.reverse();
            }
            current(&mut models);
            if reverse {
                models.reverse();
            }
            assert_eq!(
                models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                kept
            );
            assert!(superseded("claude-opus-9-2", &models));
            assert!(!superseded("claude-opus-10", &models));
        }
    }

    #[test]
    fn a_different_route_cannot_retire_a_model() {
        let first = model("text-2", &[]);
        let mut models = vec![
            first,
            ModelInfo {
                billing: Some(Billing::Metered),
                ..model("text-3", &[])
            },
            ModelInfo {
                endpoint: Some("http://localhost:8000".into()),
                ..model("text-4", &[])
            },
            ModelInfo {
                vendor: Some("another".into()),
                ..model("text-5", &[])
            },
        ];
        current(&mut models);
        assert_eq!(models.len(), 4);
    }

    #[test]
    fn both_views_keep_only_current_releases_and_group_variants() {
        let models = vec![
            model("gpt-9.3-astra", &["low", "medium", "high", "xhigh"]),
            model("gpt-9.2-astra", &["low", "medium", "high", "xhigh"]),
            model("gpt-9.2-sol", &["low", "medium", "high", "xhigh"]),
            model("gpt-9.2-sol-healthcare", &[]),
            model("gpt-9.1-sol", &["low", "medium", "high", "xhigh"]),
            model("gpt-9.1-sol-healthcare", &[]),
            model("gpt-9-luna", &["low", "high"]),
            model("gpt-8.6-luna", &["low", "high"]),
            model("gpt-4o", &[]),
            model("gpt-4o-2024-08-06", &[]),
            model("gpt-4o-mini", &[]),
            model("haiku-4-5-20251001", &[]),
            model("opus", &[]),
        ];
        let cfg = Config::default();
        let shelf = shelf(&account("codex", "codex", models), &cfg, 0);
        assert_eq!(
            ids(&shelf.lines),
            [
                "gpt-9.3-astra",
                "gpt-9.2-sol",
                "gpt-9-luna",
                "gpt-4o",
                "haiku-4-5-20251001",
                "opus"
            ],
            "{shelf:#?}"
        );
        assert_eq!(shelf.hidden, 0);
        assert_eq!(shelf.all.len(), 8);
        let sol = &shelf.lines[1];
        assert!(
            sol.contains("low…xhigh") && sol.contains("+healthcare"),
            "{sol}"
        );
        assert!(shelf.lines[3].contains("+mini"), "{}", shelf.lines[3]);
        assert!(shelf.lines[2].contains("low high"), "{}", shelf.lines[2]);
        // Columns line up.
        let at = |l: &String| l.find("low").unwrap();
        assert_eq!(at(&shelf.lines[0]), at(&shelf.lines[2]));

        // Variants can precede their base, but never join a different provider.
        let models = [
            "first-a/sol-mini",
            "second/sol",
            "first-a/sol",
            "second/sol-max",
            "first-a/sol-tiny",
        ]
        .map(|id| model(id, &[]));
        let view = super::shelf(&account("pi", "pi", models.into()), &cfg, 0);
        assert_eq!(ids(&view.lines), ["first-a/sol", "second/sol"]);
        assert!(view.lines[0].ends_with("+mini, tiny"));
        assert!(view.lines[1].ends_with("+max"));
        assert_eq!(view.hidden, 0);
    }

    #[test]
    fn a_recent_run_does_not_restore_a_retired_model() {
        let mut old = model("gpt-9.1-sol", &[]);
        old.last_verified_at = Some(1_000_000 - 3 * 86_400);
        let mut gone = model("gpt-9-sol", &[]);
        gone.last_verified_at = Some(1_000_000 - 40 * 86_400);
        let models = vec![
            model("gpt-9.2-sol", &[]),
            old,
            gone,
            model("gpt-9-luna", &[]),
        ];
        // A spent plan keeps the marks of its settings.
        let mut spent = account("codex", "codex", models);
        spent.state = State::Exhausted;
        spent.quota = Some(crate::quota::Quota {
            windows: vec![crate::quota::Window {
                id: "weekly".into(),
                group: None,
                used_percent: 100.0,
                resets_at: Some(crate::now() + 86_400),
            }],
            overage: crate::quota::Overage::Disabled,
            observed_at: crate::now(),
            source: "test".into(),
            kept: false,
        });
        let shelf = shelf(&spent, &Config::default(), 1_000_000);
        assert_eq!(ids(&shelf.lines), ["gpt-9.2-sol", "gpt-9-luna"]);
        assert!(shelf.lines[0].ends_with("default"), "{}", shelf.lines[0]);
        assert!(shelf.lines[1].ends_with("fast"), "{}", shelf.lines[1]);
        assert_eq!(shelf.hidden, 0);
    }

    #[test]
    fn models_paid_otherwise_are_one_line_and_local_ones_are_marked() {
        let mut models: Vec<ModelInfo> = ["openai/gpt-9", "openai/gpt-9-mini", "openai/o3"]
            .into_iter()
            .map(|id| ModelInfo {
                billing: Some(Billing::Unknown),
                ..model(id, &[])
            })
            .collect();
        models.push(ModelInfo {
            billing: Some(Billing::Subscription),
            ..model("openai-codex/gpt-9.2-sol", &[])
        });
        models.push(ModelInfo {
            billing: Some(Billing::Local),
            execution_location: Some(Location::Local),
            ..model("vllm/qwen9", &[])
        });
        let shelf = shelf(&account("pi", "pi", models), &Config::default(), 0);
        let words = |l: &String| l.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(
            shelf.lines.iter().map(words).collect::<Vec<_>>(),
            [
                "openai-codex/gpt-9.2-sol",
                "vllm/qwen9 local, only when named",
                "openai (billing unknown): 3 models, run only when named"
            ]
        );
        assert_eq!(shelf.hidden, 0);
        assert!(shelf.all[0].ends_with("billing unknown, only when named"));
    }

    #[test]
    fn an_account_that_cannot_run_unattended_is_one_line_and_a_repeat_says_so() {
        let list = || vec![model("gpt-9.2-sol", &[]), model("gpt-9.1-sol", &[])];
        let mut out = account("codex-2", "codex", list());
        out.auth = Auth::Required;
        let mut metered = account("codex-key", "codex", list());
        metered.billing = Billing::Metered;
        let statuses = [
            account("codex", "codex", list()),
            account(
                "codex-3",
                "codex",
                vec![model("gpt-9.2-sol", &[]), model("gpt-8-sol", &[])],
            ),
            out,
            metered,
        ];
        let listed = shelves(&statuses, &Config::default(), 0);
        let lines: Vec<_> = listed.iter().map(|s| s.lines.join("\n")).collect();
        assert_eq!(lines[1], "  same as codex");
        let other = shelves(
            &[
                account(
                    "codex",
                    "codex",
                    vec![
                        model("gpt-9.2-sol", &["low", "high"]),
                        model("gpt-9-luna", &[]),
                    ],
                ),
                account(
                    "codex-3",
                    "codex",
                    vec![
                        model("gpt-9.2-sol", &["low", "medium", "max"]),
                        model("gpt-9-luna", &[]),
                    ],
                ),
            ],
            &Config::default(),
            0,
        );
        let words = |l: &String| l.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(
            other[1].lines.iter().map(words).collect::<Vec<_>>(),
            ["same models as codex, but:", "gpt-9.2-sol low…max default"]
        );
        assert_eq!(lines[2], "  login required: 1 model");
        assert_eq!(
            lines[3],
            "  API key, metered: 1 model, run only when named, with the user's yes"
        );
    }
}
