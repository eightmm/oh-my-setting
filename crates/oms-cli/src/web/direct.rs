//! Direct subscription work. A preview holds the exact request off the page;
//! confirmation consumes it once, even if admission fails or the reply is lost.
use super::{
    Server,
    act::{self, Done, refused},
    console, hex,
    http::Refusal,
    login::Known,
    random,
};
use hyper::StatusCode;
use oms_core::{
    provider::Kind,
    runs::Manager,
    types::{Action, Mode, Preference, RunRequest, RunStatus},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Logins {},
    Preview {
        provider: String,
        model: Option<String>,
        task: String,
        write: bool,
        previous: Option<String>,
        verify: Option<String>,
        acceptance: Option<String>,
    },
    Start {
        ticket: String,
    },
}
impl Request {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Logins {} => "logins",
            Self::Preview { .. } => "preview",
            Self::Start { .. } => "start",
        }
    }
}
struct Preview {
    at: Instant,
    ticket: String,
    login: Arc<()>,
    directory: (u64, u64),
    request: RunRequest,
}
#[derive(Default)]
pub(super) struct Previews {
    pending: Mutex<Vec<Preview>>,
    // Never change the billing scope of the normal web reader's saved limits.
    workers: tokio::sync::OnceCell<Arc<Manager>>,
}
impl Previews {
    pub(super) async fn stop(&self) {
        if let Some(manager) = self.workers.get() {
            manager.shutdown().await;
        }
    }

    pub(super) async fn run(
        &self,
        server: &Server,
        login: &Known,
        id: &str,
        what: &Request,
    ) -> Done {
        console::authorised(server, login)?;
        let cwd = act::root(server, id)?;
        let directory = console::directory(&cwd)?;
        let manager = self
            .workers
            .get_or_try_init(|| async { Manager::unpaid(None).map_err(refused) })
            .await?;
        let mut current = act::settings()?;
        current.never_paying();
        let same = serde_json::to_value(&current)
            .ok()
            .zip(serde_json::to_value(&manager.cfg).ok());
        if !same.is_some_and(|(now, was)| now == was) {
            return Err(Refusal::bad(
                "settings changed; restart the web server before starting direct tasks",
            ));
        }
        let session = format!("web-direct-{id}");
        let previews = || {
            let mut all = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            all.retain(|p| p.at.elapsed() < Duration::from_secs(120));
            all
        };
        let eligible = |l: &oms_core::config::Login| {
            l.kind != Kind::Pi
                && !l.account.metered
                && l.account.key_env.is_none()
                && manager.cfg.provider(l.kind.id()).enabled != Some(false)
                && manager.cfg.routing.preference != Preference::LocalOnly
        };
        let (provider, model, task, write, previous, verify, acceptance) = match what {
            Request::Logins {} => {
                let ids: Vec<_> = manager
                    .cfg
                    .logins()
                    .into_iter()
                    .filter(eligible)
                    .map(|l| l.id)
                    .take(64)
                    .collect();
                return Ok((StatusCode::OK, json!({"logins":ids})));
            }
            Request::Start { ticket } => {
                let req = {
                    let mut all = previews();
                    let at = all.iter().position(|p| {
                        p.ticket == *ticket && Arc::ptr_eq(&p.login, &login.id)
                            && p.directory == directory && p.request.session.as_ref() == Some(&session)
                            && Path::new(&p.request.cwd) == cwd
                    }).ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "preview_required",
                        "preview expired, moved or already used; check runs before trying again"))?;
                    all.swap_remove(at).request
                };
                console::authorised(server, login)?;
                let started = manager.start(req).await.map_err(refused)?;
                return Ok((
                    StatusCode::ACCEPTED,
                    json!({"result":"accepted","run":started.run.id}),
                ));
            }
            Request::Preview {
                provider,
                model,
                task,
                write,
                previous,
                verify,
                acceptance,
            } => (provider, model, task, *write, previous, verify, acceptance),
        };
        let task = super::talk::words(task)?;
        let mut verify = verify.as_deref().map(super::talk::words).transpose()?;
        if verify.as_ref().is_some_and(|v| !write || v.len() > 4096) {
            return Err(Refusal::bad("checks only for patches, up to 4 KiB"));
        }
        if !eligible(&manager.cfg.login(provider).map_err(refused)?) {
            return Err(Refusal::bad(
                "direct runs require a subscription CLI allowed here",
            ));
        }
        let mode = if write { Mode::Write } else { Mode::ReadOnly };
        if let Some(run) = previous {
            let old = manager.get(run).map_err(refused)?;
            // Its criteria stand, and their check with them. Only the preview names it.
            if verify.is_none() && old.acceptance.is_some() {
                verify = old.kept_check().cloned();
            }
            if verify.is_none() && (old.pending_verify.is_some() || old.verified.is_some()) {
                return Err(Refusal::bad(
                    "enter a check explicitly to continue a checked patch",
                ));
            }
            if old.session.as_ref() != Some(&session)
                || Path::new(&old.cwd) != cwd
                || old.status != RunStatus::Succeeded
                || old.mode != mode
                || (old.provider.as_ref() != Some(provider) && !write)
            {
                return Err(Refusal::bad(
                    "choose a successful direct run here, with the same access; only patches can change accounts",
                ));
            }
        }
        let mut req = RunRequest {
            cwd: cwd
                .to_str()
                .ok_or_else(|| Refusal::bad("expected a UTF-8 project path"))?
                .into(),
            session: Some(session),
            provider: Some(provider.clone()),
            model: model.clone(),
            request_root: Some(hex(&random::<16>().map_err(refused)?)),
            task,
            mode: Some(mode),
            action: if write { Action::Delegate } else { Action::Ask },
            continue_run: previous.clone(),
            verify,
            acceptance: acceptance.as_deref().map(super::talk::words).transpose()?,
            ..Default::default()
        };
        req.requirements.preference = Some(Preference::SubscriptionOnly);
        let (plan, statuses) = manager.route(&req).await.map_err(refused)?;
        let choice = &plan.choices[0];
        let status = statuses
            .iter()
            .find(|s| s.id == *provider && s.id == choice.provider)
            .ok_or_else(|| Refusal::bad("login changed during preview"))?;
        req.model = Some(choice.model.id.clone());
        req.effort = choice.effort.clone();
        req.requirements.route_id = Some(choice.identity(status));
        let verify = req.verify.clone();
        let room = status.quota.as_ref().and_then(|q| {
            let group = choice.model.quota_group.as_deref();
            let w = q.fullest(group, oms_core::now())?;
            Some(json!({"window": w.id, "remaining": oms_core::billing::left(w.used_percent), "kept": q.kept,"at":q.observed_at}))
        });
        let ticket = hex(&random::<16>().map_err(refused)?);
        console::authorised(server, login)?;
        let mut all = previews();
        if all.len() >= 32 {
            return Err(Refusal::busy("too many open previews; wait two minutes"));
        }
        all.push(Preview {
            at: Instant::now(),
            ticket: ticket.clone(),
            login: login.id.clone(),
            directory,
            request: req,
        });
        Ok((
            StatusCode::OK,
            json!({"ticket":ticket,"provider":provider,"model":choice.model.id,"effort":choice.effort,"reasons":choice.reasons,"room":room,"verify":verify}),
        ))
    }
}
