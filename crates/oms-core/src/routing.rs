//! Picks provider, model and effort with a few explainable rules. Explicit
//! requests are honoured or refused, never silently replaced.
use crate::{
    billing,
    config::{Config, OnExhausted, Project},
    provider::{Auth, Billing, Capability, ModelInfo, Status, Support, vendor},
    types::{
        Action, Attempt, Failure, FailureKind, Mode, Preference, Profile, Requirements, Result,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct Want<'a> {
    pub requirements: Requirements,
    pub action: Action,
    pub mode: Mode,
    pub profile: Profile,
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub main_provider: Option<&'a str>,
    /// Who made the result a verify checks.
    pub author: Option<Author<'a>>,
    /// The run continues an earlier session.
    pub resume: bool,
    pub brief_config: Option<&'a str>,
    /// The account the user agreed to pay for.
    pub paid: Option<&'a str>,
    /// The login whose models on computers of the user's this request may go to
    /// although nobody named them; None when `[local] auto` is off.
    pub local: Option<&'a str>,
    /// Naming `local` reaches that login, not another account the session switched to.
    pub local_named: bool,
    /// The caller chose a model profile rather than accepting the action default.
    pub profile_named: bool,
    /// Bytes of the task, and of the diff a review carries; None when not known.
    pub task_bytes: usize,
    pub diff_bytes: Option<usize>,
}

/// The account, model and vendor of a result under check.
#[derive(Clone, Copy, Debug)]
pub struct Author<'a> {
    pub failed_check: bool,
    pub login: &'a str,
    pub model: Option<&'a str>,
    pub served: Option<&'a str>,
    pub vendor: Option<&'static str>,
}

impl Want<'_> {
    /// Only a deliberate, bounded read-only request can try an untested model.
    pub(crate) fn trial(&self) -> bool {
        self.profile == Profile::Fast
            && self.action == Action::Ask
            && self.mode == Mode::ReadOnly
            && self.task_bytes <= 4096
            && matches!(
                self.requirements.preference,
                Some(Preference::PreferLocal | Preference::LocalOnly)
            )
    }

    /// A provider may report an alias. Neither the requested route nor its
    /// reported identity is independent, even across accounts. Generic names
    /// do not identify a model across logins; check the served result later.
    fn made_by(&self, login: &str, model: &str) -> bool {
        let Some(a) = self.author else {
            return false;
        };
        let id = crate::served::normalize(model);
        if a.login != login && matches!(id.as_str(), "auto" | "default" | "unknown" | "") {
            return false;
        }
        [a.model, a.served]
            .into_iter()
            .flatten()
            .any(|m| crate::served::normalize(m) == id)
    }

    /// Consent belongs to a login that was named; OMS never picks a paid one.
    fn agreed(&self) -> Option<&str> {
        self.paid.filter(|_| self.provider.is_some())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Choice {
    pub provider: String,
    pub model: ModelInfo,
    #[serde(skip)]
    evidence_rank: Option<(bool, u8)>,
    #[serde(skip)]
    trial: bool,
    pub effort: Option<String>,
    pub reasons: Vec<String>,
}

const TRIAL_SECS: u64 = 60;

impl Choice {
    pub(crate) fn timeout_secs(&self, limit: u64) -> u64 {
        if self.trial {
            limit.min(TRIAL_SECS)
        } else {
            limit
        }
    }

    /// Bind an explicit request to the login, model and effort from a preview.
    pub fn identity(&self, s: &Status) -> String {
        let m = &self.model;
        crate::cache::name(
            "route",
            &[
                &s.provider,
                &s.id,
                s.account.as_deref().unwrap_or_default(),
                &m.id,
                m.alias_version.as_deref().unwrap_or_default(),
                &format!("{:?}", m.billing.unwrap_or(s.billing)),
                m.local_config().as_deref().unwrap_or_default(),
                self.effort.as_deref().unwrap_or_default(),
            ],
        )
    }

    /// Actual tie-breaking and dry-run costs must read the same evidence.
    pub(crate) fn route_key(&self) -> crate::usage::RouteKey {
        let local = self.model.local_config();
        // The ledger names the release that served; an alias says it in its label.
        let id = &self.model.id;
        let release = self.model.alias_version.as_ref();
        let release = release.map(|v| format!("claude-{id}-{v}"));
        (
            self.provider.clone(),
            crate::served::outcome_key(release.as_deref().unwrap_or(id)),
            local,
        )
    }

    /// The slots belong to this exact route. Reuse admission, not ranking:
    /// one login can mix local, subscription and paid models.
    pub(crate) fn recheck<'a>(
        &'a self,
        mut want: Want<'a>,
        before: &Status,
        after: &Status,
        cfg: &Config,
        project: &Project,
        fallback: bool,
    ) -> Result<()> {
        let automatic = want.model.is_none();
        want.model = Some(&self.model.id);
        let fresh = candidate(&want, after, cfg, project, fallback)?;
        if automatic && fresh.model.behind_origin {
            return Err(Failure::new(
                FailureKind::UnsupportedModel,
                "newer release on the original provider; name this model explicitly",
            ));
        }
        // Who pays, or which account does.
        let billing = before.account != after.account
            || before.billing != after.billing
            || self.model.billing != fresh.model.billing;
        let changed = if billing {
            "billing"
        } else if before.program != after.program || before.provider != after.provider {
            "CLI"
        } else if self.model.endpoint != fresh.model.endpoint
            || self.model.execution_location != fresh.model.execution_location
        {
            "endpoint or location"
        } else if self.model.alias_version != fresh.model.alias_version
            || self.model.quota_group != fresh.model.quota_group
            || self.effort != fresh.effort
            || self.model.local_config() != fresh.model.local_config()
        {
            "version, limits or effort"
        } else {
            return Ok(());
        };
        let kind = if billing {
            FailureKind::BillingBlocked
        } else {
            FailureKind::InvalidRequest
        };
        Err(Failure::new(
            kind,
            format!(
                "{} {}: its {changed} changed while waiting; check its route again",
                self.provider, self.model.id
            ),
        ))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    /// First entry runs; the rest are fallbacks in order.
    pub choices: Vec<Choice>,
    /// Equally ranked subscription choices at the front, before checking live slots.
    #[serde(skip)]
    pub(crate) peers: usize,
    /// Ends of the nested headroom, service and speed ties within `peers`.
    #[serde(skip)]
    pub(crate) parallel: [usize; 3],
    pub excluded: Vec<Excluded>,
    /// Looked at but neither run nor refused for this request: logins outside
    /// `order`, and choices past `max_fallbacks`. Kept out of the run's notes.
    #[serde(skip)]
    pub others: Vec<Excluded>,
    /// Advisory only. Never a fallback or a reason to dispatch.
    #[serde(skip)]
    pub(crate) local_option: Option<Choice>,
}

impl Plan {
    /// Every login looked at, with choice `at` the one that runs; the choices
    /// before it were tried, and `tried` says how each failed.
    pub fn candidates(&self, at: usize, tried: &[Attempt]) -> Vec<Candidate> {
        let chosen = self.choices.iter().enumerate().map(|(i, c)| {
            let failed = tried.iter().rev().find(|a| {
                a.provider == c.provider && a.model.as_ref().is_none_or(|id| id == &c.model.id)
            });
            let (outcome, reasons, kind) = match i.cmp(&at) {
                std::cmp::Ordering::Less => (
                    Outcome::Tried,
                    // A worker's error can quote anything; it is kept short and scrubbed.
                    vec![failed.map_or("not run".into(), |a| {
                        let text = crate::scrub::redact(&a.error.message);
                        crate::scrub::head(&text, 160).to_string()
                    })],
                    failed.map(|a| a.error.kind),
                ),
                std::cmp::Ordering::Equal => (Outcome::Chosen, c.reasons.clone(), None),
                std::cmp::Ordering::Greater => (Outcome::Fallback, c.reasons.clone(), None),
            };
            Candidate {
                provider: c.provider.clone(),
                outcome,
                model: Some(c.model.id.clone()),
                effort: c.effort.clone(),
                kind,
                reasons,
            }
        });
        let skipped = self.excluded.iter().chain(&self.others).map(|e| Candidate {
            provider: e.provider.clone(),
            outcome: Outcome::Skipped,
            model: None,
            effort: None,
            kind: Some(e.reason.kind),
            reasons: vec![e.reason.message.clone()],
        });
        chosen.chain(skipped).collect()
    }

    /// The plan as a dry run answers it.
    pub fn json(&self) -> Value {
        let mut all = json!(self);
        all["candidates"] = json!(self.candidates(0, &[]));
        all
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Chosen,
    /// Next in line should the chosen one fail.
    Fallback,
    /// Ran before the chosen one and failed.
    Tried,
    Skipped,
}

/// One login routing looked at for a run, and why it runs, waits or does not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub provider: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Why it was skipped or failed, as a kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FailureKind>,
    pub reasons: Vec<String>,
}

impl Candidate {
    pub fn line(&self) -> String {
        let outcome = json!(self.outcome);
        let model = self.model.as_deref().map(|m| {
            let effort = self.effort.as_deref().unwrap_or("default");
            format!(" {m} effort={effort}")
        });
        let reasons = self.reasons.join("; ");
        format!(
            "{}{} {}: {reasons}",
            self.provider,
            model.unwrap_or_default(),
            outcome.as_str().unwrap_or_default()
        )
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Excluded {
    pub provider: String,
    pub reason: Failure,
}

/// Looks at `ids` in this order. `history` is used only where it can change the order.
pub(crate) fn plan(
    want: &Want<'_>,
    ids: &[&str],
    statuses: &[Status],
    cfg: &Config,
    project: &Project,
    shaky: &dyn Fn(&str) -> bool,
    history: Option<&crate::usage::Recent>,
) -> Result<Plan> {
    let pref = want.requirements.preferred(cfg);
    let main = want.main_provider.and_then(vendor);
    let mut excluded = Vec::new();
    let mut ranked = Vec::new();
    let mut spent = None;
    for (order, &id) in ids.iter().enumerate() {
        let status = statuses
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| Failure::invalid(format!("unknown provider `{id}`")))?;
        match candidate(want, status, cfg, project, order > 0) {
            Ok(mut choice) => {
                let theirs =
                    choice
                        .model
                        .vendor
                        .as_deref()
                        .or_else(|| match status.provider.as_str() {
                            "claude" | "codex" => vendor(&status.vendor),
                            _ => None,
                        });

                // An independent view is worth more from another vendor, most of all
                // than the author's.
                let same = matches!(want.action, Action::Ask | Action::Review | Action::Verify)
                    && main.is_some()
                    && main == theirs;
                let author = want
                    .author
                    .and_then(|a| a.vendor)
                    .is_some_and(|v| theirs == Some(v));
                let now = crate::now();
                let group = choice.model.quota_group.as_deref();
                let window = status.quota.as_ref().and_then(|q| q.fullest(group, now));
                let used = window.map_or(0.0, |w| w.used_percent);
                // Where quality matters most, only a nearly spent plan counts.
                let easy = want.profile != Profile::Deep;
                let low = used >= 90.0;
                let tight = u8::from(low) + u8::from(low || easy && used >= 70.0);
                // A short window resetting does not replenish the weekly one.
                let expiring = easy
                    && window.is_some()
                    && status.quota.as_ref().is_some_and(|q| {
                        reliable(q, group, now)
                            && q.active(group, now).all(|w| {
                                (0.0..=50.0).contains(&w.used_percent)
                                    && w.cause().is_none()
                                    && w.resets_at
                                        .is_some_and(|t| t > now && t <= now.saturating_add(3600))
                            })
                    });
                if let Some(w) = window {
                    let reset = w.resets_at.map_or(String::new(), |t| {
                        format!(", resets in {}", billing::span(t - now))
                    });
                    let left = billing::left(used);
                    choice
                        .reasons
                        .push(format!("subscription with {left} of {} left{reset}", w.id));
                }
                let shaky = shaky(id);
                for (flag, text) in [
                    (shaky, "failed recently, so it ranks last"),
                    (
                        author,
                        "same vendor as the result's author, so it ranks lower",
                    ),
                    (same, "same vendor as the main model (lower base priority)"),
                    (
                        tight > 0,
                        "little of its plan is left (lower base priority)",
                    ),
                    (expiring, "what is left expires soon (higher base priority)"),
                ] {
                    if flag && want.provider.is_none() {
                        choice.reasons.push(text.into());
                    }
                }
                ranked.push(((shaky, 1, author, same, tight, !expiring), order, choice));
            }
            Err(reason) => {
                if reason.kind == FailureKind::QuotaExhausted && spent.is_none() {
                    spent = Some((order, reason.clone()));
                }
                excluded.push(Excluded {
                    provider: id.into(),
                    reason,
                });
            }
        }
    }
    let mut aside = None;
    let mut named = Vec::new();
    let local_login = want.local.filter(|_| want.provider.is_none());
    if let Some(status) = local_login.and_then(|id| statuses.iter().find(|s| s.id == id))
        // Its subscription models leave room for its local ones, unless one was named.
        && !ranked
            .iter()
            .any(|(_, _, c)| c.provider == status.id && (want.model.is_some() || is_local(want, c)))
        && status
            .models
            .iter()
            .any(|m| m.billing == Some(Billing::Local))
    {
        let prefer = matches!(pref, Preference::PreferLocal | Preference::LocalOnly);
        let automatic = lane(want)
            .map_err(|why| {
                Failure::new(
                    FailureKind::PermissionDenied,
                    format!("local models: {why}"),
                )
            })
            .and_then(|lane| local(want, status, cfg, project, lane));
        if automatic.is_err() && want.local_named && !want.resume && want.diff_bytes.is_some() {
            named = local(want, status, cfg, project, NAMED).unwrap_or_default();
        }
        match automatic {
            Ok(options) => {
                for mut choice in options {
                    let first = prefer || want.profile == Profile::Fast;
                    let shaky = shaky(&status.id);
                    let reason = if shaky {
                        "failed recently, so it ranks last"
                    } else if prefer {
                        "local preference"
                    } else if first {
                        "ranks first for fast work"
                    } else {
                        "fallback if plans run out or fail"
                    };
                    choice.reasons.push(reason.into());
                    let tier = if first { 0 } else { 2 };
                    ranked.push(((shaky, tier, false, false, 0, true), ids.len(), choice));
                }
            }
            Err(reason) => {
                aside = Some(Excluded {
                    provider: status.id.clone(),
                    reason,
                });
            }
        }
    }
    ranked.sort_by_key(|(rank, _, _)| *rank);
    let history = history.filter(|_| {
        cfg.routing.history
            && ranked.len() > 1
            && want.provider.is_none()
            && want.model.is_none()
            && !want.resume
    });
    let kind = want.requirements.task_kind.as_deref();
    if let Some(recent) = history.filter(|_| kind.is_some() || pref == Preference::QualityFirst) {
        let data = recent.evidence();
        // Never score a new route as a failure, or compare per-category evidence
        // with broader history. Keep a recent outage and author diversity ahead.
        let sample = |c: &Choice| data.get(&c.route_key());
        let comparable = |c: &Choice| {
            let s = sample(c)?;
            if kind.is_some() && s.scope == crate::usage::Scope::ActionMode {
                return None;
            }
            Some((s, s.adopted.routing_band()?))
        };
        for (_, _, c) in &mut ranked {
            let Some((s, band)) = comparable(c) else {
                continue;
            };
            c.evidence_rank = Some((s.verified.of >= 8 && s.verified.band() == 2, band));
            c.reasons.push(format!(
                "28d {}: {}/{} accepted, {} partial, {}/{} checks passed, median {}",
                if s.scope == crate::usage::Scope::Related {
                    "related tasks"
                } else {
                    kind.unwrap_or("action/mode")
                },
                s.adopted.yes,
                s.adopted.of,
                s.partial,
                s.verified.yes,
                s.verified.of,
                s.median_secs
                    .map_or_else(|| "unknown".into(), |v| format!("{v}s"))
            ));
        }
        sort_observed(&mut ranked, |(rank, _, c)| {
            c.evidence_rank.map(|quality| {
                (
                    rank.0,
                    rank.2,
                    if pref == Preference::PreferLocal {
                        rank.1
                    } else {
                        0
                    },
                    quality,
                )
            })
        });
    } else if let Some(recent) = history {
        for tied in ranked
            .chunk_by_mut(|a, b| a.0 == b.0)
            .filter(|t| t.len() > 1)
        {
            let score = |c: &Choice| Some(&recent.evidence().get(&c.route_key())?.adopted);
            for (_, _, c) in tied.iter_mut() {
                let Some(s) = score(c) else { continue };
                let Some(band) = s.routing_band() else {
                    continue;
                };
                c.evidence_rank = Some((false, band));
                c.reasons.push(format!(
                    "tie-break: {}/{} accepted for this action and mode in 28 days",
                    s.yes, s.of
                ));
            }
            sort_observed(tied, |(_, _, c)| c.evidence_rank);
        }
    }
    // `stop` forbids moving past a spent provider, not having one further down.
    if let (OnExhausted::Stop, Some((at, reason))) = (cfg.billing.on_quota_exhausted, spent)
        && ranked.iter().all(|(_, order, _)| at < *order)
    {
        return Err(reason);
    }
    // Ranking can turn the first choice into a fallback, so this comes last.
    let mut choices: Vec<Choice> = Vec::new();
    let mut first_rank = None;
    let mut peers = 0;
    for (rank, _, choice) in ranked {
        let status = statuses.iter().find(|s| s.id == choice.provider);
        let fallback = !choices.is_empty();
        let status = status.expect("ranked above");
        match billing::admit(cfg, status, &choice.model, fallback, want.agreed()) {
            Ok(()) => {
                // The best band is no lead over a route that few results judge yet.
                let priority = (rank, choice.evidence_rank.filter(|r| *r != (false, 0)));
                if want.provider.is_none()
                    && !want.resume
                    && want.model.is_none()
                    && choice.model.endpoint.is_none()
                    && choice.model.billing.unwrap_or(status.billing) == Billing::Subscription
                    && peers == choices.len()
                    && *first_rank.get_or_insert(priority) == priority
                {
                    peers += 1;
                }
                choices.push(choice);
            }
            Err(reason) => excluded.push(Excluded {
                provider: choice.provider,
                reason,
            }),
        }
    }
    if choices.is_empty() {
        let local_only = pref == Preference::LocalOnly && excluded.is_empty();
        // One candidate: its own reason is the answer. Several: list them.
        let mut refusal = match excluded.as_slice() {
            _ if local_only => aside.take().map(|s| s.reason).unwrap_or_else(|| {
                Failure::new(
                    FailureKind::PermissionDenied,
                    "local-only: no eligible models on your computers",
                )
            }),
            [only] if only.reason.kind == FailureKind::QuotaExhausted => Failure::new(
                only.reason.kind,
                format!(
                    "{}. It was asked for by name, so nothing else was tried; leave the provider \
                     out to let OMS use another subscription",
                    only.reason.message
                ),
            ),
            [only] => Failure {
                // Nobody asked for this login, so nobody is asked to pay for it.
                paid: only.reason.paid.clone().filter(|_| want.provider.is_some()),
                ..only.reason.clone()
            },
            [] => Failure::invalid("no provider is configured in `order`"),
            many => Failure::new(
                spent_or_first(many),
                many.iter()
                    .map(|e| format!("{} ({})", e.provider, e.reason))
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
        };
        // Who gave up here would not learn of a model that only waits to be named.
        if let Some(out) = aside {
            refusal.message += &format!("; {}: {}", out.provider, out.reason.message);
        }
        if let Some(c) = named.iter().find(|c| c.model.on_this_host()) {
            refusal.message += &format!(
                ". It can go to provider `{}` with model `{}` if both are named",
                c.provider, c.model.id
            );
        }
        return Err(refusal);
    }
    // A zero fallback limit still allows picking the best first attempt. Keep
    // independent review, explicit choices, quality bands and deep work intact.
    let mut parallel = [peers; 3];
    if peers > 1 && want.profile != Profile::Deep {
        let quick = history.map_or(peers, |recent| {
            slow_last(&mut choices[..peers], recent.evidence(), kind)
        });
        let main = want
            .main_provider
            .filter(|_| want.action == Action::Delegate && pref != Preference::QualityFirst);
        let [room, service] = prefer_headroom(&mut choices[..quick], statuses, main);
        parallel = [room, service, quick];
    }
    let keep = 1 + cfg.limits.max_fallbacks;
    let mut cut = choices.split_off(keep.min(choices.len()));
    // A local last resort appended below must still take its server/group slots.
    let peers = peers.min(choices.len());
    if cfg.limits.max_fallbacks > 0 {
        // A soft local preference must not crowd out every eligible plan.
        // Reserve the last fallback, without increasing the configured limit.
        if choices.iter().all(|c| is_local(want, c))
            && let Some(plan) = cut.iter_mut().find(|c| !is_local(want, c))
        {
            std::mem::swap(&mut choices[keep - 1], plan);
        } else if !choices.iter().any(|c| is_local(want, c))
            && let Some(at) = cut.iter().position(|c| is_local(want, c))
        {
            // Preserve the existing no-plan-cost last resort.
            choices.push(cut.remove(at));
        }
    }
    let others = cut.into_iter().map(|c| Excluded {
        reason: Failure::new(
            FailureKind::LimitReached,
            format!(
                "{} comes after the {} fallbacks that max_fallbacks allows",
                c.provider,
                keep - 1
            ),
        ),
        provider: c.provider,
    });
    Ok(Plan {
        peers,
        parallel: parallel.map(|end| end.min(peers)),
        choices,
        excluded,
        others: others.chain(aside).collect(),
        local_option: named.into_iter().next(),
    })
}

/// Stable insertion over the small ordered candidate list. An unscored entry
/// keeps its original slot, not an invented zero or an advantage over a failure.
fn sort_observed<T, K: Ord>(rows: &mut [T], key: impl Fn(&T) -> Option<K>) {
    for i in 1..rows.len() {
        let Some(rank) = key(&rows[i]) else { continue };
        let mut at = i;
        for j in (0..i).rev() {
            let Some(prev) = key(&rows[j]) else { continue };
            if prev <= rank {
                break;
            }
            rows.swap(j, at);
            at = j;
        }
    }
}

/// A kept reading can still restrict admission, but cannot earn extra traffic.
fn reliable(quota: &crate::quota::Quota, group: Option<&str>, now: i64) -> bool {
    !quota.kept
        && (0..=billing::FRESH).contains(&now.saturating_sub(quota.observed_at))
        && (group.is_some() || quota.windows.iter().all(|w| w.group.is_none()))
}

/// Break a material tie only inside the admitted subscription peer set.
fn prefer_headroom(peers: &mut [Choice], statuses: &[Status], main: Option<&str>) -> [usize; 2] {
    if peers.len() < 2 {
        return [peers.len(); 2];
    }
    let now = crate::now();
    let login = |c: &Choice| statuses.iter().find(|s| s.id == c.provider);
    let room = |c: &Choice| {
        let quota = login(c)?.quota.as_ref()?;
        let group = c.model.quota_group.as_deref();
        if !reliable(quota, group, now) {
            return None;
        }
        let used = quota.fullest(group, now)?.used_percent;
        let mut last = Some(0);
        for w in quota.active(group, now) {
            if w.cause().is_some() || !(0.0..=100.0).contains(&w.used_percent) {
                return None;
            }
            last = last.zip(w.resets_at).map(|(a, b)| a.max(b));
        }
        Some((used, last.map(|t| t.saturating_sub(now))))
    };
    // Service affinity is not proof of a shared account. Only promote a
    // different CLI with measured room, never an unknown or retained reading.
    let mut peers = peers;
    if let Some(service) = main.and_then(Project::pi_plan_service) {
        let other = |c: &Choice| {
            login(c).is_some_and(|s| s.provider != service && s.provider != "pi")
                && room(c).is_some_and(|(used, _)| used < 70.0)
        };
        if peers
            .iter()
            .any(|c| login(c).is_some_and(|s| s.provider == service))
            && peers.iter().any(other)
        {
            peers.sort_by_key(|c| !other(c));
            let n = peers.partition_point(other);
            peers = &mut peers[..n];
            // The reset/headroom tie-break below can still change the leader.
            for c in peers.iter_mut() {
                c.reasons.push(format!(
                    "spare the main model's {service} service among equal plans"
                ));
            }
        }
    }
    let mut ties = [peers.len(); 2];
    let used = |c: &Choice| room(c).map(|r| r.0);
    let Some((first, reset)) = room(&peers[0]) else {
        return ties;
    };
    let Some(best) = peers[1..]
        .iter()
        .try_fold(first, |best, c| Some(best.min(used(c)?)))
    else {
        return ties;
    };
    const GAP: f64 = 20.0;
    // Converting remaining fractions to percentages can lose a few ulps.
    // Allow roundoff at the scale of 100%, only for this tie-break.
    let roomier = |n: f64| first - n >= GAP - 100.0 * f64::EPSILON;
    if roomier(best) {
        let previous = peers[0].provider.clone();
        // Stable partition, not a pairwise tolerance comparator (not transitive).
        peers.sort_by_key(|c| !used(c).is_some_and(roomier));
        ties[0] = peers.partition_point(|c| used(c).is_some_and(roomier));
        peers[0].reasons.push(format!(
            "quota: at least {GAP} percentage points more remaining than {previous} among equal plans"
        ));
    } else if let Some(reset) = reset {
        // A five-hour refresh alone says nothing about a weekly cap. Compare
        // the last applicable resets, without estimating a per-task debit.
        let sooner = |c: &Choice| {
            matches!(room(c), Some((n, Some(t))) if n < 70.0 && n - first < GAP
                && t <= 2 * 86_400 && t <= reset / 2)
        };
        if peers.iter().any(sooner) {
            peers.sort_by_key(|c| !sooner(c));
            ties[0] = peers.partition_point(sooner);
            peers[0].reasons.push(
                "quota: all applicable windows reset within two days and at least twice as soon"
                    .into(),
            );
        }
    }
    ties
}

type Seen = std::collections::HashMap<crate::usage::RouteKey, crate::usage::Evidence>;

/// Puts a peer that usually takes at least twice as long as the fastest one behind the
/// rest, and says how many are not. The ledger mixes tasks of every size, so a smaller
/// gap says nothing, and a route with few successes is not called slow.
fn slow_last(peers: &mut [Choice], seen: &Seen, kind: Option<&str>) -> usize {
    let secs = |c: &Choice| {
        let e = seen.get(&c.route_key())?;
        if kind.is_some() && !e.exact {
            return None;
        }
        e.usual_secs
    };
    let Some(fastest) = peers.iter().filter_map(secs).min() else {
        return peers.len();
    };
    let slow = |c: &Choice| secs(c).filter(|s| *s >= 2 * fastest.max(1));
    peers.sort_by_key(|c| slow(c).is_some());
    let quick = peers.partition_point(|c| slow(c).is_none());
    let scope = kind.unwrap_or("this action and mode");
    for c in &mut peers[quick..] {
        let s = secs(c).unwrap_or_default();
        c.reasons.push(format!(
            "speed: usually {s}s for {scope} in 28 days, against {fastest}s \
             for the fastest equal plan"
        ));
    }
    quick
}

fn is_local(want: &Want<'_>, c: &Choice) -> bool {
    want.local == Some(c.provider.as_str()) && c.model.billing == Some(Billing::Local)
}

/// Bytes of a review's diff from which it is no light work.
const LIGHT_DIFF: usize = 20_000;

/// A larger or more consequential request needs matching observations, not a
/// special preference. An unknown review size still cannot be budgeted.
fn lane(want: &Want<'_>) -> std::result::Result<&'static str, &'static str> {
    let fast = want.profile == Profile::Fast;
    if want.resume {
        return Err("a follow-up stays with its session");
    }
    let bytes = want.diff_bytes.ok_or("the size of the diff is not known")?;
    if (want.profile_named && want.profile == Profile::Deep)
        || want.action == Action::Verify
        || want.mode == Mode::Write
        || (!fast && want.action == Action::Delegate)
        || (want.action == Action::Review && bytes >= LIGHT_DIFF)
    {
        return Ok("matched experience");
    }
    Ok(match want.action {
        Action::Review => "a small review",
        Action::Ask if want.mode == Mode::ReadOnly => "a read-only question",
        _ => "fast work",
    })
}

/// Not a lane but the user's or the model's own choice, which needs no experience.
const NAMED: &str = "explicit selection";

fn recent_observation(at: Option<i64>, now: i64) -> bool {
    at.is_some_and(|t| (0..=28 * 86_400).contains(&now.saturating_sub(t)))
}

/// A named preview can be valid even when a local model lacks experience
/// for automatic selection. Keep that distinction visible on the same row.
pub(crate) fn automatic_exclusion(want: &Want<'_>, model: &ModelInfo) -> Option<String> {
    let lane = match lane(want) {
        Ok(lane) => lane,
        Err(why) => return Some(why.into()),
    };
    eligible(want, model, lane).err()
}

/// Why a model may take this request unnamed, or why it may not.
fn eligible(want: &Want<'_>, model: &ModelInfo, lane: &str) -> std::result::Result<String, String> {
    let now = crate::now();
    let trial = model.on_this_host() && want.trial();
    if model.last_verified_at.is_none() && !trial && lane != NAMED {
        let how = if model.on_this_host() {
            "until one has, it runs only when named"
        } else {
            "name it once if remote execution is permitted"
        };
        return Err(format!("no run on it has succeeded yet; {how}"));
    }
    if model.observed.ran > 0 && model.observed.kept.is_none() && lane != NAMED {
        return Err("every result of it was rejected; it runs only when named".into());
    }
    let health = model.health.as_ref().ok_or("its server was not checked")?;
    if !health.up {
        return Err(format!(
            "down ({})",
            health.why.as_deref().unwrap_or("no answer")
        ));
    }
    let window = model
        .context_window
        .ok_or("its context window is not known")?;
    context_budget(want, window)?;
    let Some(verified) = model.last_verified_at else {
        if lane == NAMED {
            return Ok("local: up, no run on it has succeeded yet".into());
        }
        return Ok(format!(
            "local: reachable; first read-only trial (at most {TRIAL_SECS}s), quality and tools unknown"
        ));
    };
    if lane == "matched experience" {
        let recent = |at| recent_observation(at, now);
        let o = model.observed;
        if want.action == Action::Review && !recent(o.reviewed) {
            return Err("no recent review with tools".into());
        }
        if want.action == Action::Verify && !recent(o.verified) {
            return Err("no recent verification run with tools".into());
        }
        if want.mode == Mode::Write && !recent(o.checked_patch) {
            return Err("no recent patch with a passing check".into());
        }
        if !recent(o.tools) {
            return Err("no recent tool use".into());
        }
    }
    // Doctor reads the last answer, however old; a run asks again if it is older.
    let age = now - health.checked_at;
    let when = if age >= crate::provider::pi::HEALTH_SECS {
        format!(" {} ago", billing::span(age))
    } else {
        String::new()
    };
    Ok(format!(
        "local: up{when}, verified {} ago, {lane}",
        billing::span(now - verified)
    ))
}

/// A sizing estimate, not a tokenizer. Reserve half the window for instructions,
/// file reads and the answer; a named local model needs the same headroom.
fn context_budget(want: &Want<'_>, window: u64) -> std::result::Result<(), String> {
    let tokens = want
        .task_bytes
        .saturating_add(want.diff_bytes.unwrap_or(0))
        .div_ceil(4);
    let tokens = tokens as u64;
    if window == 0 || tokens > window / 2 {
        return Err(format!(
            "the request, about {tokens} tokens, takes more than half of its {window} token context"
        ));
    }
    Ok(())
}

/// Eligible local alternatives, including other servers if the first is busy.
fn local(
    want: &Want<'_>,
    status: &Status,
    cfg: &Config,
    project: &Project,
    lane: &str,
) -> Result<Vec<Choice>> {
    let skip = |kind, text: String| Failure::new(kind, format!("local models: {text}"));
    let excluded = cfg.provider(&status.provider).exclude.unwrap_or_default();
    let mut why = Vec::new();
    let mut found = Vec::new();
    let local = status
        .models
        .iter()
        .filter(|m| m.billing == Some(Billing::Local));
    // Preserve catalog order for equal evidence.
    for model in local {
        let verdict = if excluded.iter().any(|x| model.id.contains(x.as_str())) {
            Err("excluded in the config".into())
        } else if project.denies(&status.provider, &model.id) {
            Err("denied by this project".into())
        } else if want.made_by(&status.id, &model.id) {
            Err("made the result under check".into())
        } else {
            eligible(want, model, lane)
        };
        let checked = verdict.and_then(|reason| {
            let named = Want {
                model: Some(&model.id),
                provider: None,
                ..want.clone()
            };
            let mut choice =
                candidate(&named, status, cfg, project, false).map_err(|e| e.message)?;
            choice.trial = model.last_verified_at.is_none();
            for line in &mut choice.reasons {
                if line == "model requested" {
                    line.clone_from(&reason);
                }
            }
            Ok(choice)
        });
        match checked {
            Ok(choice) => {
                let score = (
                    model.last_verified_at.is_some(),
                    want.mode == Mode::Write && model.observed.checked_patch.is_some(),
                    model.observed.tools.is_some(),
                    model.context_window,
                );
                found.push((std::cmp::Reverse(score), choice));
            }
            Err(e) => why.push(format!("{}: {e}", model.id)),
        }
    }
    if found.is_empty() {
        let down = why
            .iter()
            .all(|w| w.contains(": down (") || w.contains("not checked"));
        let kind = if down && !why.is_empty() {
            FailureKind::TransportError
        } else {
            FailureKind::PermissionDenied
        };
        return Err(skip(kind, why.join("; ")));
    }
    found.sort_by_key(|(score, _)| *score);
    Ok(found.into_iter().map(|(_, c)| c).collect())
}

/// Used up, when every account that is here is; a run waits for that. Otherwise the
/// first reason the user can act on, such as a login, before missing programs.
fn spent_or_first(many: &[Excluded]) -> FailureKind {
    use FailureKind::{NotInstalled, QuotaExhausted};
    let kinds = || many.iter().map(|e| e.reason.kind);
    let aside = |k: &FailureKind| matches!(k, QuotaExhausted | NotInstalled);
    if kinds().any(|k| k == QuotaExhausted) && kinds().all(|k| aside(&k)) {
        return QuotaExhausted;
    }
    kinds().find(|k| !aside(k)).unwrap_or(many[0].reason.kind)
}

pub(crate) fn candidate(
    want: &Want<'_>,
    status: &Status,
    cfg: &Config,
    project: &Project,
    fallback: bool,
) -> Result<Choice> {
    let id = status.id.as_str();
    let settings = cfg.provider(&status.provider);
    let refuse = |kind, text: String| Err(Failure::new(kind, text));
    let denied = |model: &str| {
        Err(Failure::new(
            FailureKind::PermissionDenied,
            format!("this project denies {id}{model}"),
        ))
    };
    if project.denies(&status.provider, "") {
        return denied("");
    }
    if settings.enabled == Some(false) {
        return refuse(
            FailureKind::PermissionDenied,
            format!("{id} is disabled in the config"),
        );
    }
    if !status.installed() {
        return refuse(FailureKind::NotInstalled, format!("{id} is not installed"));
    }
    if status.auth == Auth::Required {
        return refuse(
            FailureKind::AuthRequired,
            match status.notes.last() {
                Some(how) if id != status.provider => format!("{id} needs a login; {how}"),
                _ => format!("{id} needs a login in its own CLI"),
            },
        );
    }
    if want.provider.is_none()
        && status.billing == Billing::Metered
        && cfg.accounts.contains_key(id)
    {
        return refuse(
            FailureKind::BillingBlocked,
            format!("{id} is a paid account, which runs only when it is named"),
        );
    }
    // Unknown, as in a reading that ran out, is left to the checks below.
    if status.capabilities.get(Capability::ReadOnly) == Support::Unavailable {
        let why = status
            .notes
            .iter()
            .find_map(|n| n.strip_prefix("cannot run here: "));
        return refuse(
            FailureKind::NotInstalled,
            format!(
                "{id} cannot run here{}",
                why.map(|w| format!(": {w}")).unwrap_or_default()
            ),
        );
    }
    if want.mode == Mode::Write && !status.capabilities.usable(Capability::Write) {
        let why = status
            .notes
            .iter()
            .find_map(|n| n.strip_prefix("read-only here: "));
        // A missing note is the adapter itself, as the capability table says.
        let why = why.map(String::from).or_else(|| {
            (status.capabilities.get(Capability::Write) == Support::Unsupported)
                .then(|| "OMS does not write with it".into())
        });
        return refuse(
            FailureKind::PermissionDenied,
            format!(
                "{id} runs read-only here{}",
                why.map(|w| format!(": {w}")).unwrap_or_default()
            ),
        );
    }
    if want.resume
        && want.brief_config.is_none()
        && !status.capabilities.usable(Capability::SessionResume)
    {
        return refuse(
            FailureKind::InvalidRequest,
            format!("{id} keeps no session to continue; start a new run"),
        );
    }
    let (mut model, why) = pick_model(want, status, cfg, project)?;
    if want.made_by(id, &model.id) {
        return Err(Failure::invalid(format!(
            "{id} with {} made the result under check; choose a different model",
            model.id
        )));
    }
    let req = &want.requirements;
    let cost = model.billing.unwrap_or(status.billing);
    match req.preferred(cfg) {
        Preference::LocalOnly if !model.on_this_host() => {
            return refuse(
                FailureKind::PermissionDenied,
                "local-only: requires an endpoint on this computer".into(),
            );
        }
        Preference::SubscriptionOnly if cost != Billing::Subscription => {
            return refuse(
                FailureKind::BillingBlocked,
                "subscription-only: not a subscription model".into(),
            );
        }
        _ => {}
    }
    fits_task(want, &model, cost)?;
    if status
        .models
        .iter()
        .filter(|m| m.id == model.id)
        .nth(1)
        .is_some()
    {
        return Err(Failure::invalid(
            "ambiguous model ID; register separate Pi provider names per endpoint",
        ));
    }
    let by = match want.provider {
        Some(_) => "provider named by the caller",
        None => "provider chosen by OMS",
    };
    let mut reasons = vec![by.into()];
    if let Some(config) = want.brief_config {
        if !model.on_this_host() || model.local_config().as_deref() != Some(config) {
            return Err(Failure::invalid(
                "the local model or endpoint changed; start a new run",
            ));
        }
        reasons.push("fresh local session with a brief, not the original conversation".into());
    }
    reasons.extend(why);
    if project.denies(&status.provider, &model.id) {
        return denied(&format!(" for {}", model.id));
    }
    // Claude's --effort ultracode is an opt-in workflow launch, never an
    // automatic reasoning level. Do not trust fallback aliases for xhigh.
    if status.provider == "claude" {
        model.efforts.retain(|level| level != "ultracode");
        if want.mode == Mode::Write
            && cost == Billing::Subscription
            && status.models_source == "claude initialize"
            && status
                .models
                .iter()
                .any(|m| m.id == model.id && m.efforts.iter().any(|e| e == "xhigh"))
            && supports_ultracode(status.version.as_deref())
        {
            model.efforts.push("ultracode".into());
        }
    }
    let effort = pick_effort(want, &model, want.requirements.preferred(cfg), &mut reasons)?;
    billing::admit(cfg, status, &model, fallback, want.agreed())?;
    reasons.extend(billing::cost(status, &model).map(Into::into));
    reasons.extend(billing::caveat(cfg, status, &model).map(Into::into));
    let choice = Choice {
        provider: id.into(),
        evidence_rank: None,
        trial: false,
        model,
        effort,
        reasons,
    };
    if req
        .route_id
        .as_ref()
        .is_some_and(|token| *token != choice.identity(status))
    {
        return Err(Failure::invalid(
            "route_id no longer matches this account, model, endpoint or effort; preview again",
        ));
    }
    Ok(choice)
}

/// A model on the user's own computers has no more room than its server gives it.
fn fits_task(want: &Want<'_>, model: &ModelInfo, cost: Billing) -> Result<()> {
    match model.context_window {
        Some(window) if cost == Billing::Local => {
            context_budget(want, window).map_err(Failure::invalid)
        }
        _ => Ok(()),
    }
}

fn pick_model(
    want: &Want<'_>,
    status: &Status,
    cfg: &Config,
    project: &Project,
) -> Result<(ModelInfo, Vec<String>)> {
    let settings = cfg.provider(&status.provider);
    let find = |name: &str| status.models.iter().find(|m| m.id == name);
    if let Some(name) = want.model {
        if let Some(model) = find(name) {
            return Ok((model.clone(), vec!["model requested".into()]));
        }
        // Some Claude versions list only aliases. Let the CLI check unknown
        // full names, but never reintroduce a known superseded release.
        if status.provider == "claude"
            && let Some(rest) = name.strip_prefix("claude-")
            && !crate::catalog::superseded(name, &status.models)
        {
            // A numbered ID can be a prefix of another release. Only borrow
            // metadata from a whole alias, allowing version-first names too.
            let family = rest
                .split('-')
                .find(|part| part.starts_with(|c: char| c.is_ascii_alphabetic()))
                .and_then(find);
            let mut model = ModelInfo::named(name);
            if let Some(alias) = family {
                model.efforts.clone_from(&alias.efforts);
                model.default_effort.clone_from(&alias.default_effort);
                model.quota_group.clone_from(&alias.quota_group);
            }
            return Ok((model, vec!["model requested by full name".into()]));
        }
        let known: Vec<_> = status.models.iter().map(|m| m.id.as_str()).collect();
        return Err(Failure::new(
            FailureKind::UnsupportedModel,
            format!(
                "{} has no model `{name}`; available: {}",
                status.id,
                known.join(", ")
            ),
        ));
    }
    let excluded = settings.exclude.clone().unwrap_or_default();
    // A model paid for otherwise than the account, or on the user's own computers, runs
    // only when it is named.
    let own = |m: &ModelInfo| crate::catalog::elsewhere(status, m).is_none();
    // A verify passes over the model that made the result under check.
    let author = want.author.filter(|a| a.login == status.id);
    let omitted =
        |m: &ModelInfo| m.behind_origin || excluded.iter().any(|x| m.id.contains(x.as_str()));
    let fits = |m: &ModelInfo| {
        !want.made_by(&status.id, &m.id)
            && fits_task(want, m, m.billing.unwrap_or(status.billing)).is_ok()
    };
    let usable = |m: &&ModelInfo| own(m) && !omitted(m) && fits(m);
    // Older catalogs may lack the efficient family entirely. Only an implicit
    // default may then use balanced, never a custom/empty or denied selection.
    let profile = if want.profile == Profile::Scoped
        && !want.profile_named
        && cfg
            .providers
            .get(&status.provider)
            .is_none_or(|p| p.scoped.is_none() && p.balanced.is_none())
        && !settings
            .fragments(Profile::Scoped)
            .iter()
            .any(|f| status.models.iter().any(|m| m.id.contains(f.as_str())))
    {
        Profile::Balanced
    } else {
        want.profile
    };
    for fragment in settings.fragments(profile) {
        let hit = status
            .models
            .iter()
            .filter(usable)
            .find(|m| m.id.contains(fragment.as_str()));
        if let Some(model) = hit {
            if let Some(other) = elsewhere(want, status, model, &usable) {
                let why = format!(
                    "{} is spent, so {} uses its other allowance",
                    model.quota_group.as_deref().unwrap_or("its quota group"),
                    status.id
                );
                return Ok((other.clone(), vec![why]));
            }
            let mut why = vec![format!("{profile:?} profile matches `{fragment}`").to_lowercase()];
            if profile != want.profile {
                why.push("no scoped family listed".into());
            }
            let out = status.models.iter().filter(|m| {
                own(m) && omitted(m) && fits(m) && !project.denies(&status.provider, &m.id)
            });
            let out: Vec<_> = out.map(|m| m.id.as_str()).collect();
            if !out.is_empty() {
                why.push(format!("left out unless named: {}", out.join(", ")));
            }
            return Ok((model.clone(), why));
        }
    }
    if author.is_some() {
        for profile in [Profile::Balanced, Profile::Deep, Profile::Fast] {
            for fragment in settings.fragments(profile) {
                let mut hit = status.models.iter().filter(usable);
                let fits = |m: &&ModelInfo| {
                    m.id.contains(fragment.as_str()) && !project.denies(&status.provider, &m.id)
                };
                if let Some(model) = hit.find(fits) {
                    let why =
                        format!("`{fragment}`, as its profile's model made the result under check");
                    return Ok((model.clone(), vec![why]));
                }
            }
        }
    }
    let some = status.models.iter();
    let plans = want.requirements.preferred(cfg) == Preference::SubscriptionOnly;
    let some = some.filter(|m| {
        fits(m)
            && !project.denies(&status.provider, &m.id)
            && (!plans || m.billing.unwrap_or(status.billing) == Billing::Subscription)
    });
    let some: Vec<_> = some.map(|m| m.id.as_str()).take(8).collect();
    let some = if some.is_empty() {
        "none that fits is known".into()
    } else {
        some.join(", ")
    };
    Err(Failure::new(
        FailureKind::UnsupportedModel,
        format!(
            "{} has no default model for this profile; name one explicitly: {some}",
            status.id
        ),
    ))
}

/// Used up, or near enough that a run would hit the limit.
const SPENT: f64 = 95.0;

/// Where the default model's quota group is spent and another group of the same
/// provider has room, a model of that group stands in: agy's Claude models draw
/// on their own allowance. Only agy splits its quota into groups that serve
/// different vendors.
fn elsewhere<'a>(
    want: &Want<'_>,
    status: &'a Status,
    model: &ModelInfo,
    usable: &dyn Fn(&&ModelInfo) -> bool,
) -> Option<&'a ModelInfo> {
    let (quota, group) = (status.quota.as_ref()?, model.quota_group.as_deref()?);
    if status.provider != "agy" {
        return None;
    }
    let now = crate::now();
    let used = |g: &str| {
        quota
            .fullest(Some(g), now)
            .filter(|w| w.group.as_deref() == Some(g))
            .map(|w| w.used_percent)
    };
    if used(group)? < SPENT {
        return None;
    }
    // Opus for the deepest work, otherwise the cheaper Sonnet.
    let prefer = if want.profile == Profile::Deep {
        "opus"
    } else {
        "sonnet"
    };
    status
        .models
        .iter()
        .filter(|m| usable(m))
        .filter(|m| {
            m.quota_group
                .as_deref()
                .is_some_and(|g| g != group && used(g).is_some_and(|n| n < SPENT))
        })
        .min_by_key(|m| !m.id.contains(prefer))
}

// Older CLIs silently run at default effort when passed this flag.
fn supports_ultracode(version: Option<&str>) -> bool {
    let Some(version) = version.and_then(|v| v.split_whitespace().next()) else {
        return false;
    };
    let mut parts = version.split('.').map(str::parse::<u32>);
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) if (a,b,c) >= (2,1,203))
}

fn pick_effort(
    want: &Want<'_>,
    model: &ModelInfo,
    preference: Preference,
    reasons: &mut Vec<String>,
) -> Result<Option<String>> {
    let supported = |e: &str| model.efforts.iter().any(|x| x == e);
    if let Some(effort) = want.effort {
        if model.efforts.is_empty() || !supported(effort) {
            let list = if model.efforts.is_empty() {
                "no selectable effort".to_string()
            } else {
                model.efforts.join(", ")
            };
            return Err(Failure::new(
                FailureKind::UnsupportedEffort,
                format!(
                    "{} does not support effort `{effort}`; it has: {list}",
                    model.id
                ),
            ));
        }
        return Ok(Some(effort.into()));
    }
    // A profile chooses the family. Reasoning can change without moving
    // the request to a different model or parsing the user's prose.
    let fresh_read = want.mode == Mode::ReadOnly
        && matches!(want.action, Action::Ask | Action::Delegate)
        && !want.resume;
    let (wanted, why) = if want.author.is_some_and(|a| a.failed_check) {
        ("high", "prior check failed")
    } else if preference == Preference::QualityFirst {
        ("high", "quality first")
    } else if want.profile == Profile::Deep {
        ("high", "deep request")
    } else if want.profile == Profile::Fast {
        ("low", "fast request")
    } else if fresh_read && model.default_effort.as_deref() == Some("low") {
        ("low", "model default for a fresh read")
    } else {
        ("medium", "no stronger signal")
    };
    if supported(wanted) {
        if wanted != "medium" {
            reasons.push(format!("{wanted} effort: {why}"));
        }
        return Ok(Some(wanted.into()));
    }
    // Keep the direction of an automatic request when the endpoint lacks
    // that extreme. An explicit effort was already validated above.
    if supported("medium")
        && matches!(
            (wanted, model.default_effort.as_deref()),
            ("high", None | Some("low")) | ("low", None | Some("high"))
        )
    {
        reasons.push(format!(
            "effort {wanted} is unavailable; using medium: {why}"
        ));
        return Ok(Some("medium".into()));
    }
    // A local server may default to deep reasoning even on a fresh lookup.
    // Only bridge a missing middle when both neighbouring levels are known.
    if wanted == "medium"
        && model.on_this_host()
        && model.default_effort.is_none()
        && supported("low")
        && supported("high")
    {
        let effort = if fresh_read { "low" } else { "high" };
        reasons.push(format!("local model lacks medium; using {effort}"));
        return Ok(Some(effort.into()));
    }
    if let Some(default) = &model.default_effort {
        reasons.push(format!("effort {wanted} is unavailable; using {default}"));
    }
    Ok(model.default_effort.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        provider::{Billing, Capabilities, Location, Support},
        quota::{Quota, Window},
    };

    #[test]
    fn ultracode_requires_a_known_cli_version() {
        for version in [None, Some("2.1.202"), Some("2.1.203-rc"), Some("unknown")] {
            assert!(!supports_ultracode(version));
        }
        assert!(supports_ultracode(Some("2.1.203 (Claude Code)")));
        assert!(supports_ultracode(Some("2.2.0")));
    }

    fn status(id: &str, vendor: &str, models: &[&str]) -> Status {
        Status {
            program: Some(id.into()),
            auth: Auth::Ok,
            billing: Billing::Subscription,
            capabilities: {
                let mut caps = Capabilities::default();
                let write = if id == "pi" {
                    Support::Unsupported
                } else {
                    Support::Supported
                };
                caps.set(Capability::Write, write);
                caps
            },
            models: models
                .iter()
                .map(|m| ModelInfo {
                    efforts: ["low", "medium", "high"].map(String::from).to_vec(),
                    default_effort: Some("medium".into()),
                    ..ModelInfo::named(*m)
                })
                .collect(),
            ..Status::new(id, vendor)
        }
    }
    fn used(mut s: Status, percent: f64) -> Status {
        s.quota = Some(Quota {
            windows: vec![Window {
                id: "weekly".into(),
                group: None,
                used_percent: percent,
                resets_at: None,
            }],
            overage: crate::quota::Overage::Disabled,
            observed_at: crate::now(),
            source: "test".into(),
            kept: false,
        });
        s
    }
    fn all() -> Vec<Status> {
        vec![
            status(
                "codex",
                "openai",
                &["gpt-6.3-astra", "gpt-6-sol", "gpt-6-luna"],
            ),
            status("claude", "anthropic", &["haiku", "sonnet", "opus"]),
            status(
                "agy",
                "google",
                &["gemini-argon", "gemini-neon", "gemini-hydrogen"],
            ),
        ]
    }
    fn want(action: Action) -> Want<'static> {
        Want {
            requirements: Default::default(),
            action,
            mode: action.default_mode(),
            profile: action.default_profile(),
            provider: None,
            model: None,
            effort: None,
            main_provider: None,
            author: None,
            resume: false,
            brief_config: None,
            paid: None,
            local: None,
            local_named: true,
            profile_named: false,
            task_bytes: 100,
            diff_bytes: Some(0),
        }
    }
    /// Like the manager: the named provider, or all in `order`.
    fn plan(
        w: &Want<'_>,
        s: &[Status],
        cfg: &Config,
        project: &Project,
        shaky: &dyn Fn(&str) -> bool,
    ) -> Result<Plan> {
        let order = cfg.order.iter().map(String::as_str);
        let ids = w.provider.map_or(order.collect(), |id| vec![id]);
        super::plan(w, &ids, s, cfg, project, shaky, None)
    }
    fn go(w: &Want<'_>, s: &[Status]) -> Result<Plan> {
        plan(w, s, &Config::default(), &Project::default(), &|_| false)
    }
    fn ids(p: &Plan) -> Vec<&str> {
        p.choices.iter().map(|c| c.provider.as_str()).collect()
    }

    #[test]
    fn ultracode_is_opt_in_and_needs_a_live_write_model() {
        let mut s = status("claude", "anthropic", &["opus"]);
        s.version = Some("2.1.358 (Claude Code)".into());
        s.models_source = "claude initialize".into();
        let mut w = want(Action::Delegate);
        w.mode = Mode::Write;
        w.provider = Some("claude");
        w.model = Some("opus");
        w.effort = Some("ultracode");
        assert!(go(&w, std::slice::from_ref(&s)).is_err());
        s.models[0].efforts.push("xhigh".into());
        let route = |w: &Want<'_>| go(w, std::slice::from_ref(&s));
        let chosen = route(&w).unwrap();
        assert_eq!(chosen.choices[0].effort.as_deref(), Some("ultracode"));
        w.effort = None;
        assert_ne!(
            route(&w).unwrap().choices[0].effort.as_deref(),
            Some("ultracode")
        );
        w.effort = Some("ultracode");
        w.mode = Mode::ReadOnly;
        assert!(route(&w).is_err());
        w.mode = Mode::Write;
        s.models_source = "cli aliases".into();
        assert!(go(&w, &[s]).is_err());
    }

    #[test]
    fn claude_full_names_cannot_bypass_release_filtering() {
        let mut s = status(
            "claude",
            "anthropic",
            &["opus", "claude-opus-9-2", "claude-opus-9-10"],
        );
        crate::catalog::current(&mut s.models);
        let route = |name| {
            go(
                &Want {
                    provider: Some("claude"),
                    model: Some(name),
                    ..want(Action::Ask)
                },
                std::slice::from_ref(&s),
            )
        };
        for old in [
            "claude-opus-9-2",
            "claude-opus-9.2-20260101",
            "claude-opus-9-2[1m]",
        ] {
            assert_eq!(route(old).unwrap_err().kind, FailureKind::UnsupportedModel);
        }
        for name in [
            "opus",
            "claude-opus-9-10",
            "claude-opus-9-10[1m]",
            "claude-other-7",
        ] {
            assert_eq!(route(name).unwrap().choices[0].model.id, name);
        }
    }

    #[test]
    fn claude_unlisted_names_only_inherit_effort_from_a_matching_alias() {
        let s = status("claude", "anthropic", &["claude-opus-9-1", "sonnet"]);
        let request = |name| {
            go(
                &Want {
                    provider: Some("claude"),
                    model: Some(name),
                    effort: Some("medium"),
                    ..want(Action::Ask)
                },
                std::slice::from_ref(&s),
            )
        };
        for name in ["claude-opus-9-10", "claude-sonnetplus-9"] {
            assert_eq!(
                request(name).unwrap_err().kind,
                FailureKind::UnsupportedEffort
            );
        }
        for name in ["claude-opus-9-1", "claude-sonnet-9", "claude-9-sonnet"] {
            assert_eq!(request(name).unwrap().choices[0].model.id, name);
        }

        // Full Claude IDs inherit quota_group from their alias, so Opus's spent
        // window does not refuse an unlisted Sonnet ID.
        let mut grouped = status("claude", "anthropic", &["opus", "sonnet"]);
        grouped.models[0].quota_group = Some("opus".into());
        grouped.models[1].quota_group = Some("plan".into());
        grouped.quota = Some(Quota {
            windows: vec![
                Window {
                    id: "weekly".into(),
                    group: None,
                    used_percent: 50.0,
                    resets_at: Some(crate::now() + 3600),
                },
                Window {
                    id: "opus-weekly".into(),
                    group: Some("opus".into()),
                    used_percent: 100.0,
                    resets_at: Some(crate::now() + 3600),
                },
            ],
            overage: crate::quota::Overage::Disabled,
            observed_at: crate::now(),
            source: "test".into(),
            kept: false,
        });
        let grouped_req = |name| {
            go(
                &Want {
                    provider: Some("claude"),
                    model: Some(name),
                    ..want(Action::Ask)
                },
                std::slice::from_ref(&grouped),
            )
        };
        assert_eq!(
            grouped_req("claude-sonnet-9").unwrap().choices[0].model.id,
            "claude-sonnet-9"
        );
        assert_eq!(
            grouped_req("claude-opus-9-10").unwrap_err().kind,
            FailureKind::QuotaExhausted
        );
    }

    #[test]
    fn a_review_prefers_another_vendor_than_the_main_model() {
        let w = Want {
            main_provider: Some("openai-codex"),
            ..want(Action::Review)
        };
        let p = go(&w, &all()).unwrap();
        assert_eq!(ids(&p), ["claude", "agy", "codex"]);
        assert_eq!(p.choices[0].model.id, "sonnet");
        assert_eq!(p.choices[0].effort.as_deref(), Some("medium"));
        let p = go(
            &Want {
                profile: Profile::Deep,
                profile_named: true,
                ..w
            },
            &all(),
        )
        .unwrap();
        assert_eq!(p.choices[0].model.id, "opus");
        assert_eq!(p.choices[0].effort.as_deref(), Some("high"));
        // No measured room on another service: keep the configured order.
        let w = Want {
            main_provider: Some("openai-codex"),
            ..want(Action::Delegate)
        };
        assert_eq!(ids(&go(&w, &all()).unwrap())[0], "codex");
    }

    #[test]
    fn spare_the_main_service_only_for_interchangeable_new_delegations() {
        let mut s = all();
        let mut w = want(Action::Delegate);
        w.main_provider = Some("openai-codex/any");
        s[1] = used(s[1].clone(), 55.0);
        let pick = |w: &Want<'_>, s: &[Status]| go(w, s).unwrap().choices.remove(0);
        assert_eq!(pick(&w, &s).provider, "claude");
        let mut cfg = Config::default();
        cfg.limits.max_fallbacks = 0;
        let p = plan(&w, &s, &cfg, &Project::default(), &|_| false).unwrap();
        assert_eq!(ids(&p), ["claude"]);
        s[1].quota.as_mut().unwrap().kept = true;
        assert_eq!(pick(&w, &s).provider, "codex");
        s[1] = used(s[1].clone(), 71.0);
        assert_eq!(pick(&w, &s).provider, "codex");
        s[1] = used(s[1].clone(), 10.0);
        for main in [
            "local/openai-codex",
            "openai/any",
            "google/any",
            "google-vertex/any",
        ] {
            w.main_provider = Some(main);
            assert_eq!(pick(&w, &s).provider, "codex", "{main}");
        }
        w.main_provider = Some("openai-codex/any");
        w.profile = Profile::Deep;
        assert_eq!(pick(&w, &s).provider, "codex");
        w.provider = Some("codex");
        w.profile = Profile::Balanced;
        assert_eq!(pick(&w, &s).provider, "codex");
    }

    #[test]
    fn all_applicable_limits_must_refresh_sooner() {
        let now = crate::now();
        let mut s = all();
        for (item, hours) in s.iter_mut().zip([158, 37, 110]) {
            *item = used(item.clone(), 31.0);
            item.quota.as_mut().unwrap().windows[0].resets_at = Some(now + hours * 3600);
        }
        let pick = |s: &[Status]| go(&want(Action::Delegate), s).unwrap().choices.remove(0);
        assert_eq!(pick(&s).provider, "claude");
        let mut w = want(Action::Delegate);
        // Pi bills Anthropic separately, even on OAuth. Do not demote Claude Code.
        w.main_provider = Some("anthropic/any");
        assert_eq!(ids(&go(&w, &s).unwrap())[0], "claude");
        w.requirements.preference = Some(Preference::QualityFirst);
        assert_eq!(ids(&go(&w, &s).unwrap())[0], "claude");
        let long = s[0].quota.as_ref().unwrap().windows[0].clone();
        s[1].quota.as_mut().unwrap().windows.push(long);
        assert_eq!(pick(&s).provider, "codex");
        s[1].quota.as_mut().unwrap().windows[1].resets_at = None;
        assert_eq!(pick(&s).provider, "codex");
    }

    #[test]
    fn the_same_model_can_change_reasoning_without_changing_profiles() {
        let mut s = all().remove(0);
        for m in &mut s.models {
            m.default_effort = Some("low".into());
        }
        let mut w = want(Action::Delegate);
        w.provider = Some("codex");
        w.mode = Mode::ReadOnly;
        let pick = |w: &Want<'_>| go(w, std::slice::from_ref(&s)).unwrap().choices.remove(0);
        let first = pick(&w);
        assert_eq!(first.effort.as_deref(), Some("low"));
        w.mode = Mode::Write;
        assert_eq!(pick(&w).effort.as_deref(), Some("medium"));
        w.requirements.preference = Some(Preference::QualityFirst);
        let strong = pick(&w);
        assert_eq!(first.model.id, strong.model.id);
        assert_eq!(strong.effort.as_deref(), Some("high"));
        w.requirements.preference = None;
        w.action = Action::Verify;
        w.author = Some(Author {
            login: "other",
            failed_check: true,
            model: None,
            served: None,
            vendor: None,
        });
        assert_eq!(pick(&w).effort.as_deref(), Some("high"));
        w.effort = Some("low");
        assert_eq!(pick(&w).effort.as_deref(), Some("low"));
    }

    #[test]
    fn a_verify_keeps_the_authors_model_out_and_its_vendor_after_the_main_models() {
        let author = |login, model, vendor| {
            Some(Author {
                failed_check: false,
                login,
                model: Some(model),
                served: None,
                vendor,
            })
        };
        // A codex delegate's result, checked for a Claude main model: Claude is the
        // main's vendor, so it ranks lower, but codex, the author's, ranks lowest.
        let w = Want {
            main_provider: Some("anthropic/claude-9"),
            author: author("codex", "gpt-6.3-astra", Some("openai")),
            ..want(Action::Verify)
        };
        let p = go(&w, &all()).unwrap();
        assert_eq!(ids(&p), ["agy", "claude", "codex"]);
        let reasons = &p.choices[2].reasons;
        assert!(
            reasons
                .iter()
                .any(|r| r == "same vendor as the result's author, so it ranks lower"),
            "{reasons:?}"
        );
        // The author's own account and model never check it, also when named.
        let w = Want {
            provider: Some("codex"),
            model: Some("gpt-6.3-astra"),
            ..w
        };
        let refused = go(&w, &all()).unwrap_err();
        assert!(
            refused
                .message
                .contains("codex with gpt-6.3-astra made the result under check"),
            "{refused:?}"
        );
        // Another model of the same account may: it runs, and its record says how independent it was.
        let w = Want {
            model: Some("gpt-6-sol"),
            ..w
        };
        assert_eq!(go(&w, &all()).unwrap().choices[0].model.id, "gpt-6-sol");
        // Where only the author's account is left, another of its models checks.
        let w = Want {
            main_provider: None,
            author: author("codex", "gpt-6-sol", Some("openai")),
            ..want(Action::Verify)
        };
        let p = go(
            &Want {
                provider: Some("codex"),
                ..w.clone()
            },
            &all(),
        )
        .unwrap();
        assert_eq!(p.choices[0].model.id, "gpt-6.3-astra", "{p:?}");
        // Nor one left out by the config, paid otherwise than the account, or denied by
        // the project.
        let mut cfg = Config::default();
        let codex = cfg.providers.entry("codex".into()).or_default();
        codex.exclude = Some(vec!["astra".into()]);
        let w = Want {
            provider: Some("codex"),
            ..w
        };
        let fell = |cfg: &Config, s: &[Status], project: &Project| {
            let p = plan(&w, s, cfg, project, &|_| false).unwrap();
            p.choices[0].model.id.clone()
        };
        assert_eq!(fell(&cfg, &all(), &Project::default()), "gpt-6-luna");
        let mut paid = all();
        paid[0].models[0].billing = Some(Billing::Metered);
        assert_eq!(
            fell(&Config::default(), &paid, &Project::default()),
            "gpt-6-luna"
        );
        let mut pi = status(
            "pi",
            "openai",
            &[
                "openai-codex/gpt-6-sol",
                "anthropic/claude-opus-9",
                "openai-codex/gpt-6-luna",
            ],
        );
        pi.capabilities.set(Capability::Write, Support::Supported);
        let mut cfg = Config::default();
        let words = |w: &str| Some(vec![w.to_string()]);
        let settings = cfg.providers.entry("pi".into()).or_default();
        (settings.balanced, settings.deep, settings.fast) =
            (words("sol"), words("opus"), words("luna"));
        let w = Want {
            provider: Some("pi"),
            author: author("pi", "openai-codex/gpt-6-sol", Some("openai")),
            ..w
        };
        let deny = Project {
            deny_providers: vec!["claude".into()],
            ..Project::default()
        };
        let p = plan(&w, std::slice::from_ref(&pi), &cfg, &deny, &|_| false).unwrap();
        assert_eq!(p.choices[0].model.id, "openai-codex/gpt-6-luna");
        // An author of no known vendor ranks nobody lower.
        let w = Want {
            author: author("other", "grok-9", None),
            ..want(Action::Verify)
        };
        assert_eq!(
            ids(&go(&w, &all()).unwrap()),
            ids(&go(&want(Action::Verify), &all()).unwrap())
        );
    }

    #[test]
    fn the_vendor_is_that_of_the_model_not_of_the_tool_around_it() {
        for (model, harness, expected) in [
            ("opus", "anthropic", Some("anthropic")),
            ("claude-opus-9-high", "google", Some("anthropic")),
            ("gpt-oss-9", "google", Some("openai")),
            ("gemini-9-neon", "google", Some("google")),
            ("openai-codex/gpt-9-sol", "multiple", Some("openai")),
            ("google-ai-ultra/gemini-9", "multiple", Some("google")),
            ("github-copilot/claude-9", "multiple", Some("anthropic")),
            ("openrouter/anthropic/opus", "multiple", Some("anthropic")),
            ("xai/grok-9", "multiple", None),
        ] {
            assert_eq!(vendor(model).or(vendor(harness)), expected, "{model}");
        }
        // Claude inside agy is no independent view for a Claude main model.
        let mut s = all();
        s[2].models = vec![ModelInfo::named("claude-neon")];
        let w = Want {
            main_provider: Some("anthropic/claude-9"),
            effort: None,
            ..want(Action::Review)
        };
        let p = go(&w, &s).unwrap();
        assert_eq!(ids(&p), ["codex", "claude", "agy"]);
        // Named, it is used all the same.
        let w = Want {
            provider: Some("claude"),
            ..w
        };
        assert_eq!(ids(&go(&w, &s).unwrap()), ["claude"]);
    }

    #[test]
    fn exhausted_and_missing_providers_are_left_out_with_a_reason() {
        let mut s = all();
        s[0] = used(s[0].clone(), 100.0);
        s[1].program = None;
        let p = go(&want(Action::Ask), &s).unwrap();
        assert_eq!(ids(&p), ["agy"]);
        let kinds: Vec<_> = p.excluded.iter().map(|e| e.reason.kind).collect();
        assert_eq!(
            kinds,
            [FailureKind::QuotaExhausted, FailureKind::NotInstalled]
        );
        // With none left, used up is the reason if the others are only missing, in
        // any order; anything else outranks it.
        s[2].program = None;
        assert_eq!(
            go(&want(Action::Ask), &s).unwrap_err().kind,
            FailureKind::QuotaExhausted
        );
        s.swap(0, 1);
        assert_eq!(
            go(&want(Action::Ask), &s).unwrap_err().kind,
            FailureKind::QuotaExhausted
        );
        s[2].program = Some("agy".into());
        s[2].billing = Billing::Metered;
        let error = go(&want(Action::Ask), &s).unwrap_err();
        assert!(error.message.contains("agy (") && error.kind != FailureKind::QuotaExhausted);
        // A login the user can give is the reason, not a reset to wait for.
        s[2].billing = Billing::Subscription;
        s[2].auth = Auth::Required;
        let error = go(&want(Action::Ask), &s).unwrap_err();
        assert_eq!(error.kind, FailureKind::AuthRequired);

        let mut cfg = Config::default();
        cfg.billing.on_quota_exhausted = OnExhausted::Stop;
        let stop = plan(&want(Action::Ask), &s, &cfg, &Project::default(), &|_| {
            false
        });
        assert_eq!(stop.unwrap_err().kind, FailureKind::QuotaExhausted);
        // A spent provider further down does not stop a healthy first choice.
        let mut s = all();
        s[1] = used(s[1].clone(), 100.0);
        let p = plan(&want(Action::Ask), &s, &cfg, &Project::default(), &|_| {
            false
        });
        assert_eq!(ids(&p.unwrap()), ["codex", "agy"]);
    }

    #[test]
    fn a_paid_provider_never_becomes_a_fallback_by_ranking() {
        let mut cfg = Config::default();
        cfg.billing.subscription_only = false;
        cfg.billing.allow_metered_api = true;
        let mut s = all();
        // With the confirmation on it is no choice of OMS's own at all.
        for billing in [Billing::Metered, Billing::Unknown] {
            s[0].billing = billing;
            for paid in [None, Some("codex")] {
                let w = Want {
                    paid,
                    ..want(Action::Ask)
                };
                let go = |cfg: &Config| plan(&w, &s, cfg, &Project::default(), &|_| false);
                assert_eq!(ids(&go(&cfg).unwrap()), ["claude", "agy"]);
                let only = Config {
                    order: vec!["codex".into()],
                    ..cfg.clone()
                };
                let error = go(&only).unwrap_err();
                assert_eq!(
                    (error.kind, error.paid),
                    (FailureKind::BillingBlocked, None)
                );
            }
        }
        cfg.billing.require_paid_confirmation = false;
        for billing in [Billing::Metered, Billing::Unknown] {
            s[0].billing = billing;
            let go = |shaky: bool| {
                let shaky = move |id: &str| shaky && id == "codex";
                let p = plan(&want(Action::Ask), &s, &cfg, &Project::default(), &shaky);
                p.unwrap()
            };
            assert_eq!(ids(&go(false)), ["codex", "claude", "agy"]);
            let p = go(true);
            assert_eq!(ids(&p), ["claude", "agy"]);
            assert_eq!(p.excluded[0].reason.kind, FailureKind::BillingBlocked);
        }
    }

    #[test]
    fn explicit_requests_are_met_or_refused() {
        let s = all();
        let ask = want(Action::Ask);
        let kind = |w: Want<'_>| go(&w, &s).unwrap_err().kind;
        assert_eq!(
            kind(Want {
                provider: Some("codex"),
                model: Some("nope"),
                ..ask.clone()
            }),
            FailureKind::UnsupportedModel
        );
        assert_eq!(
            kind(Want {
                provider: Some("codex"),
                effort: Some("ultra"),
                ..ask.clone()
            }),
            FailureKind::UnsupportedEffort
        );
        assert_eq!(
            kind(Want {
                provider: Some("x"),
                ..ask.clone()
            }),
            FailureKind::InvalidRequest
        );
        // Argon is out of automatic routing but can still be asked for by name.
        let w = Want {
            provider: Some("agy"),
            model: Some("gemini-argon"),
            ..ask
        };
        assert_eq!(go(&w, &s).unwrap().choices[0].model.id, "gemini-argon");
    }

    #[test]
    fn peers_stop_before_quota_and_author_vendor_penalties() {
        let base = want(Action::Delegate);
        assert_eq!(go(&base, &all()).unwrap().peers, 3);
        let mut low = all();
        low[0] = used(low[0].clone(), 75.0);
        let by_openai = Want {
            author: Some(Author {
                failed_check: false,
                login: "other",
                model: None,
                served: None,
                vendor: Some("openai"),
            }),
            ..base.clone()
        };
        for p in [go(&base, &low), go(&by_openai, &all())] {
            let p = p.unwrap();
            assert_eq!(ids(&p), ["claude", "agy", "codex"]);
            assert_eq!(p.peers, 2);
        }
    }

    #[test]
    fn quota_headroom_breaks_ties_only_on_a_known_wide_gap() {
        let base = want(Action::Delegate);
        let with = |percents: [Option<f64>; 3]| {
            let mut s = all();
            for (s, percent) in s.iter_mut().zip(percents) {
                if let Some(percent) = percent {
                    *s = used(s.clone(), percent);
                }
            }
            s
        };
        // At 20 points or more, the first of the roomier accounts leads.
        for high in [22.0, 32.0] {
            let p = go(&base, &with([Some(high), Some(2.0), Some(2.0)])).unwrap();
            assert_eq!(ids(&p), ["claude", "agy", "codex"], "{high}% used");
            assert_eq!(p.peers, 3);
            assert_eq!(p.parallel, [2, 3, 3]);
            assert!(p.excluded.is_empty());
        }
        // AGY reports fractions remaining. A 20-point gap can land just below 20.
        let fraction = |left: f64| Some(100.0 * (1.0 - left));
        for (left, leader) in [(0.98, "claude"), (0.979999999999, "codex")] {
            let s = with([fraction(0.78), fraction(left), fraction(left)]);
            let p = go(&base, &s).unwrap();
            assert_eq!(ids(&p)[0], leader, "{left} remaining");
        }
        // A smaller gap, or no quota data, leaves the configured order.
        for percents in [[Some(21.0), Some(2.0), Some(2.0)], [Some(32.0), None, None]] {
            let p = go(&base, &with(percents)).unwrap();
            assert_eq!(ids(&p), ["codex", "claude", "agy"], "{percents:?}");
            assert_eq!(p.peers, 3);
        }
        let named = Want {
            provider: Some("codex"),
            ..base.clone()
        };
        let mut s = with([Some(32.0), Some(2.0), Some(2.0)]);
        assert_eq!(ids(&go(&named, &s).unwrap()), ["codex"]);
        s[2].quota.as_mut().unwrap().kept = true;
        assert_eq!(ids(&go(&base, &s).unwrap())[0], "codex");
        let quota = s[2].quota.as_mut().unwrap();
        quota.kept = false;
        quota.observed_at -= billing::FRESH + 1;
        assert_eq!(ids(&go(&base, &s).unwrap())[0], "codex");
    }

    #[test]
    fn a_near_reset_cannot_hide_a_longer_window() {
        let mut s = all();
        let now = crate::now();
        for (item, delay) in s.iter_mut().zip([7200, 600, 7200]) {
            *item = used(item.clone(), 30.0);
            item.quota.as_mut().unwrap().windows[0].resets_at = Some(now + delay);
        }
        let leader = |s: &[Status]| {
            go(&want(Action::Delegate), s).unwrap().choices[0]
                .provider
                .clone()
        };
        assert_eq!(leader(&s), "claude");
        let mut longer = s[0].quota.as_ref().unwrap().windows[0].clone();
        longer.id = "long".into();
        longer.used_percent = 10.0;
        let q = s[1].quota.as_mut().unwrap();
        q.windows[0].used_percent = 29.0;
        q.windows.push(longer);
        assert_eq!(leader(&s), "codex");
        s[1].quota.as_mut().unwrap().windows[1].resets_at = None;
        assert_eq!(leader(&s), "codex");
    }

    #[test]
    fn low_quota_and_recent_failures_lower_the_rank() {
        let mut s = all();
        s[0] = used(s[0].clone(), 95.0);
        let p = plan(
            &want(Action::Ask),
            &s,
            &Config::default(),
            &Project::default(),
            &|id| id == "claude",
        );
        assert_eq!(ids(&p.unwrap()), ["agy", "codex", "claude"]);
    }

    #[test]
    fn every_candidate_says_why_it_runs_waits_or_not() {
        let mut s = all();
        s[0] = used(s[0].clone(), 95.0);
        s[1].program = None;
        let p = go(&want(Action::Ask), &s).unwrap();
        let line = |c: &Candidate| (c.provider.clone(), c.outcome, c.reasons.join("; "));
        let seen: Vec<_> = p.candidates(0, &[]).iter().map(line).collect();
        assert_eq!(seen[0].1, Outcome::Chosen);
        assert!(
            seen[0].2.contains("left out unless named: gemini-argon"),
            "{seen:?}"
        );
        assert_eq!(seen[1].1, Outcome::Fallback);
        assert!(
            seen[1]
                .2
                .contains("5% of weekly left; little of its plan is left"),
            "{seen:?}"
        );
        assert_eq!(
            seen[2],
            (
                "claude".into(),
                Outcome::Skipped,
                "claude is not installed".into()
            )
        );
        // The run moved on to the fallback after the first failed.
        let failed = Attempt {
            provider: "agy".into(),
            model: None,
            error: Failure::new(FailureKind::RateLimited, "busy"),
        };
        let moved = p.candidates(1, std::slice::from_ref(&failed));
        assert_eq!(
            (moved[0].outcome, moved[0].kind),
            (Outcome::Tried, Some(FailureKind::RateLimited))
        );
        assert_eq!(moved[0].reasons, ["busy"]);
        let long = Attempt {
            error: Failure::new(FailureKind::RateLimited, "x".repeat(500)),
            ..failed
        };
        assert_eq!(p.candidates(1, &[long])[0].reasons[0].len(), 160);
        assert_eq!(p.candidates(1, &[])[0].reasons, ["not run"]);
        assert_eq!(
            (moved[1].outcome, &moved[1].reasons[..]),
            (
                Outcome::Chosen,
                &seen[1].2.split("; ").map(String::from).collect::<Vec<_>>()[..]
            )
        );

        // Past `max_fallbacks` is a reason too, and not one of the run's notes.
        let mut cfg = Config::default();
        cfg.limits.max_fallbacks = 0;
        let p = plan(&want(Action::Ask), &s, &cfg, &Project::default(), &|_| {
            false
        })
        .unwrap();
        assert_eq!(ids(&p), ["agy"]);
        let last = p.candidates(0, &[]).pop().unwrap();
        assert_eq!(
            (last.provider.as_str(), last.kind),
            ("codex", Some(FailureKind::LimitReached))
        );
        assert_eq!(
            last.reasons,
            ["codex comes after the 0 fallbacks that max_fallbacks allows"]
        );
        assert_eq!(p.excluded.len(), 1);

        // A capability the adapter lacks names itself.
        let mut w = want(Action::Delegate);
        w.mode = Mode::Write;
        let s = [all().remove(0), status("pi", "pi", &["gpt"])];
        let p = super::plan(
            &w,
            &["pi", "codex"],
            &s,
            &Config::default(),
            &Project::default(),
            &|_| false,
            None,
        );
        let skipped = &p.unwrap().excluded[0];
        assert_eq!(
            skipped.reason.message,
            "pi runs read-only here: OMS does not write with it"
        );
    }

    #[test]
    fn a_project_can_only_narrow_the_choice() {
        let deny = Project {
            deny_providers: vec!["agy".into(), "claude".into()],
            ..Project::default()
        };
        let p = plan(
            &want(Action::Ask),
            &all(),
            &Config::default(),
            &deny,
            &|_| false,
        )
        .unwrap();
        assert_eq!(ids(&p), ["codex"]);
    }

    #[test]
    fn remaining_quota_and_its_reset_steer_easy_work_only() {
        let at = |s: &Status, percent: f64, hours: i64| {
            let mut s = used(s.clone(), percent);
            s.quota.as_mut().unwrap().windows[0].resets_at = Some(crate::now() + hours * 3600 - 60);
            s
        };
        let a = all();
        // The main model's plan is short, and agy's window is about to reset.
        let s = [at(&a[0], 85.0, 4), at(&a[1], 25.0, 2), at(&a[2], 10.0, 1)];
        let w = |action| Want {
            main_provider: Some("openai-codex"),
            ..want(action)
        };
        let explore = go(&w(Action::Delegate), &s).unwrap();
        assert_eq!(ids(&explore), ["agy", "claude", "codex"]);
        let why = explore.choices[0].reasons.join("; ");
        assert!(
            why.contains("chosen by OMS") && why.contains("90% of weekly left"),
            "{why}"
        );
        let review = go(&w(Action::Review), &s).unwrap();
        assert_eq!(ids(&review), ["agy", "claude", "codex"]);
        let deep = Want {
            profile: Profile::Deep,
            profile_named: true,
            ..w(Action::Review)
        };
        assert_eq!(ids(&go(&deep, &s).unwrap()), ["claude", "agy", "codex"]);
        // A reset cannot turn an unreliable reading into positive evidence.
        for (kept, age) in [(true, 0), (false, billing::FRESH + 1), (false, -3600)] {
            let mut uncertain = s.clone();
            let quota = uncertain[2].quota.as_mut().unwrap();
            quota.kept = kept;
            quota.observed_at -= age;
            let plan = go(&w(Action::Delegate), &uncertain).unwrap();
            assert_eq!(ids(&plan)[0], "claude", "kept={kept}, age={age}");
        }
        let hard = Want {
            profile: Profile::Deep,
            ..w(Action::Delegate)
        };
        assert_eq!(ids(&go(&hard, &s).unwrap())[0], "codex");
        // A named provider that is spent is an answer, not a reason to switch.
        let named = Want {
            provider: Some("claude"),
            ..w(Action::Ask)
        };
        let error = go(&named, &[at(&a[1], 100.0, 5)]).unwrap_err();
        assert_eq!(error.kind, FailureKind::QuotaExhausted);
        assert!(error.message.contains("leave the provider out"), "{error}");
        assert!(error.message.contains("resets in 5h"), "{error}");
    }

    fn agy_with_groups(gemini_used: f64, third_party_used: f64) -> Status {
        let mut s = status(
            "agy",
            "google",
            &["gemini-4-neon", "claude-opus-5-5", "claude-sonnet-5-5"],
        );
        for m in &mut s.models {
            m.quota_group = Some(
                if m.id.starts_with("gemini") {
                    "gemini"
                } else {
                    "3p"
                }
                .into(),
            );
            m.default_effort = Some("medium".into());
        }
        let window = |group: &str, used| Window {
            id: format!("{group}-weekly"),
            group: Some(group.into()),
            used_percent: used,
            resets_at: Some(crate::now() + 86_400),
        };
        s.quota = Some(Quota {
            windows: vec![
                window("gemini", gemini_used),
                window("3p", third_party_used),
            ],
            overage: crate::quota::Overage::Unknown,
            observed_at: crate::now(),
            source: "test".into(),
            kept: false,
        });
        s
    }

    fn agy_only(w: &Want<'_>, s: Status) -> Plan {
        let w = Want {
            provider: Some("agy"),
            ..w.clone()
        };
        go(&w, &[s]).unwrap()
    }

    #[test]
    fn agy_claude_is_chosen_when_its_gemini_allowance_is_spent_and_not_otherwise() {
        let ask = want(Action::Ask);
        let fine = agy_only(&ask, agy_with_groups(10.0, 0.0));
        assert_eq!(fine.choices[0].model.id, "gemini-4-neon");
        let spent = agy_only(&ask, agy_with_groups(100.0, 9.0));
        assert_eq!(spent.choices[0].model.id, "claude-sonnet-5-5");
        assert_eq!(spent.choices[0].effort.as_deref(), Some("medium"));
        // An absent or expired third-party reading is not evidence of room.
        for absent in [true, false] {
            let mut partial = agy_with_groups(96.0, 0.0);
            let quota = partial.quota.as_mut().unwrap();
            if absent {
                quota.windows.pop();
            } else {
                quota.windows[1].resets_at = Some(crate::now() - 1);
            }
            assert_eq!(agy_only(&ask, partial).choices[0].model.id, "gemini-4-neon");
        }
        // Both spent: nothing else to turn to, so Gemini stays the pick.
        let both = go(
            &Want {
                provider: Some("agy"),
                ..ask.clone()
            },
            &[agy_with_groups(100.0, 100.0)],
        );
        assert!(both.is_err() || both.unwrap().choices[0].model.id == "gemini-4-neon");
        let deep = Want {
            profile: Profile::Deep,
            ..ask
        };
        assert_eq!(
            agy_only(&deep, agy_with_groups(99.0, 0.0)).choices[0]
                .model
                .id,
            "claude-opus-5-5"
        );
    }

    /// Pi with a plan model and a model on this computer that worked before and answers.
    fn with_local() -> Vec<Status> {
        let mut pi = status(
            "pi",
            "multiple",
            &["openai-codex/gpt-9-luna", "vllm/qwen-9"],
        );
        pi.models[1] = ModelInfo {
            billing: Some(Billing::Local),
            execution_location: Some(crate::provider::Location::Local),
            context_window: Some(65_536),
            last_verified_at: Some(crate::now() - 7200),
            endpoint: Some("http://127.0.0.1:8000/v1".into()),
            health: Some(crate::provider::Health {
                up: true,
                why: None,
                checked_at: crate::now() - 5,
            }),
            ..pi.models[1].clone()
        };
        pi.capabilities.set(Capability::Write, Support::Supported);
        let mut s = all();
        s.push(pi);
        s
    }

    #[test]
    fn a_local_model_without_medium_uses_low_only_for_fresh_lookups() {
        let mut m = with_local().pop().unwrap().models.remove(1);
        m.efforts = vec!["low".into(), "high".into()];
        m.default_effort = None;
        let pick = |w: &Want<'_>, m: &ModelInfo| {
            pick_effort(w, m, Preference::PreferLocal, &mut Vec::new())
        };
        let mut w = want(Action::Ask);
        w.mode = Mode::ReadOnly;
        w.profile = Profile::Balanced;
        assert_eq!(pick(&w, &m).unwrap().as_deref(), Some("low"));
        w.resume = true;
        assert_eq!(pick(&w, &m).unwrap().as_deref(), Some("high"));
        w.resume = false;
        w.action = Action::Review;
        assert_eq!(pick(&w, &m).unwrap().as_deref(), Some("high"));
        w.effort = Some("medium");
        assert!(pick(&w, &m).is_err());
        w.effort = None;
        m.efforts.push("medium".into());
        assert_eq!(pick(&w, &m).unwrap().as_deref(), Some("medium"));
    }

    #[test]
    fn preference_does_not_grant_experience_or_override_context() {
        let mut statuses = with_local();
        let now = crate::now();
        for action in [
            Action::Review,
            Action::Delegate,
            Action::Verify,
            Action::Ask,
        ] {
            let mut w = Want {
                local: Some("pi"),
                requirements: Requirements {
                    preference: Some(Preference::PreferLocal),
                    ..Default::default()
                },
                mode: if matches!(action, Action::Delegate | Action::Verify) {
                    Mode::Write
                } else {
                    Mode::ReadOnly
                },
                profile_named: true,
                profile: if action == Action::Delegate {
                    Profile::Balanced
                } else {
                    Profile::Deep
                },
                diff_bytes: Some(if action == Action::Review { 48_000 } else { 0 }),
                ..want(action)
            };
            statuses.last_mut().unwrap().models[1].observed = Default::default();
            assert!(!ids(&go(&w, &statuses).unwrap()).contains(&"pi"));
            let observed = &mut statuses.last_mut().unwrap().models[1].observed;
            observed.tools = Some(now);
            observed.reviewed = Some(now);
            observed.checked_patch = Some(now);
            observed.verified = Some(now);
            let plan = go(&w, &statuses).unwrap();
            assert_eq!(ids(&plan)[0], "pi", "{plan:?}");
            w.requirements.preference = None;
            let balanced = go(&w, &statuses).unwrap();
            assert_eq!(ids(&balanced).last(), Some(&"pi"));
        }
    }

    #[test]
    fn local_without_matching_observations_takes_only_light_work_unnamed() {
        let s = with_local();
        let old: Preference = serde_json::from_str("\"conserve-subscription\"").unwrap();
        assert_eq!(old, Preference::PreferLocal);
        // Plans only: the local model is neither a choice nor a fallback, even by name.
        let mut plans = Want {
            local: Some("pi"),
            profile: Profile::Fast,
            ..want(Action::Ask)
        };
        plans.requirements.preference = Some(Preference::SubscriptionOnly);
        assert_eq!(ids(&go(&plans, &s).unwrap()), ["codex", "claude", "agy"]);
        plans.provider = Some("pi");
        plans.model = Some("vllm/qwen-9");
        let refused = go(&plans, &s).unwrap_err();
        assert_eq!(refused.kind, FailureKind::BillingBlocked, "{refused}");
        let light = |w: Want<'static>| Want {
            local: Some("pi"),
            ..w
        };
        let fast = |action| {
            light(Want {
                profile: Profile::Fast,
                profile_named: true,
                ..want(action)
            })
        };
        // Fast work: first, and it says why.
        let p = go(&fast(Action::Ask), &s).unwrap();
        assert_eq!(ids(&p), ["pi", "codex", "claude"]);
        assert_eq!(p.choices[0].model.id, "vllm/qwen-9");
        // Even when the same Pi login already contributed a subscription candidate.
        let mut pi_first = Config {
            order: vec!["pi".into(), "codex".into()],
            ..Config::default()
        };
        pi_first.providers.entry("pi".into()).or_default().fast = Some(vec!["luna".into()]);
        let mut prefer = fast(Action::Ask);
        prefer.requirements.preference = Some(Preference::PreferLocal);
        let p_same = plan(&prefer, &s, &pi_first, &Project::default(), &|_| false).unwrap();
        assert_eq!(p_same.choices[0].model.id, "vllm/qwen-9");
        assert_eq!(p_same.choices[1].model.id, "openai-codex/gpt-9-luna");
        let why = p.choices[0].reasons.join("; ");
        assert!(
            why.contains("local: up, verified 2h ago, a read-only question"),
            "{why}"
        );
        assert!(why.contains("ranks first for fast work"), "{why}");
        // An eligible second server remains reachable if the first is busy.
        let mut two = s.clone();
        let models = &mut two.last_mut().unwrap().models;
        let mut alternative = models[1].clone();
        alternative.id = "other/model".into();
        alternative.endpoint = Some("http://127.0.0.1:9001/v1".into());
        models.push(alternative);
        let mut strict = fast(Action::Ask);
        strict.requirements.preference = Some(Preference::LocalOnly);
        let routes = go(&strict, &two).unwrap();
        assert_eq!(ids(&routes), ["pi", "pi"]);
        assert_eq!(routes.choices[1].model.id, "other/model");
        let mut cold = two.clone();
        cold.last_mut().unwrap().models[1].last_verified_at = None;
        let ranked = go(&strict, &cold).unwrap();
        assert_eq!(ranked.choices[0].model.id, "other/model");
        assert_eq!(ranked.choices[0].timeout_secs(300), 300);
        assert_eq!(ranked.choices[1].timeout_secs(300), 60);
        assert_eq!(ranked.choices[1].timeout_secs(15), 15);
        assert_ne!(
            routes.choices[0].identity(two.last().unwrap()),
            routes.choices[1].identity(two.last().unwrap())
        );
        let models = &mut two.last_mut().unwrap().models;
        let mut third = models[1].clone();
        third.id = "another/model".into();
        models.push(third);
        let mut soft = fast(Action::Ask);
        soft.requirements.preference = Some(Preference::PreferLocal);
        let plan_with_plans = go(&soft, &two).unwrap();
        assert_eq!(ids(&plan_with_plans), ["pi", "pi", "codex"]);
        let attempts = [FailureKind::LimitReached, FailureKind::TransportError]
            .into_iter()
            .enumerate()
            .map(|(i, kind)| Attempt {
                provider: "pi".into(),
                model: Some(plan_with_plans.choices[i].model.id.clone()),
                error: Failure::new(kind, "busy or down"),
            })
            .collect::<Vec<_>>();
        let rows = plan_with_plans.candidates(2, &attempts);
        assert_eq!(rows[0].kind, Some(FailureKind::LimitReached));
        assert_eq!(rows[1].kind, Some(FailureKind::TransportError));
        assert_eq!(ids(&go(&strict, &two).unwrap()), ["pi", "pi", "pi"]);
        // Other light work: the fallback, past `max_fallbacks` too.
        let p = go(&light(want(Action::Ask)), &s).unwrap();
        assert_eq!(ids(&p), ["codex", "claude", "agy", "pi"]);
        let mut limited = Config::default();
        limited.limits.max_fallbacks = 1;
        let short = plan(
            &light(want(Action::Ask)),
            &s,
            &limited,
            &Project::default(),
            &|_| false,
        )
        .unwrap();
        assert_eq!(ids(&short), ["codex", "claude", "pi"]);
        assert_eq!(short.peers, 2, "the local last resort uses server slots");
        let small = light(Want {
            diff_bytes: Some(19_000),
            ..want(Action::Review)
        });
        assert_eq!(ids(&go(&small, &s).unwrap()).last(), Some(&"pi"));
        // With every plan spent it is the one that runs, instead of a wait for a reset.
        let mut spent = s.clone();
        for st in &mut spent[..3] {
            *st = used(st.clone(), 100.0);
        }
        assert_eq!(ids(&go(&light(want(Action::Ask)), &spent).unwrap()), ["pi"]);
        // `stop` still stops.
        let mut cfg = Config::default();
        cfg.billing.on_quota_exhausted = OnExhausted::Stop;
        let stop = plan(
            &light(want(Action::Ask)),
            &spent,
            &cfg,
            &Project::default(),
            &|_| false,
        );
        assert_eq!(stop.unwrap_err().kind, FailureKind::QuotaExhausted);
        // No fallbacks means none, this one included.
        let mut cfg = Config::default();
        cfg.limits.max_fallbacks = 0;
        let one = plan(
            &light(want(Action::Ask)),
            &s,
            &cfg,
            &Project::default(),
            &|_| false,
        );
        assert_eq!(ids(&one.unwrap()), ["codex"]);
        // A failure lowers it like any other.
        let p = plan(
            &fast(Action::Ask),
            &s,
            &Config::default(),
            &Project::default(),
            &|id| id == "pi",
        );
        assert_eq!(ids(&p.unwrap()).last(), Some(&"pi"));

        let skipped = |w: Want<'static>, s: &[Status]| {
            let p = go(&w, s).unwrap();
            assert!(!ids(&p).contains(&"pi"), "{:?}", ids(&p));
            let last = p.candidates(0, &[]).pop().unwrap();
            assert_eq!(last.provider, "pi");
            last.reasons.join("; ")
        };
        let deep = light(Want {
            profile: Profile::Deep,
            profile_named: true,
            diff_bytes: Some(10),
            ..want(Action::Review)
        });
        assert!(skipped(deep, &s).contains("no recent review with tools"));
        let large = light(Want {
            diff_bytes: Some(20_000),
            ..want(Action::Review)
        });
        assert!(skipped(large, &s).contains("no recent review with tools"));
        let write = light(Want {
            mode: Mode::Write,
            ..want(Action::Delegate)
        });
        assert!(skipped(write, &s).contains("no recent patch with a passing check"));
        let fast_write = Want {
            mode: Mode::Write,
            ..fast(Action::Delegate)
        };
        assert!(skipped(fast_write.clone(), &s).contains("no recent patch with a passing check"));
        let mut checked = s.clone();
        let seen = &mut checked.last_mut().unwrap().models[1].observed;
        seen.checked_patch = Some(crate::now());
        seen.tools = Some(crate::now());
        assert_eq!(ids(&go(&fast_write, &checked).unwrap())[0], "pi");
        assert!(skipped(light(want(Action::Verify)), &s).contains("no recent verification run"));
        let huge = Want {
            task_bytes: 200_000,
            ..fast(Action::Ask)
        };
        assert!(
            skipped(huge, &s).contains("about 50000 tokens, takes more than half of its 65536")
        );
        // With no plan left the refusal names a local model that would take it by name,
        // also one never used, but not one that is down.
        let write = Want {
            mode: Mode::Write,
            ..want(Action::Delegate)
        };
        for (used_before, up) in [(true, true), (false, true), (true, false)] {
            let mut only = spent.clone();
            let model = &mut only[3].models[1];
            model.last_verified_at = model.last_verified_at.filter(|_| used_before);
            model.health.as_mut().unwrap().up = up;
            let refused = go(&light(write.clone()), &only).unwrap_err();
            assert_eq!(refused.kind, FailureKind::QuotaExhausted, "{refused}");
            let said = "It can go to provider `pi` with model `vllm/qwen-9` if both are named";
            assert_eq!(refused.message.contains(said), up, "{refused}");
            assert!(
                refused.message.contains("; pi: local models: "),
                "{refused}"
            );
            // Where the session switched Pi to another account, `pi` would not reach it.
            let elsewhere = Want {
                local_named: false,
                ..light(write.clone())
            };
            let refused = go(&elsewhere, &only).unwrap_err();
            assert!(!refused.message.contains("It can go to"), "{refused}");
        }
        let mut down = s.clone();
        down[3].models[1].health = Some(crate::provider::Health {
            up: false,
            why: Some("connection refused".into()),
            checked_at: crate::now(),
        });
        let why = skipped(fast(Action::Ask), &down);
        assert!(
            why.contains("vllm/qwen-9: down (connection refused)"),
            "{why}"
        );
        let mut new = s.clone();
        new[3].models[1].last_verified_at = None;
        // Only the request itself can ask for a first try, not the config, and only here.
        let mut cfg = Config::default();
        cfg.routing.preference = Preference::PreferLocal;
        for (w, at, outcome, said) in [
            (
                &fast(Action::Ask),
                Location::Local,
                Outcome::Skipped,
                "it runs only when named",
            ),
            (
                &soft,
                Location::Local,
                Outcome::Chosen,
                "first read-only trial",
            ),
            (
                &soft,
                Location::Remote,
                Outcome::Skipped,
                "name it once if remote execution is permitted",
            ),
        ] {
            new[3].models[1].execution_location = Some(at);
            let p = plan(w, &new, &cfg, &Project::default(), &|_| false).unwrap();
            let rows = p.candidates(0, &[]);
            let pi = rows.iter().find(|c| c.provider == "pi").unwrap();
            assert_eq!(pi.outcome, outcome, "{pi:?}");
            assert!(pi.reasons.join("; ").contains(said), "{pi:?}");
        }
        // Off, or a provider named: as before.
        let off = Want {
            local: None,
            local_named: true,
            ..fast(Action::Ask)
        };
        assert_eq!(ids(&go(&off, &s).unwrap()), ["codex", "claude", "agy"]);
        let named = Want {
            provider: Some("claude"),
            ..fast(Action::Ask)
        };
        assert_eq!(ids(&go(&named, &s).unwrap()), ["claude"]);
    }

    #[test]
    fn one_request_ranks_and_explains_over_one_reading_of_the_ledger() {
        use crate::types::{RunRecord, RunStatus, Verdict};
        use crate::usage::{self, Recent};
        let top = std::env::temp_dir().join(format!(
            "oms-recent-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        std::fs::create_dir(&top).unwrap();
        let store = crate::store::Store::open(&top.join("state")).unwrap();
        let s = all();
        let w = want(Action::Delegate);
        let over = |w: &Want<'_>, recent: &Recent| {
            let ids = w.provider.map_or(vec!["codex", "claude"], |id| vec![id]);
            let (cfg, project) = (Config::default(), Project::default());
            super::plan(w, &ids, &s, &cfg, &project, &|_| false, Some(recent)).unwrap()
        };
        let fresh = || Recent::new(&store, w.action, w.mode, None);
        let first = over(&w, &fresh());
        assert_eq!(ids(&first), ["codex", "claude"]);

        // A named provider needs no ranking, so nothing is read yet.
        let recent = fresh();
        let named = Want {
            provider: Some("codex"),
            ..want(Action::Delegate)
        };
        over(&named, &recent);
        for choice in &first.choices {
            let verdict = match choice.provider.as_str() {
                "claude" => Verdict::Accepted,
                _ => Verdict::Rejected,
            };
            for n in 0..8 {
                let id = format!("{}-{n}", choice.provider);
                let mut run = RunRecord::new(id, w.action, w.mode, "task".into(), "/tmp".into());
                run.provider = Some(choice.provider.clone());
                run.model = Some(choice.model.id.clone());
                run.served_model = run.model.clone();
                run.status = RunStatus::Succeeded;
                run.finished_at = Some(run.created_at);
                usage::ran(&store, &run, &choice.provider);
                usage::judged(&store, &run.id, verdict);
            }
        }
        assert_eq!(ids(&over(&w, &recent)), ["claude", "codex"]);
        // What was accepted outweighs a short plan only where quality comes first.
        let mut short = s.clone();
        short[1] = used(short[1].clone(), 75.0);
        for (preference, first) in [
            (Preference::Balanced, "codex"),
            (Preference::QualityFirst, "claude"),
        ] {
            let mut w = w.clone();
            w.requirements.preference = Some(preference);
            let (cfg, project) = (Config::default(), Project::default());
            let order = ["codex", "claude"];
            let p = super::plan(
                &w,
                &order,
                &short,
                &cfg,
                &project,
                &|_| false,
                Some(&recent),
            );
            assert_eq!(ids(&p.unwrap())[0], first, "{preference:?}");
        }

        // Ranked once, the view no longer needs the ledger; another request does.
        std::fs::remove_file(store.usage().join("runs.jsonl")).unwrap();
        assert_eq!(ids(&over(&w, &recent)), ["claude", "codex"]);
        let (costs, evidence) = (usage::costs(&recent), recent.evidence());
        for (choice, yes) in first.choices.iter().zip([0, 8]) {
            let key = choice.route_key();
            assert!(costs[&key].starts_with("28d: n=8"), "{}", costs[&key]);
            assert_eq!((evidence[&key].runs, evidence[&key].adopted.yes), (8, yes));
        }
        assert_eq!(ids(&over(&w, &fresh())), ["codex", "claude"]);

        // A floating alias meets the runs of the release its label names.
        let mut choice = first.choices[1].clone();
        choice.model.id = "opus".into();
        choice.model.alias_version = Some("9.2".into());
        let mut run = RunRecord::new("a".into(), w.action, w.mode, "task".into(), "/tmp".into());
        run.provider = Some(choice.provider.clone());
        run.model = Some("opus".into());
        run.served_model = Some("claude-opus-9-2".into());
        run.status = RunStatus::Succeeded;
        run.finished_at = Some(run.created_at);
        usage::ran(&store, &run, "claude");
        assert!(usage::costs(&fresh()).contains_key(&choice.route_key()));
        // A requested large window and a base-only report do not establish
        // which variant served. Don't poison either outcome history.
        let plain = choice.route_key();
        let large = (plain.0.clone(), format!("{}[1m]", plain.1), None);
        run.model = Some(large.1.clone());
        for n in 0..8 {
            run.id = format!("ambiguous-{n}");
            usage::ran(&store, &run, "claude");
            usage::judged(&store, &run.id, Verdict::Rejected);
        }
        let snapshot = fresh();
        let seen = snapshot.evidence();
        assert!(seen.values().all(|e| e.adopted.of == 0));
        assert_eq!(seen[&plain].runs, 1);
        for (id, name) in [
            ("absent", None),
            ("unsafe", Some("/private/model")),
            ("confirmed", Some(large.1.as_str())),
        ] {
            run.id = id.into();
            run.served_model = name.map(String::from);
            usage::ran(&store, &run, "claude");
            usage::judged(&store, id, Verdict::Accepted);
        }
        let snapshot = fresh();
        let seen = &snapshot.evidence()[&large];
        assert_eq!((seen.succeeded, seen.unconfirmed_selections), (11, 10));
        assert_eq!((seen.adopted.of, seen.adopted.yes), (1, 1));
        assert_eq!(seen.partial_or_replaced.of, 1);
        run.id = "another".into();
        run.served_model = Some("claude-sonnet-8-1".into());
        usage::ran(&store, &run, "claude");
        usage::judged(&store, &run.id, Verdict::Rejected);
        let other = (plain.0, "claude-sonnet-8-1".into(), None);
        assert_eq!(fresh().evidence()[&other].adopted.of, 1);
        assert!(
            !std::fs::read_to_string(store.usage().join("runs.jsonl"))
                .unwrap()
                .contains("/private/")
        );
        let _ = std::fs::remove_dir_all(top);
    }

    #[test]
    fn a_queued_writer_rechecks_the_exact_route_not_the_new_default() {
        let before = all().remove(0);
        let w = Want {
            mode: Mode::Write,
            provider: Some("codex"),
            ..want(Action::Delegate)
        };
        let choice = go(&w, std::slice::from_ref(&before))
            .unwrap()
            .choices
            .remove(0);
        let check = |s: &Status| {
            choice.recheck(
                w.clone(),
                &before,
                s,
                &Config::default(),
                &Project::default(),
                false,
            )
        };
        let mut fresh = before.clone();
        fresh.models.reverse();
        check(&fresh).unwrap();
        let mut retired = fresh.clone();
        for model in &mut retired.models {
            model.behind_origin = true;
        }
        assert_eq!(
            check(&retired).unwrap_err().kind,
            FailureKind::UnsupportedModel
        );
        let mut relabelled = before.clone();
        let mut previous = choice.identity(&before);
        for version in ["9.2", "9.3"] {
            for model in &mut relabelled.models {
                model.alias_version = Some(version.into());
            }
            let next = go(&w, std::slice::from_ref(&relabelled))
                .unwrap()
                .choices
                .remove(0);
            let id = next.identity(&relabelled);
            assert_ne!(previous, id);
            previous = id;
            assert_eq!(
                check(&relabelled).unwrap_err().kind,
                FailureKind::InvalidRequest
            );
        }
        fresh.models.retain(|m| m.id != choice.model.id);
        assert_eq!(
            check(&fresh).unwrap_err().kind,
            FailureKind::UnsupportedModel
        );
        let mut fresh = before.clone();
        fresh
            .capabilities
            .set(Capability::Write, Support::Unavailable);
        assert_eq!(
            check(&fresh).unwrap_err().kind,
            FailureKind::PermissionDenied
        );
        let mut fresh = before.clone();
        fresh.account = Some("different".into());
        assert_eq!(check(&fresh).unwrap_err().kind, FailureKind::BillingBlocked);
        // A stale route is refused too, but it is no billing matter.
        let stale = |change: fn(&mut Status), what: &str| {
            let mut fresh = before.clone();
            change(&mut fresh);
            let e = check(&fresh).unwrap_err();
            assert_eq!(e.kind, FailureKind::InvalidRequest, "{e}");
            assert!(e.message.contains(what), "{e}");
        };
        stale(
            |s| s.program = Some("/other/codex".into()),
            "its CLI changed",
        );
        stale(
            |s| {
                s.models
                    .iter_mut()
                    .for_each(|m| m.endpoint = Some("x".into()));
            },
            "endpoint",
        );
        stale(
            |s| {
                s.models
                    .iter_mut()
                    .for_each(|m| m.quota_group = Some("other".into()));
            },
            "limits",
        );
    }

    #[test]
    fn a_review_by_a_claude_main_ranks_agy_claude_below_another_vendor() {
        let w = Want {
            main_provider: Some("claude"),
            ..want(Action::Review)
        };
        let mut s = all();
        s[2] = agy_with_groups(100.0, 0.0);
        let p = go(&w, &s).unwrap();
        let at = |id| ids(&p).iter().position(|x| *x == id).unwrap();
        assert_eq!(p.choices[at("agy")].model.id, "claude-sonnet-5-5");
        assert!(at("codex") < at("agy"), "{:?}", ids(&p));
    }
}
