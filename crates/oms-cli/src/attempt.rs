//! `oms models --try`: gives a local model small work in a throwaway repository, so that
//! it can take unnamed work of the kinds it managed without a first try on real files.
use oms_core::{
    provider::Billing,
    runs::Manager,
    types::{Action, Failure, Mode, Result, RunRecord, RunRequest, Verdict},
};
use serde_json::{Value, json};
use std::{path::Path, process::Command, sync::Arc};

/// Long for a small task, short for a server that hangs.
const LIMIT: u64 = 180;

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let mut git = Command::new("git");
    git.args(["-c", "user.name=oms", "-c", "user.email=oms@localhost"]);
    let out = git.args(args).current_dir(dir).output()?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(Failure::invalid(format!("git: {}", said.trim())))
}

/// Whether a run did what was asked; if not, why.
fn judge(run: &RunRecord, text: &str) -> std::result::Result<(), String> {
    if let Some(error) = &run.error {
        return Err(error.message.clone());
    }
    if run.tools == 0 {
        return Err("it used no tool".into());
    }
    match run.action {
        Action::Delegate if !run.verified.as_ref().is_some_and(|v| v.passed) => {
            Err("its patch did not pass the check".into())
        }
        Action::Review
            if !["+=", "last", "overwrit", "accumul"]
                .iter()
                .any(|w| text.contains(w)) =>
        {
            Err("it missed the planted bug".into())
        }
        // The copy it looks at still has the bug.
        Action::Verify if !text.contains("Ada Ada") => Err("it misreported the output".into()),
        _ => Ok(()),
    }
}

pub async fn run(manager: &Arc<Manager>, provider: &str, model: &str) -> Result<Vec<Value>> {
    manager.cfg.login(provider)?;
    let statuses = manager.statuses(&[provider], false).await;
    let models = statuses.iter().flat_map(|s| &s.models);
    let local: Vec<_> = models
        .filter(|m| m.billing == Some(Billing::Local))
        .collect();
    if !local.iter().any(|m| m.id == model) {
        let known: Vec<_> = local.iter().map(|m| m.id.as_str()).collect();
        return Err(Failure::invalid(format!(
            "{provider} has no local model `{model}` to try; local: {}",
            if known.is_empty() {
                "none".into()
            } else {
                known.join(", ")
            }
        )));
    }
    let dir = std::env::temp_dir().join(format!("oms-try-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let done = steps(manager, provider, model, &dir).await;
    std::fs::remove_dir_all(&dir)?;
    done
}

async fn steps(
    manager: &Arc<Manager>,
    provider: &str,
    model: &str,
    dir: &Path,
) -> Result<Vec<Value>> {
    std::fs::write(dir.join("greet.sh"), "echo \"$1 $1\"\n")?;
    let total = |sum: &str| format!("awk '{{ s {sum} $1 }} END {{ print s }}' \"$1\"\n");
    std::fs::write(dir.join("total.sh"), total("+="))?;
    git(dir, &["init", "-q"])?;
    git(dir, &["add", "."])?;
    git(dir, &["commit", "-qm", "start"])?;
    std::fs::write(dir.join("total.sh"), total("="))?;
    let mut done: Vec<Value> = Vec::new();
    for (action, what, task) in [
        (
            Action::Delegate,
            "write",
            "`sh greet.sh NAME` should print `hello NAME`, but prints the name twice. \
             Read greet.sh and fix it. Change nothing else.",
        ),
        (
            Action::Review,
            "review",
            "total.sh prints the sum of a file's first column. Read it and say whether the \
             change to it is right, and if not, why.",
        ),
        (
            Action::Verify,
            "verify",
            "Run `sh greet.sh Ada` and report the exact line it prints.",
        ),
    ] {
        let write = action == Action::Delegate;
        let check = r#"test "$(sh greet.sh Ada)" = "hello Ada""#;
        let req: RunRequest = serde_json::from_value(json!({
            "action": action, "task": task, "cwd": dir, "provider": provider, "model": model,
            "mode": write.then_some(Mode::Write), "verify": write.then_some(check),
            "timeout_secs": LIMIT, "session": "cli"
        }))
        .map_err(|e| Failure::invalid(e.to_string()))?;
        let id = match manager.start(req).await {
            Ok(started) => started.run.id,
            Err(e) => {
                done.push(json!({"kind": what, "ok": false, "why": e.message}));
                continue;
            }
        };
        eprintln!("{what}: run {id}");
        let run = tokio::select! {
            run = manager.wait(&id) => run?,
            () = crate::stop_signal() => {
                manager.cancel(&id)?;
                manager.wait(&id).await?;
                return Err(Failure::invalid("stopped"));
            }
        };
        let found = judge(&run, &manager.store.result(&id)?);
        // Practice is no work that waits for a decision; a wrong answer counts against it.
        if run.error.is_none() {
            let verdict = if found.is_ok() {
                Verdict::Superseded
            } else {
                Verdict::Rejected
            };
            manager.judge(&id, verdict)?;
        }
        let seconds = run.finished_at.unwrap_or(run.created_at) - run.created_at;
        done.push(json!({"kind": what, "ok": found.is_ok(), "why": found.err(), "seconds": seconds, "run": id}));
    }
    Ok(done)
}
