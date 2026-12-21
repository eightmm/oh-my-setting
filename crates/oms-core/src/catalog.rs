//! The models of each account as people read them: the newest of each family,
//! with older versions, dated snapshots and variants behind it. Only a view:
//! routing reads the whole catalog, so a hidden model still runs when named.
//! The rules read the shape of names, never a list of them.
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
    /// The view: the newest of each family in columns, one line for each group
    /// of models that runs only when named, and how many are behind them.
    pub lines: Vec<String>,
    /// Every model, a row each.
    pub all: Vec<String>,
    /// Models in `all` that `lines` neither shows nor counts in a one-line group.
    pub hidden: usize,
    /// The model and efforts of each row of `lines`, then its one-line groups:
    /// what two views are compared by, not the tags of one account.
    #[serde(skip)]
    rows: Vec<(String, String)>,
    #[serde(skip)]
    groups: Vec<String>,
}

/// What a name says once its date and version numbers are taken out.
struct Name {
    /// The name without version numbers and date; the inner provider stays.
    family: String,
    version: Vec<u32>,
    date: Option<String>,
    /// The name without its date.
    undated: String,
}

/// `5`, `6.2`, `k3`, `m2.5`; not `4o` or `qwen3`.
fn version(word: &str) -> Option<Vec<u32>> {
    let digit = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    let rest = word
        .strip_prefix(|c: char| c.is_ascii_lowercase())
        .filter(|r| digit(r))
        .unwrap_or(word);
    if !digit(rest) {
        return None;
    }
    rest.split('.').map(|n| n.parse().ok()).collect()
}

fn parse(id: &str) -> Name {
    let (inner, base) = id.rsplit_once('/').map_or(("", id), |(p, b)| (p, b));
    let words: Vec<&str> = base.split('-').collect();
    let digits = |s: Option<&&str>, n: usize| {
        s.is_some_and(|s| s.len() == n && s.bytes().all(|b| b.is_ascii_digit()))
    };
    let (mut family, mut version_of, mut date, mut kept) = (vec![], vec![], None, vec![]);
    let mut at = 0;
    while at < words.len() {
        let word = words[at];
        let year = word.starts_with("20");
        if year && digits(Some(&word), 8) {
            date = Some(word.to_string());
            at += 1;
            continue;
        }
        if year
            && digits(Some(&word), 4)
            && digits(words.get(at + 1), 2)
            && digits(words.get(at + 2), 2)
        {
            date = Some(words[at..at + 3].concat());
            at += 3;
            continue;
        }
        kept.push(word);
        match version(word) {
            Some(v) => version_of.extend(v),
            None => family.push(word),
        }
        at += 1;
    }
    let with = |text: String| match inner {
        "" => text,
        _ => format!("{inner}/{text}"),
    };
    // A name of numbers alone is a family of its own.
    let family = match family.is_empty() {
        true => kept.join("-"),
        false => family.join("-"),
    };
    Name {
        family: with(family),
        version: version_of,
        date,
        undated: with(kept.join("-")),
    }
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
fn elsewhere(status: &Status, m: &ModelInfo) -> Option<Billing> {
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
        let behind = shelf.hidden;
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
        if behind > 0 {
            shelf.lines.push(format!("  +{behind} older hidden"));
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
    let all = columns(
        &status
            .models
            .iter()
            .map(|m| (m.id.clone(), efforts(m), tags(m)))
            .collect::<Vec<_>>(),
    );
    let mut shelf = Shelf {
        id: status.id.clone(),
        all,
        ..Shelf::default()
    };
    let count = status.models.len();
    // An account that cannot run unattended is one line.
    if status.auth == Auth::Required {
        shelf.lines = vec![format!("  login required: {count} models")];
        return shelf;
    }
    if status.billing == Billing::Metered {
        let only = only_when(Billing::Metered);
        shelf.lines = vec![format!("  API key, metered: {count} models, {only}")];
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
                    "  {name} ({}): {} models, {}",
                    billed(b),
                    list.len(),
                    only_when(b)
                ));
            }
            _ => open.extend(list),
        }
    }
    let names: Vec<Name> = open.iter().map(|m| parse(&m.id)).collect();
    // Index the first undated row of each name, including its inner provider.
    let mut undated = HashMap::new();
    for (at, n) in names.iter().enumerate() {
        if n.date.is_none() {
            undated.entry(n.undated.as_str()).or_insert(at);
        }
    }
    let mut variants = vec![Vec::new(); open.len()];
    let mut shown = vec![false; open.len()];
    let mut newest = BTreeMap::new();
    for (at, n) in names.iter().enumerate() {
        shown[at] = status.provider == "agy"
            || picked.contains_key(&open[at].id)
            || recent(open[at]).is_some();
        if !shown[at] {
            // A variant belongs to its base even if that row is itself hidden.
            if let Some((base, word)) = n.undated.rsplit_once('-')
                && !word.contains('/')
                && version(word).is_none()
                && let Some(&parent) = undated.get(base)
            {
                variants[parent].push(word);
                continue;
            }
            if n.date.is_some() && undated.contains_key(n.undated.as_str()) {
                continue;
            }
        }
        // The newest of each family; ties go to the later date.
        let entry = newest.entry(n.family.as_str()).or_insert(at);
        let best = &names[*entry];
        if (&n.version, &n.date) > (&best.version, &best.date) {
            *entry = at;
        }
    }
    for at in newest.into_values() {
        shown[at] = true;
    }
    let mut rows = Vec::new();
    let mut hidden = open.len();
    for (at, variants) in variants.into_iter().enumerate() {
        if !shown[at] {
            continue;
        }
        hidden -= 1 + variants.len();
        let mut marks = tags(open[at]);
        if !variants.is_empty() {
            marks.push(format!("+{}", variants.join(", ")));
        }
        rows.push((open[at].id.clone(), efforts(open[at]), marks));
    }
    shelf.lines = columns(&rows);
    shelf.rows = rows
        .into_iter()
        .map(|(id, efforts, _)| (id, efforts))
        .collect();
    shelf.groups = groups.clone();
    shelf.lines.extend(groups);
    shelf.hidden = hidden;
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

    fn account(id: &str, provider: &str, models: Vec<ModelInfo>) -> Status {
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
    fn a_name_is_its_family_its_version_and_its_date() {
        for (id, family, version, date) in [
            ("gpt-9.2-sol", "gpt-sol", vec![9, 2], None),
            (
                "claude-haiku-4-5-20251001",
                "claude-haiku",
                vec![4, 5],
                Some("20251001"),
            ),
            ("gpt-4o-2024-08-06", "gpt-4o", vec![], Some("20240806")),
            ("minimax-m2.5", "minimax", vec![2, 5], None),
            ("qwen3-coder-next", "qwen3-coder-next", vec![], None),
            ("openai/o3", "openai/o3", vec![3], None),
            ("vllm/qwen4", "vllm/qwen4", vec![], None),
        ] {
            let n = parse(id);
            assert_eq!(
                (n.family.as_str(), n.version, n.date.as_deref()),
                (family, version, date),
                "{id}"
            );
        }
    }

    #[test]
    fn the_view_keeps_the_newest_of_each_family_and_counts_the_rest() {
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
        // Older astra, sol and luna, the old sol's variant and the snapshot.
        assert_eq!(shelf.hidden, 5);
        assert_eq!(shelf.all.len(), 13);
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
    fn the_routing_pick_and_recent_runs_stay_in_view() {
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
        assert_eq!(
            ids(&shelf.lines),
            ["gpt-9.2-sol", "gpt-9.1-sol", "gpt-9-luna"]
        );
        assert!(shelf.lines[0].ends_with("default"), "{}", shelf.lines[0]);
        assert!(
            shelf.lines[1].ends_with("used 3d ago"),
            "{}",
            shelf.lines[1]
        );
        assert!(shelf.lines[2].ends_with("fast"), "{}", shelf.lines[2]);
        assert_eq!(shelf.hidden, 1);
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
        assert_eq!(lines[1], "  same as codex\n  +1 older hidden");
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
        assert_eq!(lines[2], "  login required: 2 models");
        assert_eq!(
            lines[3],
            "  API key, metered: 2 models, run only when named, with the user's yes"
        );
    }
}
