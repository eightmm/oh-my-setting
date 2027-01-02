//! Login readings, routing and waiting for subscription resets.

use super::{Cached, Call, Manager, Notice, Observations, PARK_LIMIT, lock, together};
use crate::config::{Login, Project};
use crate::provider::{Auth, Billing, Capability, Kind, ModelInfo, Observed, Status};
use crate::quota::Overage;
use crate::routing::{Plan, Want};
use crate::types::{
    Action, Failure, FailureKind, Mode, Preference, Result, RunRecord, RunRequest, RunStatus,
};
use crate::usage::Recent;
use crate::{billing, cache, catalog, routing, scrub, served, workspace};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const STATUS_TTL: i64 = 300;
/// How long a good reading stands in for ones that failed. Usage only rises, but by
/// little in this time, and the margins before credits stay as they are.
const KEPT: i64 = 900;
/// How the note of a reading that stands in begins.
const STANDS: &str = "this reading failed (";

/// Whether a session may answer with a reading it holds, asked at `asked`.
fn reusable(s: &Status, failed: u32, asked: i64) -> bool {
    let unsure = s.installed() && (s.billing == Billing::Unknown || s.auth == Auth::Unknown);
    (0..=keep_for(failed, unsure)).contains(&asked.saturating_sub(s.checked_at))
        && s.quota.as_ref().is_none_or(|q| {
            q.observed_at <= asked && (!q.kept || asked.saturating_sub(q.observed_at) < KEPT)
        })
}

/// Seconds a session keeps a reading: an inconclusive one is worth repeating soon;
/// limits that keep failing (`failed` readings in a row), less and less often.
fn keep_for(failed: u32, unsure: bool) -> i64 {
    match failed {
        0 if unsure => 15,
        0 => STATUS_TTL,
        1 => 15,
        2 => 60,
        _ => STATUS_TTL,
    }
}

/// Seconds the limits of `s` may still stand in for a reading that failed.
fn kept_for(s: &Status) -> i64 {
    let now = crate::now();
    s.quota
        .as_ref()
        .filter(|q| q.observed_at <= now)
        .map_or(0, |q| KEPT - now.saturating_sub(q.observed_at))
}

/// How often one run waits for a reset before it fails with the refusal.
const PARKS: u32 = 3;
/// The login whose models on the user's computers OMS may pick unnamed.
const LOCAL_LOGIN: &str = "pi";

/// Filter before any network health probe. A second endpoint with the same
/// Pi selector cannot safely be disambiguated by removing it from the list.
fn restrict_to_host(statuses: &mut [Status]) -> Result<()> {
    for s in statuses {
        let mut ids = std::collections::HashMap::new();
        for m in &s.models {
            *ids.entry(&m.id).or_insert(0usize) += 1;
        }
        if s.models.iter().any(|m| m.on_this_host() && ids[&m.id] > 1) {
            return Err(Failure::invalid("local-only: ambiguous Pi model ID"));
        }
        s.models.retain(ModelInfo::on_this_host);
    }
    Ok(())
}

impl Observations {
    /// A successful run counts for the model it asked for, unless another one served it.
    pub(super) fn note(&mut self, run: &RunRecord, end: i64) {
        let (Some(login), Some(model)) = (&run.provider, &run.model) else {
            return;
        };
        let served = run.served_model.as_deref();
        let other = |s| served::check(model, s) != served::Served::Same;
        // Old successes prove nothing about today's local catalog.
        let old = run.endpoint.is_some() && run.local_config.is_none();
        if run.served_mismatch || served.is_some_and(other) || old {
            return;
        }
        let key = (login.clone(), model.clone(), run.local_config.clone());
        let seen = self.models.entry(key).or_default();
        let seen = seen.entry(served.map(served::normalize)).or_default();
        seen.record(run, end);
    }

    /// What runs showed of the model that this catalog entry stands for now.
    fn of(&self, login: &str, model: &ModelInfo) -> Option<Observed> {
        let key = (login.into(), model.id.clone(), model.local_config());
        let seen = self.models.get(&key)?.iter();
        let moved = |s: &Option<String>| s.as_ref().is_some_and(|s| catalog::moved_from(model, s));
        seen.filter(|(served, _)| !moved(served))
            .map(|(_, seen)| *seen)
            .reduce(Observed::latest)
    }
}

impl Manager {
    /// Every login by its id, the CLIs' own ones first.
    pub fn ids(&self) -> Vec<&str> {
        self.logins.iter().map(|(l, _)| l.id.as_str()).collect()
    }

    /// The longest a reading of this login may take.
    pub fn read_limit(&self, id: &str) -> Duration {
        self.login(id)
            .map_or(Duration::from_secs(31), |(l, _)| l.kind.read_limit())
    }

    pub(super) fn login(&self, id: &str) -> Option<&(Login, Cached)> {
        self.logins.iter().find(|(l, _)| l.id == id)
    }

    /// The saved reading alone, without rebuilding model observations or probing a CLI.
    pub(crate) fn saved_login(&self, login: &Login) -> Option<cache::Reading<Status>> {
        let key = billing::probe_key(&self.cfg, login)?;
        cache::peek(&self.store, &cache::name("provider", &[&key]))
    }

    /// An interactive CLI chooses its own model. Do not assume the cheapest route
    /// will be used, or start it with an unconfirmed identity or a stale plan.
    pub fn check_interactive(&self, id: &str, dir: &Path) -> Result<()> {
        let refused = || {
            Failure::new(
                FailureKind::BillingBlocked,
                format!("{id}: need a recent subscription reading; check `oms status` on the host"),
            )
        };
        let (login, _) = self.login(id).ok_or_else(refused)?;
        let project = Project::load(dir)?;
        let reading = self
            .saved_login(login)
            .filter(|r| r.error.is_none())
            .ok_or_else(refused)?;
        let s = reading.value.ok_or_else(refused)?;
        let age = crate::now().saturating_sub(s.checked_at);
        if s.id != id
            || s.provider != login.kind.id()
            || s.auth != Auth::Ok
            || !(0..=STATUS_TTL).contains(&age)
            || s.standing_in()
            || s.program.is_none()
            || s.program != login.kind.find(&self.cfg)
            || s.billing != Billing::Subscription
            || s.models.is_empty()
            || s.quota
                .as_ref()
                .is_none_or(|q| q.overage != Overage::Disabled)
        {
            return Err(refused());
        }
        for model in &s.models {
            if project.denies(&s.provider, &model.id)
                || billing::source(&s, model) != Billing::Subscription
            {
                return Err(refused());
            }
            billing::admit(&self.cfg, &s, model, false, None)?;
        }
        Ok(())
    }

    /// The last state a session of this user read for a login, without asking its CLI.
    /// Without one only the program is known, and `checked_at` is 0.
    pub fn kept_status(&self, id: &str) -> Option<Status> {
        let (login, _) = self.login(id)?;
        let kept = self.saved_login(login).and_then(|r| r.value);
        let mut status = kept.unwrap_or_else(|| Status {
            provider: login.kind.id().into(),
            program: login.kind.find(&self.cfg),
            checked_at: 0,
            ..Status::new(&login.id, login.kind.vendor())
        });
        crate::catalog::current(&mut status.models);
        status.state = billing::state(&self.cfg, &status);
        self.verify(&mut status);
        Some(status)
    }

    pub(crate) fn refresh_observations(&self) {
        *lock(&self.verified) = None;
    }

    /// Notes on each model when a run of this login on it last succeeded. No CLI is asked.
    fn verify(&self, status: &mut Status) {
        crate::provider::pi::fill_health(&self.store, &mut status.models);
        let mut seen = lock(&self.verified);
        if seen
            .as_ref()
            .is_some_and(|s| s.loaded.elapsed().as_secs() >= 60)
        {
            *seen = None;
        }
        let seen = seen.get_or_insert_with(|| {
            let mut seen = Observations {
                loaded: Instant::now(),
                models: HashMap::new(),
            };
            for run in self.store.list().unwrap_or_default() {
                if let (RunStatus::Succeeded, Some(end)) = (run.status, run.finished_at) {
                    seen.note(&run, end);
                }
            }
            seen
        });
        for model in &mut status.models {
            let found = seen.of(&status.id, model);
            model.observed = found.unwrap_or_default();
            model.last_verified_at = found.map(|f| f.ran);
        }
    }

    /// States of the wanted logins in that order, probed in parallel and reused
    /// while fresh. A provider nobody asks about is never started.
    pub async fn statuses(&self, wanted: &[&str], refresh: bool) -> Vec<Status> {
        let asked = Instant::now();
        let known = wanted.iter().filter_map(|id| self.login(id));
        let mut rows =
            together(known.map(|(login, cached)| self.look(login, cached, asked, refresh))).await;
        // A broker's latest model need not be the maker's latest. Reuse the
        // current catalog or one recent saved reading, never start another CLI.
        if rows
            .iter()
            .any(|s| matches!(s.provider.as_str(), "kiro" | "agy"))
        {
            let now = crate::now();
            let (mut brokers, origins): (Vec<_>, Vec<_>) = rows
                .iter_mut()
                .partition(|s| matches!(s.provider.as_str(), "kiro" | "agy"));
            for (maker, prefix) in [("claude", "claude-"), ("codex", "gpt-")] {
                if !brokers
                    .iter()
                    .any(|s| s.models.iter().any(|m| m.id.starts_with(prefix)))
                {
                    continue;
                }
                let fresh = |s: &Status| {
                    s.provider == maker
                        && (0..=billing::FRESH).contains(&now.saturating_sub(s.checked_at))
                };
                let current = origins.iter().map(|s| &**s).find(|s| fresh(s));
                let saved = if current.is_none() {
                    self.login(maker)
                        .and_then(|(login, _)| self.saved_login(login)?.value)
                        .filter(fresh)
                } else {
                    None
                };
                let Some(origin) = current.or(saved.as_ref()) else {
                    continue;
                };
                for m in brokers
                    .iter_mut()
                    .flat_map(|s| &mut s.models)
                    .filter(|m| m.id.starts_with(prefix))
                {
                    m.behind_origin = crate::catalog::superseded(&m.id, &origin.models);
                }
            }
        }
        rows
    }

    /// Reads side by side the logins of requests that start one after another, so that
    /// each start finds its own and the waits do not add up. One that `wanted` refuses
    /// is not read here either.
    pub(super) async fn read_ahead(&self, asks: &[RunRequest]) {
        let found = asks.iter().filter_map(|ask| self.wanted(ask).ok());
        let mut ids: Vec<&str> = found.flat_map(|(_, ids)| ids).collect();
        ids.sort_unstable();
        ids.dedup();
        self.statuses(&ids, false).await;
    }

    async fn look(&self, login: &Login, cached: &Cached, since: Instant, refresh: bool) -> Status {
        let mut slot = cached.lock().await;
        let failed = self
            .unread
            .lock()
            .unwrap()
            .get(&login.id)
            .copied()
            .unwrap_or(0);
        let fresh = |s: &Status| {
            reusable(s, failed, crate::now())
                // Share only a reading begun after the request, not a failed
                // probe's stand-in stamped at completion.
                && (!refresh || (!s.standing_in() && s.read.is_some_and(|at| at >= since)))
        };
        // A run that ended left its provider's limits changed (`checked_at` 0): ask anew.
        let stale = slot.as_ref().is_some_and(|s| s.checked_at == 0);
        // The last one stays until then: a stopped group gives up its readings midway,
        // and a run at work still watches its plan by what is here.
        let status = match slot.as_mut().filter(|s| fresh(s)) {
            Some(status) => status,
            None => {
                let mut status = self.read(login, refresh || stale).await;
                crate::catalog::current(&mut status.models);
                let mut unread = self.unread.lock().unwrap();
                if status.unread.is_some() || status.standing_in() {
                    *unread.entry(login.id.clone()).or_default() += 1;
                } else {
                    unread.remove(&login.id);
                }
                slot.insert(status)
            }
        };
        status.state = billing::state(&self.cfg, status);
        self.verify(status);
        status.clone()
    }

    /// A new reading, or the one another session of this user took less than
    /// `STATUS_TTL` ago for the same login, program and settings. `ask` reads at
    /// once, and so for every session that asks at that moment.
    async fn read(&self, login: &Login, ask: bool) -> Status {
        let limit = login.kind.probe_limit();
        let most = login.kind.read_limit();
        let secs = limit.as_secs();
        let late = || {
            Failure::new(
                FailureKind::Timeout,
                format!("its CLI did not answer within {secs} s"),
            )
        };
        let attempt = async || {
            let probe = Kind::probe(login, &self.cfg, &self.paths);
            let Ok(mut status) = tokio::time::timeout(limit, probe).await else {
                return Err(late());
            };
            let said = [
                &mut status.version,
                &mut status.plan,
                &mut status.auth_method,
                &mut status.unread,
            ];
            if let Some(quota) = &status.quota {
                crate::usage::read(&self.store, &login.id, quota);
            }
            for text in said.into_iter().flatten().chain(&mut status.notes) {
                *text = scrub::redact(text).into_owned();
                // No address is kept in a file.
                if text.contains('@') {
                    *text = "an address in this note was left out".into();
                }
            }
            if let Some(version) = &status.version {
                let saw = |c: Capability| self.store.recall("verified", &[login.kind.id(), c.id()]);
                status
                    .capabilities
                    .verify(|c| saw(c).as_deref() == Some(version));
            }
            Ok(status)
        };
        // A busy computer or a passing network error: one more try. Then the limits of
        // the last good reading stand in for a while; one that timed out stays in the cache.
        let probe = async |last: Option<Status>| {
            let first = attempt().await;
            let mut got = match first {
                Ok(s) if s.unread.is_none() => return Ok(s),
                _ => attempt().await?,
            };
            // A login that now says it is logged out is a new reading, not a failure.
            if got.unread.is_some()
                && got.auth != Auth::Required
                && let Some(last) = last.filter(|l| kept_for(l) > 0)
                && let Some(quota) = last.quota
            {
                let ago = billing::span(crate::now() - quota.observed_at);
                let why = got.unread.clone().unwrap_or_default();
                got.notes.retain(|n| *n != why);
                got.notes
                    .push(format!("{STANDS}{why}); the one from {ago} ago stands"));
                // What this reading said about credits wins over the older one.
                let overage = got.quota.as_ref().map_or(quota.overage, |q| q.overage);
                got.quota = Some(crate::quota::Quota {
                    kept: true,
                    overage,
                    ..quota
                });
                // Without limits this reading could not tell which of them count for a model.
                for model in got.models.iter_mut().filter(|m| m.quota_group.is_some()) {
                    if let Some(old) = last.models.iter().find(|m| m.id == model.id) {
                        model.quota_group.clone_from(&old.quota_group);
                    }
                }
                // Codex's guard leaves billing unknown where credits could pay unseen.
                let free = !login.kind.reports_overage() || overage == Overage::Disabled;
                if got.billing == Billing::Unknown && free {
                    got.billing = last.billing;
                }
            }
            Ok(got)
        };
        // Only a settled subscription login is taken from another session for minutes;
        // a login that is missing, metered or unclear may be changed any moment.
        let fresh = |s: &Status, age: i64| {
            let settled =
                s.auth == Auth::Ok && s.billing == Billing::Subscription && !s.standing_in();
            age <= if settled { STATUS_TTL } else { 15 }
                && s.quota
                    .as_ref()
                    .is_none_or(|q| q.observed_at <= crate::now())
                && !(s.standing_in() && kept_for(s) <= 0)
        };
        // A command such as `status` asks the CLIs itself, and keeps what it read for
        // the sessions and for `doctor`.
        let ask = ask || self.notices.is_none();
        let key = billing::probe_key(&self.cfg, login);
        let name = key.map(|k| cache::name("provider", &[&k]));
        let (started, clock) = (Instant::now(), crate::millis());
        let shared = match &name {
            // Waiting for another session's reading counts too; a moment more lets a
            // probe of our own that ran out say so in the cache first.
            Some(name) => {
                let shared = cache::shared(&self.store, name, ask, fresh, probe);
                match tokio::time::timeout(most, shared).await {
                    Ok(shared) => shared,
                    Err(_) => {
                        let kept = cache::peek(&self.store, name).and_then(|k| k.value);
                        return self.standing(login, kept, late());
                    }
                }
            }
            None => Err(Failure::invalid("not shared")),
        };
        let mut status = match shared {
            Ok(mut got) if got.error.is_none() && got.value.is_some() => {
                let mut status = got.value.take().expect("checked");
                // The cache keeps whole milliseconds, by which a reading made here would
                // look older than this call, and a run would read its login twice.
                status.read = if got.tried_at >= clock {
                    Some(started)
                } else {
                    Instant::now().checked_sub(got.tried_ago())
                };
                return status;
            }
            // It did not answer, now or a moment ago: no new reading.
            Ok(got) if got.error.is_some() => {
                let why = got.error.clone().expect("checked");
                return self.standing(login, got.value, why);
            }
            _ => match probe(None).await {
                Ok(status) => status,
                Err(why) => return self.late(login, why),
            },
        };
        status.read = Some(started);
        status
    }

    /// A reading that failed: the last good one stands for `KEPT` seconds after it was
    /// read, saying so, and billing is judged on it; after that nothing is known.
    fn standing(&self, login: &Login, kept: Option<Status>, why: Failure) -> Status {
        let Some(mut status) = kept.filter(|s| kept_for(s) > 0) else {
            return self.late(login, why);
        };
        let age = status
            .quota
            .as_ref()
            .map_or(0, |q| crate::now() - q.observed_at);
        let ago = billing::span(age);
        status.notes.retain(|n| !n.starts_with(STANDS));
        status.notes.push(format!(
            "{STANDS}{}); the one from {ago} ago stands",
            why.message
        ));
        status.checked_at = crate::now();
        status.read = Some(Instant::now());
        status.unread = Some(why.message);
        if let Some(quota) = &mut status.quota {
            quota.kept = true;
        }
        status
    }

    /// A CLI that did not answer: nothing known, as after a probe that failed. Its last
    /// reading stays in the cache for `doctor`, but billing is not judged on it.
    fn late(&self, login: &Login, why: Failure) -> Status {
        let mut status = Status {
            provider: login.kind.id().into(),
            program: login.kind.find(&self.cfg),
            checked_at: crate::now(),
            ..Status::new(&login.id, login.kind.vendor())
        };
        if login.account.metered {
            status.billing = Billing::Metered;
        }
        status.unread(why.message);
        status
    }

    /// Answers when the plan has run out during a run, for providers that do not
    /// say so themselves. A reading that fails is tried again, not taken as full.
    pub(super) async fn out_of_plan(&self, call: &Call<'_>) -> Failure {
        let every = self.cfg.billing.recheck_secs.max(1);
        let cached = call.cached;
        loop {
            tokio::time::sleep(Duration::from_secs(every)).await;
            // Serialize the bounded limits probe with this login's other
            // readers. Never overwrite a more recent reading after a race.
            let mut slot = cached.lock().await;
            let Some(status) = slot.as_mut() else {
                continue;
            };
            let Some(last) = &status.quota else { continue };
            if last.overage == Overage::Disabled || self.cfg.billing.allow_credit_overage {
                continue;
            }
            if !(0..every as i64).contains(&crate::now().saturating_sub(last.observed_at)) {
                let limits = Kind::limits(call.login, &self.cfg, &self.paths, call.program);
                let Some(quota) = limits.await else { continue };
                crate::usage::read(&self.store, &call.login.id, &quota);
                status.quota = Some(quota);
            }
            let paid = call.req.consent();
            if let Err(e) = billing::admit(&self.cfg, status, &call.choice.model, false, paid)
                && e.kind == FailureKind::QuotaExhausted
            {
                let text = format!(
                    "stopped: {}. Limits are read every {every} s, so what was used before this \
                     is spent and may include credits",
                    e.message
                );
                return Failure::new(FailureKind::QuotaExhausted, text);
            }
        }
    }

    pub(super) async fn preview(&self, req: &RunRequest) -> Result<(RunRequest, Option<usize>)> {
        let mut req = req.clone();
        if let Some(author) = self.author_of(&mut req).await? {
            let bytes = crate::verify::claim(&author).len();
            return Ok((req, Some(bytes)));
        }
        let mut told = 0;
        if let Some(id) = &req.continue_run {
            let id = id.clone();
            let cwd = crate::directory(&req.cwd)?;
            req.cwd = cwd.display().to_string();
            let old = self.get(&id)?;
            self.at_home(&old, &cwd).await?;
            if let super::admission::Resume::Context = self.resumable(&id, old, &mut req, None)? {
                told = self.context_bytes(&req, &id);
            }
        }
        let diff = match req.action {
            Action::Review => workspace::diff(Path::new(&req.cwd), req.base.as_deref()).await,
            _ => Ok(None),
        };
        let size = diff.map(|d| told.saturating_add(d.map_or(0, |d| d.len())));
        Ok((req, size.ok()))
    }

    /// Explicit discovery is separate from the cheap profile preview. Even when
    /// no automatic route exists, return the reasons and the nameable options.
    pub async fn routes(&self, req: &RunRequest) -> Result<serde_json::Value> {
        self.route_details(req, None).await
    }

    pub(crate) async fn route_details(
        &self,
        req: &RunRequest,
        offset: Option<usize>,
    ) -> Result<serde_json::Value> {
        use serde_json::json;
        const MAX: usize = 256;
        const PAGE: usize = 16;
        let (req, size) = self.preview(req).await?;
        let (ids, wanted) = self.wanted(&req)?;
        let local = self.local(&req, |id| self.kept_status(id), true);
        let only = self.local_only(&req);
        let names = if req.provider.is_some() {
            wanted.clone()
        } else if only {
            vec![LOCAL_LOGIN]
        } else {
            self.ids()
        };
        let mut statuses = self.routing_statuses(&names, local, &req, true).await?;
        // Discovery without an automatic local lane may still show the
        // loopback catalog. Do not overwrite the planner's health readings.
        let plans_only = req.requirements.preferred(&self.cfg) == Preference::SubscriptionOnly;
        if local.is_none() && !plans_only {
            crate::provider::pi::panel_health(&mut statuses).await;
        }
        // Plan over all candidates, but only ask for load gauges we can display.
        let from = offset.unwrap_or(0).min(MAX);
        let end = offset.map_or(MAX, |_| (from + PAGE).min(MAX));
        let mut total = 0;
        let mut page = Vec::new();
        let mut endpoints = std::collections::BTreeSet::new();
        for s in &statuses {
            for m in &s.models {
                if only && m.billing != Some(Billing::Local)
                    || req.model.as_ref().is_some_and(|id| *id != m.id)
                {
                    continue;
                }
                if (from..end).contains(&total) {
                    page.push((s, m));
                    if !plans_only
                        && m.on_this_host()
                        && m.health.as_ref().is_some_and(|h| h.up)
                        && let Some(url) = m.endpoint.as_deref()
                    {
                        endpoints.insert(url);
                    }
                }
                total += 1;
            }
        }
        let loads = together(
            endpoints
                .into_iter()
                .take(8)
                .map(|url| async move { (url, crate::provider::pi::gauges(url).await) }),
        );
        let history = self.recent(&req).preview(self.previews.clone());
        let (loads, history) = tokio::join!(loads, history);
        let (recent, costs) = history?;
        let context = self.route_context(&req)?;
        let plan = self.plan(
            &req, ids, &wanted, &statuses, local, size, &recent, &context,
        );
        let mut result = match &plan {
            Ok(p) => {
                let mut info = p.json();
                let tied = p.parallel[0];
                if tied > 1 {
                    info["parallel_peers"] = json!(
                        p.choices[..tied]
                            .iter()
                            .map(|c| &c.provider)
                            .collect::<Vec<_>>()
                    );
                }
                info
            }
            Err(e) => json!({"candidates":[], "refusal":e.message}),
        };
        let (project, author) = context;
        let evidence = recent.evidence();
        let mut routes = Vec::new();
        let now = crate::now();
        for (s, m) in page {
            let mut want = Self::want(&req, Some(&s.id), author.as_ref(), local, size);
            want.model = Some(&m.id);
            let choice = routing::candidate(&want, s, &self.cfg, &project, false);
            let selected = plan.as_ref().ok().and_then(|p| {
                p.choices
                    .iter()
                    .position(|c| c.provider == s.id && c.model.id == m.id)
            });
            let window = s
                .quota
                .as_ref()
                .and_then(|q| q.fullest(m.quota_group.as_deref(), now));
            let mut row = json!({
                "provider":s.id, "harness":s.provider, "model":m.id, "vendor":m.vendor,
                "billing":m.billing.unwrap_or(s.billing), "location":m.execution_location,
                "endpoint":m.endpoint, "health":m.health, "efforts":m.efforts,
                "context_window":m.context_window, "observed":m.last_verified_at.map(|_|m.observed),
                "checked_at":s.checked_at, "source":s.models_source, "quota":window,
                "read":s.capabilities.get(Capability::ReadOnly),
                "write":s.capabilities.get(Capability::Write), "rank":selected.map(|i|i+1)
            });
            if let Some(url) = m.endpoint.as_deref() {
                row["server_workers"] = json!(self.cfg.local.workers);
                let server = crate::provider::pi::server(url);
                row["shared_group"] = json!(self.cfg.local.group_slot(&server));
                row["load"] = json!(
                    loads
                        .iter()
                        .find(|(u, _)| *u == url)
                        .and_then(|(_, v)| v.as_ref())
                );
            }
            match choice {
                Ok(c) => {
                    let key = c.route_key();
                    let sample = evidence.get(&key);
                    row["evidence_28d"] = json!(sample);
                    if req.model.is_some()
                        && let Some(cost) = costs.get(&key)
                    {
                        row["worker_cost_28d"] = json!(cost);
                    }
                    row["state"] = json!(if m.health.as_ref().is_some_and(|h| !h.up) {
                        "unavailable"
                    } else if sample.is_some_and(|e| e.adopted.of > 0) {
                        "quality-observed"
                    } else if m.last_verified_at.is_some() {
                        "task-tested"
                    } else if m.health.as_ref().is_some_and(|h| h.up) {
                        "reachable"
                    } else {
                        "discovered"
                    });
                    if m.behind_origin {
                        row["automatic_exclusion"] = json!(
                            "newer release on the original provider; name this model explicitly"
                        );
                    } else if selected.is_none()
                        && local == Some(s.id.as_str())
                        && m.billing == Some(Billing::Local)
                        && let Some(reason) = routing::automatic_exclusion(&want, m)
                    {
                        row["automatic_exclusion"] = json!(reason);
                    }
                    row["route_id"] = json!(c.identity(s));
                    row["effort"] = json!(c.effort);
                    row["reasons"] = json!(c.reasons);
                    if let Some(h) = &m.health
                        && !h.up
                    {
                        row["excluded"] = json!(h.why.as_deref().unwrap_or("server unavailable"));
                    }
                }
                Err(e) => row["excluded"] = json!(e.message),
            }
            routes.push(row);
        }
        if offset.is_some() {
            result["next_offset"] = json!((end < total.min(MAX)).then_some(end));
            result["truncated"] = json!(total > MAX);
        }
        result["total"] = json!(total);
        result["routes"] = json!(routes);
        Ok(result)
    }

    pub async fn route(&self, req: &RunRequest) -> Result<(Plan, Vec<Status>)> {
        let (req, size) = self.preview(req).await?;
        let (recent, costs) = self.recent(&req).preview(self.previews.clone()).await?;
        let (mut plan, statuses, _) = self.rank(&req, size, recent, false).await?;
        let busy = async {
            match plan.local_option.as_ref()?.model.endpoint.as_deref() {
                Some(url) => {
                    crate::provider::pi::pressure(url, self.cfg.local.workers, false).await
                }
                None => Some("server unknown"),
            }
        }
        .await;
        for choice in plan.choices.iter_mut().chain(plan.local_option.iter_mut()) {
            let sample = costs.get(&choice.route_key());
            choice
                .reasons
                .push(sample.cloned().unwrap_or_else(|| "28d: no samples".into()));
        }
        let chosen = &mut plan.choices[0];
        if let Some(local) = plan.local_option.take() {
            if let Some(why) = busy {
                chosen
                    .reasons
                    .push(format!("{} {} busy: {why}", local.provider, local.model.id));
            } else {
                chosen.reasons.push(format!(
                    "preview only: {} {} (name explicitly; {} token window; {})",
                    local.provider,
                    local.model.id,
                    local.model.context_window.unwrap_or_default(),
                    local.reasons.last().expect("cost added above")
                ));
            }
        }
        Ok((plan, statuses))
    }

    fn recent(&self, req: &RunRequest) -> Recent {
        Recent::new(
            &self.store,
            req.action,
            req.mode(),
            req.requirements.task_kind.clone(),
        )
    }

    /// With the runs it ranked over, read before the ranking if `load`.
    /// `diff`: bytes of the diff a review carries.
    pub(super) async fn route_over(
        &self,
        req: &RunRequest,
        diff: Option<usize>,
        load: bool,
    ) -> Result<(Plan, Vec<Status>, Recent)> {
        self.rank(req, diff, self.recent(req), load).await
    }

    async fn rank(
        &self,
        req: &RunRequest,
        diff: Option<usize>,
        mut recent: Recent,
        load: bool,
    ) -> Result<(Plan, Vec<Status>, Recent)> {
        let (ids, wanted) = self.wanted(req)?;
        // A model that never ran can only be named by a refusal, so it is asked about then.
        let mut local = self.local(req, |id| self.kept_status(id), false);
        let mut unused = false;
        loop {
            let extra = local.filter(|id| !wanted.contains(id));
            let asked: Vec<&str> = wanted.iter().copied().chain(extra).collect();
            let readings = self.routing_statuses(&asked, local, req, unused);
            let statuses = if load && !unused {
                // Independent of catalog I/O. A second look reuses this snapshot.
                let (statuses, loaded) = tokio::try_join!(readings, recent.load())?;
                recent = loaded;
                statuses
            } else {
                readings.await?
            };
            let context = self.route_context(req)?;
            let plan = self.plan(req, ids, &wanted, &statuses, local, diff, &recent, &context);
            if !unused
                && plan.is_err()
                && req.provider.is_none()
                && let Some(id) = self.local(req, |id| self.kept_status(id), true)
            {
                local = Some(id);
                unused = true;
                continue;
            }
            return Ok((plan?, statuses, recent));
        }
    }

    async fn routing_statuses(
        &self,
        names: &[&str],
        local: Option<&str>,
        req: &RunRequest,
        unused: bool,
    ) -> Result<Vec<Status>> {
        let mut statuses = self.statuses(names, false).await;
        if self.local_only(req) {
            restrict_to_host(&mut statuses)?;
        }
        for status in statuses.iter_mut().filter(|s| Some(s.id.as_str()) == local) {
            let unused = unused || Self::want(req, None, None, local, None).trial();
            crate::provider::pi::route_health(&self.store, &mut status.models, unused).await;
        }
        Ok(statuses)
    }

    /// The route over readings the caller has, as `doctor` has them: no CLI is asked.
    pub fn route_on(&self, req: &RunRequest, statuses: &[Status]) -> Result<Plan> {
        let (ids, wanted) = self.wanted(req)?;
        let found = |id: &str| statuses.iter().find(|s| s.id == id).cloned();
        let local = self.local(req, found, true);
        let diff = (req.action != Action::Review).then_some(0);
        self.plan(
            req,
            ids,
            &wanted,
            statuses,
            local,
            diff,
            &self.recent(req),
            &self.route_context(req)?,
        )
    }

    /// The login whose models on computers of the user's may take `req` unnamed: one
    /// of them must have worked in a run before. `status` reads without asking a CLI;
    /// where it knows no models, a run of that login that worked counts.
    fn local(
        &self,
        req: &RunRequest,
        status: impl Fn(&str) -> Option<Status>,
        unused: bool,
    ) -> Option<&'static str> {
        let pref = req.requirements.preferred(&self.cfg);
        if pref == Preference::SubscriptionOnly {
            return None;
        }
        let unnamed = req.provider.is_none() && req.continue_run.is_none();
        if !self.cfg.local.auto || !unnamed || self.login(LOCAL_LOGIN).is_none() {
            return None;
        }
        if matches!(pref, Preference::PreferLocal | Preference::LocalOnly) {
            return Some(LOCAL_LOGIN);
        }
        // One on this computer that never ran cannot be picked, but a refusal names it.
        let worked = |m: &ModelInfo| {
            m.billing == Some(Billing::Local)
                && (m.last_verified_at.is_some() || unused && m.on_this_host())
        };
        let found = status(LOCAL_LOGIN).filter(|s| !s.models.is_empty());
        if let Some(found) = found {
            return found.models.iter().any(worked).then_some(LOCAL_LOGIN);
        }
        // Never read yet: a run of Pi that worked is reason enough to read it.
        let seen = lock(&self.verified);
        let ran = seen
            .iter()
            .flat_map(|s| &s.models)
            .any(|((login, _, at), _)| login == LOCAL_LOGIN && at.is_some());
        ran.then_some(LOCAL_LOGIN)
    }

    /// The run whose result a verify checks: a worker's, ended, in the same repository.
    /// Worktrees of one repository are separate copies, so they count as two.
    pub(super) async fn author_of(&self, req: &mut RunRequest) -> Result<Option<RunRecord>> {
        let Some(of) = req.of.as_deref() else {
            return Ok(None);
        };
        if req.action != Action::Verify {
            return Err(Failure::invalid("`of` belongs to a verify"));
        }
        if req.continue_run.is_some() {
            return Err(Failure::invalid(
                "`of` starts a verify; a follow-up has the run it checks already",
            ));
        }
        let author = self.get(of)?;
        if matches!(author.action, Action::Job | Action::Remote) {
            return Err(Failure::invalid(format!(
                "run {of} is a command, not a worker's result"
            )));
        }
        if author.status.is_live() {
            return Err(Failure::invalid(format!(
                "run {of} has not ended; check its result once it has"
            )));
        }
        let Some(here) = workspace::root(Path::new(&req.cwd)).await else {
            return Err(Failure::invalid(format!(
                "{} is not in a git repository, and a verify of a run works in a copy of one",
                req.cwd
            )));
        };
        if req.cwd != author.cwd && workspace::root(Path::new(&author.cwd)).await != Some(here) {
            return Err(Failure::invalid(format!(
                "run {of} worked in another repository"
            )));
        }
        req.requirements.inherit_locality(&author)?;
        // Verify defaults to a writable copy. Never override an explicit refusal.
        if author.patch.is_some() && req.mode() == Mode::ReadOnly {
            return Err(Failure::invalid(
                "cannot verify a patch read-only: checking its files requires a writable copy",
            ));
        }
        Ok(Some(author))
    }

    /// Whether the request or the config keeps it on this computer. Where the config
    /// does, `wanted` refuses a request that names another preference.
    pub(super) fn local_only(&self, req: &RunRequest) -> bool {
        self.cfg.routing.preference == Preference::LocalOnly
            || req.requirements.preference == Some(Preference::LocalOnly)
    }

    /// The logins a request may go to, each once, and what it named or `order`.
    fn wanted<'a>(&'a self, req: &'a RunRequest) -> Result<(&'a [String], Vec<&'a str>)> {
        match req.action {
            Action::Job => {
                return Err(Failure::invalid("job.start runs a shell command, no agent"));
            }
            Action::Remote => {
                return Err(Failure::invalid(
                    "`oms on` starts a command elsewhere, no agent",
                ));
            }
            _ => {}
        }
        if req.model.is_some() && req.provider.is_none() {
            return Err(Failure::invalid(
                "name the provider together with a model: `pi` for one of Pi's, like LOGIN/MODEL",
            ));
        }
        if let Some(criteria) = &req.acceptance {
            if req.action != Action::Delegate || req.mode() != Mode::Write || req.verify.is_none() {
                return Err(Failure::invalid(
                    "acceptance needs delegate, write and verify",
                ));
            }
            if criteria.trim().is_empty() || criteria.len() > 4096 {
                return Err(Failure::invalid("acceptance must be 1 to 4096 bytes"));
            }
            if [criteria.as_str(), req.verify.as_deref().unwrap_or_default()]
                .iter()
                .any(|s| s.contains(crate::scrub::MARK) || crate::scrub::redact(s) != *s)
            {
                return Err(Failure::invalid(
                    "acceptance and verify must be safe to retain unchanged for corrections",
                ));
            }
        }
        req.requirements.validate(
            req.model.is_some() && req.provider.is_some(),
            self.cfg.routing.preference,
        )?;
        let only = self.local_only(req);
        if only && (req.paid.is_some() || req.standing.is_some()) {
            return Err(Failure::invalid("local-only conflicts with paid consent"));
        }
        let ids: &[String] = match &req.provider {
            Some(id) => std::slice::from_ref(id),
            None if only => {
                let account = self.switched(LOCAL_LOGIN, &req.accounts)?;
                if account != LOCAL_LOGIN {
                    return Err(Failure::invalid(format!(
                        "local-only: name the switched Pi account `{account}` and its local model explicitly"
                    )));
                }
                if !self.cfg.local.auto {
                    return Err(Failure::invalid(
                        "local-only with local.auto=false needs a named local model",
                    ));
                }
                &[]
            }
            None => &self.cfg.order,
        };
        let mut wanted: Vec<&str> = Vec::new();
        for id in ids {
            // A follow-up stays with the account that holds its session.
            let id = match (&req.continue_run, &req.provider) {
                (Some(_), Some(_)) => id,
                _ => self.switched(id, &req.accounts)?,
            };
            let login = self.cfg.login(id)?;
            if only
                && (login.kind != Kind::Pi
                    || login.account.metered
                    || login.account.key_env.is_some())
            {
                return Err(Failure::new(
                    FailureKind::PermissionDenied,
                    "local-only: name a model on your own Pi endpoint",
                ));
            }
            if !wanted.contains(&id) {
                wanted.push(id);
            }
        }
        Ok((ids, wanted))
    }

    pub(super) fn want<'a>(
        req: &'a RunRequest,
        provider: Option<&'a str>,
        author: Option<&'a RunRecord>,
        local: Option<&'a str>,
        diff: Option<usize>,
    ) -> Want<'a> {
        Want {
            requirements: req.requirements.clone(),
            action: req.action,
            mode: req.mode(),
            profile: req.profile(),
            provider,
            model: req.model.as_deref(),
            effort: req.effort.as_deref(),
            main_provider: req.main_provider.as_deref(),
            author: author.map(|r| crate::routing::Author {
                login: r.provider.as_deref().unwrap_or_default(),
                model: r.model.as_deref(),
                served: r.served_model.as_deref(),
                vendor: crate::provider::vendor_of(r),
                // Missing sandbox inputs, shell launch errors, timeouts and
                // signals are not evidence that reasoning was too shallow.
                failed_check: r.verified.as_ref().is_some_and(|v| {
                    !v.passed && v.hint.is_none() && matches!(v.exit_code, Some(1..=123))
                }),
            }),
            // The files of a run that wrote can go to any worker.
            resume: req.continue_run.is_some() && req.mode() == Mode::ReadOnly,
            brief_config: req.local_brief.as_ref().map(|(config, _)| config.as_str()),
            paid: req.consent(),
            local,
            local_named: true,
            profile_named: req.profile.is_some(),
            task_bytes: req.task.len() + req.acceptance.as_ref().map_or(0, String::len),
            diff_bytes: diff,
        }
    }

    fn route_context(&self, req: &RunRequest) -> Result<(Project, Option<RunRecord>)> {
        let author = req.of.as_deref().map(|id| self.get(id)).transpose()?;
        Ok((Project::load(Path::new(&req.cwd))?, author))
    }

    #[allow(clippy::too_many_arguments)]
    fn plan(
        &self,
        req: &RunRequest,
        ids: &[String],
        wanted: &[&str],
        statuses: &[Status],
        local: Option<&str>,
        diff: Option<usize>,
        recent: &Recent,
        (project, author): &(Project, Option<RunRecord>),
    ) -> Result<Plan> {
        let provider = req.provider.as_ref().map(|_| wanted[0]);
        let mut want = Self::want(req, provider, author.as_ref(), local, diff);
        want.local_named = self
            .switched(LOCAL_LOGIN, &req.accounts)
            .is_ok_and(|id| id == LOCAL_LOGIN);
        let now = crate::now();
        let shaky = |id: &str| {
            lock(&self.health)
                .get(id)
                .is_some_and(|(count, last)| *count >= 2 && now - last < 600)
        };
        let mut plan = routing::plan(
            &want,
            wanted,
            statuses,
            &self.cfg,
            project,
            &shaky,
            Some(recent),
        )?;
        if req.provider.is_none() && !self.local_only(req) {
            // Never read: a login outside `order` is not asked about.
            let unlisted = self.ids().into_iter();
            let unlisted = unlisted.filter(|id| {
                !wanted.contains(id) && !ids.iter().any(|i| i == *id) && Some(*id) != local
            });
            for id in unlisted {
                // A key account is paid for whatever its CLI says; see `Kind::probe`.
                let paid = self
                    .cfg
                    .login(id)
                    .is_ok_and(|l| l.account.metered || l.account.key_env.is_some());
                let (kind, text) = if paid {
                    (
                        FailureKind::BillingBlocked,
                        "is a paid account, which runs only when it is named",
                    )
                } else {
                    (
                        FailureKind::PermissionDenied,
                        "is not in `order`, so it runs only when named",
                    )
                };
                plan.others.push(routing::Excluded {
                    provider: id.into(),
                    reason: Failure::new(kind, format!("{id} {text}")),
                });
            }
        }
        Ok(plan)
    }

    /// When the first used-up plan among the logins of a request resets, as the
    /// last readings say. `reread`, after that reset: those plans are read anew,
    /// and only those.
    async fn reset(&self, req: &RunRequest, reread: bool) -> Option<i64> {
        let (_, wanted) = self.wanted(req).ok()?;
        let statuses = self.statuses(&wanted, false).await;
        let model = |s: &Status| {
            let named = req.model.as_deref().unwrap_or_default();
            let found = s.models.iter().find(|m| m.id == named);
            found.cloned().unwrap_or_else(|| ModelInfo::named(named))
        };
        let mut at = None;
        for status in &statuses {
            let Some(reset) = billing::resets(&self.cfg, status, &model(status)) else {
                continue;
            };
            at = Some(at.map_or(reset, |at: i64| at.min(reset)));
            if let Some((_, cached)) = self.login(&status.id).filter(|_| reread)
                && let Some(kept) = &mut *cached.lock().await
            {
                kept.checked_at = 0;
            }
        }
        at
    }

    /// When a used-up plan that refused `req` resets, if within [`PARK_LIMIT`] of
    /// `since`; None for any other refusal, or one that adds why to its message.
    pub(super) async fn resumes(
        &self,
        req: &RunRequest,
        refused: &mut Failure,
        since: i64,
    ) -> Option<i64> {
        if self.local_only(req) || refused.kind != FailureKind::QuotaExhausted {
            return None;
        }
        // The readings first; else what the provider said when it refused. A reset
        // that is past or due now did not help, so waiting for it would not either.
        let ahead = |at: &i64| *at > crate::now() + 5;
        let at =
            (self.reset(req, false).await.filter(ahead)).or(refused.resets_at.filter(ahead))?;
        if at - since > PARK_LIMIT {
            let hours = PARK_LIMIT / 3600;
            refused.message.push_str(&format!(
                "; that is after the {hours} h that OMS waits for a reset"
            ));
            return None;
        }
        Some(at)
    }

    /// Holds a queued run that a used-up plan refused until that plan resets, within
    /// [`PARK_LIMIT`] of its first refusal. Ok(true): try again; Ok(false): end it with
    /// `refused`, which then says why; Err: it was cancelled meanwhile.
    pub(super) async fn park(
        &self,
        id: &str,
        // With whether the caller named the model.
        (req, named): (&RunRequest, bool),
        refused: &mut Failure,
        parked: &mut Option<(i64, u32)>,
        cancelled: &mut watch::Receiver<bool>,
    ) -> std::result::Result<bool, ()> {
        let (since, times) = parked.get_or_insert((crate::now(), 0));
        let Some(at) = self.resumes(req, refused, *since).await else {
            return Ok(false);
        };
        if *times >= PARKS {
            refused
                .message
                .push_str(&format!("; it waited for a reset {PARKS} times already"));
            return Ok(false);
        }
        *times += 1;
        // A core that ends meanwhile starts it again from this, with the waits so far.
        let unpaid = self.cfg.billing.never_pay;
        let (from, verify) = lock(&self.live)
            .get(id)
            .map(|l| (l.from.clone(), l.run.pending_verify.clone()))
            .expect("live until settlement");
        let mut again = req.clone();
        again.model = again.model.filter(|_| named);
        again.verify = verify;
        let kept = serde_json::json!({"request": again, "since": since, "parks": times,
            "unpaid": unpaid, "from": from});
        let _ = self.store.put(id, "request.json", &kept.to_string());
        let parked = self.update(id, |run| {
            run.enter(RunStatus::Waiting);
            run.activity = Some("waiting for reset".into());
            if run.mode == Mode::Write && run.continues.is_some() {
                // The conversation is free for a core that takes this run over.
                run.provider_session = None;
            }
            run.resume_at = Some(at);
        });
        // Its record says when it waits for, which no event of its log carries.
        let _ = self.save_live(id);
        if let (Some(tx), Some(run)) = (&self.notices, parked) {
            let _ = tx.send(Notice::progress(&run)).await;
        }
        // A moment after the reset, so that the provider counts it too.
        let wake = (at - crate::now()).max(0) as u64 + 5;
        let sleep = tokio::time::sleep(Duration::from_secs(wake));
        tokio::pin!(sleep);
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let woke = loop {
            tokio::select! {
                () = &mut sleep => break Ok(true),
                _ = cancelled.wait_for(|c| *c) => break Err(()),
                _ = tick.tick() => if self.store.cancel_requested(id) { break Err(()) },
            }
        };
        self.update(id, |run| {
            if woke.is_ok() {
                run.enter(RunStatus::Queued);
            }
            run.activity = None;
            run.resume_at = None;
        });
        let _ = self.save_live(id);
        let left = std::fs::remove_file(self.store.dir(id).join("request.json")).err();
        if woke.is_ok() {
            // From a request that is still there the next core would start this run anew, so
            // that is held back first. Where no file can say so, nothing starts here.
            if let Some(e) = left
                && self.store.restarts(id)
                && !self.store.hold_restart(id)
            {
                *refused = Failure::from(e);
                refused.message = format!(
                    "its plan has reset, but it was not started here, as the request kept for \
                     its wait could not be removed ({}): until this end is saved, the next OMS \
                     process may start it. Restore writable storage, then cancel run {id} before \
                     starting it again",
                    refused.message
                );
                return Ok(false);
            }
            self.reset(req, true).await;
        }
        woke
    }

    /// The account the user switched this provider to, or the provider itself.
    pub(super) fn switched<'a>(&self, id: &'a str, accounts: &'a [String]) -> Result<&'a str> {
        for account in accounts {
            let login = self.cfg.login(account)?;
            if login.kind.id() != id {
                continue;
            }
            if login.account.metered {
                return Err(Failure::new(
                    FailureKind::BillingBlocked,
                    format!("{account} is a paid account, which runs only when it is named"),
                ));
            }
            return Ok(account);
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_that_keep_failing_are_asked_for_less_and_less_often() {
        let waits: Vec<_> = (1..=4).map(|n| keep_for(n, false)).collect();
        assert_eq!(waits, [15, 60, STATUS_TTL, STATUS_TTL]);
        assert_eq!((keep_for(0, true), keep_for(0, false)), (15, STATUS_TTL));
        // A reading that stands in is not reused past 15 minutes from when it was read.
        let mut s = Status::new("codex", "openai");
        s.checked_at = 10_000;
        s.quota = Some(crate::quota::Quota {
            windows: vec![],
            overage: Overage::Disabled,
            observed_at: 10_000 - KEPT + 100,
            source: String::new(),
            kept: true,
        });
        assert!(reusable(&s, 3, 10_099));
        assert!(!reusable(&s, 3, 10_100));
        assert!(!reusable(&s, 3, 9_999));
        s.quota.as_mut().unwrap().observed_at = i64::MAX;
        assert!(!reusable(&s, 3, 10_001));
        assert_eq!(kept_for(&s), 0);
        // A configured payer does not make a failed catalog probe conclusive.
        let mut pi = Status::new("pi", "pi");
        pi.program = Some("pi".into());
        pi.billing = Billing::Metered;
        assert!(reusable(&pi, 0, pi.checked_at + 15));
        assert!(!reusable(&pi, 0, pi.checked_at + 16));
        pi.auth = Auth::Ok;
        assert!(reusable(&pi, 0, pi.checked_at + 16));
        let secs = |k: Kind| k.probe_limit().as_secs();
        assert_eq!((secs(Kind::Codex), secs(Kind::Kiro)), (15, 25));
    }
}
