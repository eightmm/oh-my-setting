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
    types::{Action, Mode, Preference, RunRequest, RunStatus},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::Path,
    sync::{Mutex, PoisonError},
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
    login: String,
    request: RunRequest,
}
#[derive(Default)]
pub(super) struct Previews(Mutex<Vec<Preview>>);
impl Previews {
    pub(super) async fn run(
        &self,
        server: &Server,
        login: &Known,
        id: &str,
        what: &Request,
    ) -> Done {
        console::authorised(server, login)?;
        let manager = &server.manager;
        let cwd = act::root(server, id)?;
        let session = format!("web-direct-{id}");
        let previews = || {
            let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            all.retain(|p| p.at.elapsed() < Duration::from_secs(120));
            all
        };
        let (provider, model, task, write, previous, verify) = match what {
            Request::Logins {} => {
                let ids: Vec<_> = manager
                    .cfg
                    .logins()
                    .into_iter()
                    .filter(|l| {
                        l.kind != Kind::Pi
                            && manager.cfg.provider(l.kind.id()).enabled != Some(false)
                    })
                    .map(|l| l.id)
                    .take(64)
                    .collect();
                return Ok((StatusCode::OK, json!({"logins":ids})));
            }
            Request::Start { ticket } => {
                let req = {
                    let mut all = previews();
                    let at=all.iter().position(|p| p.ticket==*ticket && p.login==login.name && p.request.session.as_ref()==Some(&session) && Path::new(&p.request.cwd)==cwd)
                        .ok_or_else(||Refusal::new(StatusCode::CONFLICT,"preview_required","preview expired, moved or already used; check runs before trying again"))?;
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
            } => (provider, model, task, *write, previous, verify),
        };
        if task.trim().is_empty()
            || task.len() > 32 * 1024
            || (!write && verify.is_some())
            || verify
                .as_ref()
                .is_some_and(|v| v.len() > 4096 || v.trim().is_empty())
        {
            return Err(Refusal::bad(
                "expected a task up to 32 KiB; checks only for patches, up to 4 KiB",
            ));
        }
        if manager.cfg.login(provider).map_err(refused)?.kind == Kind::Pi
            || manager.cfg.routing.preference == Preference::LocalOnly
        {
            return Err(Refusal::bad(
                "direct runs require a subscription CLI allowed here",
            ));
        }
        let mode = if write { Mode::Write } else { Mode::ReadOnly };
        if let Some(run) = previous {
            let old = manager.get(run).map_err(refused)?;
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
            task: task.clone(),
            mode: Some(mode),
            action: if write { Action::Delegate } else { Action::Ask },
            continue_run: previous.clone(),
            verify: verify.clone(),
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
        let ticket = hex(&random::<16>().map_err(refused)?);
        console::authorised(server, login)?;
        let mut all = previews();
        if all.len() >= 32 {
            return Err(Refusal::busy("too many open previews; wait two minutes"));
        }
        all.push(Preview {
            at: Instant::now(),
            ticket: ticket.clone(),
            login: login.name.clone(),
            request: req,
        });
        Ok((
            StatusCode::OK,
            json!({"ticket":ticket,"provider":provider,"model":choice.model.id,"effort":choice.effort,"reasons":choice.reasons}),
        ))
    }
}
