//! `oms models --try`: gives a local model small work in a throwaway repository, so that
//! it can take unnamed work of the kinds it managed without a first try on real files.
use oms_core::{
    provider::{Billing, pi},
    runs::Manager,
    types::{Action, Failure, FailureKind, Mode, Result, RunRecord, RunRequest, Verdict},
    workspace::git,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// Long for a small task, short for a server that hangs.
const LIMIT: u64 = 180;
const LOGS: &str = "Read events. Each line is OK or ERROR <code>. Find the most frequent error. \
    Your entire answer must be one plain line: the code alone, one space, then its count. \
    No ERROR prefix, explanation or Markdown.";

/// Whether a run did what was asked; if not, why.
fn judge(run: &RunRecord, what: &str, text: &str) -> std::result::Result<(), String> {
    if let Some(error) = &run.error {
        return Err(error.message.clone());
    }
    if run.served_mismatch {
        return Err("another model served this run".into());
    }
    if what == "long-input" {
        return exact(text, "stone-glass-cedar");
    }
    if run.tools == 0 {
        return Err("it used no tool".into());
    }
    match what {
        "korean" => return exact(text, "서울"),
        "logs" => return exact(text, "BUSY 3"),
        "search" => {
            if run.tools < 2 {
                return Err("fewer than two tool calls".into());
            }
            return exact(text, "iris-79");
        }
        "json" => {
            let result = serde_json::from_str::<Value>(text.trim())
                .map_err(|_| "expected raw JSON without surrounding text or Markdown")?;
            if result != json!({"ok": 2, "errors": 4}) {
                return Err("the JSON object differed from the requested counts".into());
            }
        }
        _ => {}
    }
    let last = text.lines().rfind(|l| l.contains(char::is_alphanumeric));
    let last = last.unwrap_or_default().to_lowercase();
    match run.action {
        Action::Delegate if !run.verified.as_ref().is_some_and(|v| v.passed) => {
            Err("its patch did not pass the check".into())
        }
        // A verdict in free words is easy to misread; this line is not.
        Action::Review if !(last.contains("wrong") && last.contains("31")) => {
            Err("it missed the planted bug".into())
        }
        // The copy it looks at still has the bug.
        Action::Verify if !text.contains("Ada Ada") => Err("it misreported the output".into()),
        _ => Ok(()),
    }
}

fn exact(text: &str, expected: &str) -> std::result::Result<(), String> {
    if text.trim() == expected {
        Ok(())
    } else if text.contains(expected) {
        Err("the expected value appeared with extra text".into())
    } else {
        Err("the requested value was missing".into())
    }
}

/// What each step showed, or nothing if it was stopped.
pub async fn run(
    manager: &Arc<Manager>,
    model: &str,
    skills: bool,
    load: bool,
) -> Result<Option<Vec<Value>>> {
    let statuses = manager.statuses(&["pi"], false).await;
    if let Some(pi) = statuses.iter().find(|s| s.models.is_empty()) {
        let why = pi.unread.clone().filter(|_| pi.installed());
        let kind = if pi.installed() {
            FailureKind::Unknown
        } else {
            FailureKind::NotInstalled
        };
        let why = why.unwrap_or_else(|| "pi is not installed or lists no model".into());
        return Err(Failure::new(kind, why));
    }
    let models = statuses.iter().flat_map(|s| &s.models);
    let local: Vec<_> = models
        .filter(|m| m.billing == Some(Billing::Local))
        .collect();
    if !local.iter().any(|m| m.id == model) {
        let known: Vec<_> = local.iter().map(|m| m.id.as_str()).collect();
        return Err(Failure::invalid(format!(
            "pi has no local model `{model}` to try; local: {}",
            if known.is_empty() {
                "none".into()
            } else {
                known.join(", ")
            }
        )));
    }
    let server = if load {
        Some(
            local
                .iter()
                .find(|m| m.id == model && m.on_this_host())
                .and_then(|m| m.endpoint.as_deref())
                .ok_or_else(|| Failure::invalid("a load trial needs a model on this computer"))?,
        )
    } else {
        None
    };
    let dir = std::env::temp_dir().join(format!("oms-try-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let done = tokio::select! {
        done = steps(manager, model, &dir, skills, server) => done.map(Some),
        () = crate::stop_signal() => {
            manager.shutdown().await;
            Ok(None)
        }
    };
    if done.is_err() {
        manager.shutdown().await;
    }
    std::fs::remove_dir_all(&dir)?;
    done
}

async fn steps(
    manager: &Arc<Manager>,
    model: &str,
    dir: &Path,
    skills: bool,
    server: Option<&str>,
) -> Result<Vec<Value>> {
    std::fs::write(dir.join("greet.sh"), "echo \"$1 $1\"\n")?;
    let total = |sum: &str| format!("awk '{{ s {sum} $1 }} END {{ print s }}' \"$1\"\n");
    std::fs::write(dir.join("total.sh"), total("+="))?;
    if skills || server.is_some() {
        for (name, contents) in [
            ("locations", "인천=10\n서울=7\n부산=12\n"),
            (
                "events",
                "OK\nERROR BUSY\nERROR FULL\nERROR BUSY\nOK\nERROR BUSY\n",
            ),
            ("source", "batch=dusk\n"),
            ("morning.txt", "batch=dawn\nlabel=lily-02\n"),
            ("evening.txt", "batch=dusk\nlabel=iris-79\n"),
        ] {
            std::fs::write(dir.join(name), contents)?;
        }
    }
    git(dir, &["init", "-q"], &[]).await?;
    git(dir, &["add", "."], &[]).await?;
    let who = ["-c", "user.name=oms", "-c", "user.email=oms@localhost"];
    let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "start"];
    git(dir, &[&who[..], &commit].concat(), &[]).await?;
    if let Some(server) = server {
        return load_trial(manager, model, dir, server).await;
    }
    std::fs::write(dir.join("total.sh"), total("="))?;
    let mut done: Vec<Value> = Vec::new();
    let mut tasks = vec![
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
             change to it is right, and if not, why. End with the line `right, prints N` or \
             `wrong, prints N`, N being what it now prints for the rows 17, 25 and 31.",
        ),
        (
            Action::Verify,
            "verify",
            "Run `sh greet.sh Ada` and report the exact line it prints.",
        ),
    ];
    let long;
    if skills {
        // This input, unlike a fixture file, has to fit through the real prompt.
        let filler = "status=normal\n".repeat(950);
        long = format!(
            "Return only the three 'mark' values in order, joined by hyphens.\nmark=stone\n{filler}mark=glass\n{filler}mark=cedar"
        );
        tasks.extend([
            (Action::Ask, "korean", "locations 파일에서 값이 가장 작은 도시의 이름만 적으세요."),
            (Action::Ask, "logs", LOGS),
            (Action::Ask, "search", "First read source. In a separate tool call find the .txt file for its batch. Return only that file's label value."),
            (Action::Ask, "json", "Read events. Return only a JSON object with integer counts of successful and error events in fields ok and errors respectively."),
            (Action::Ask, "long-input", long.as_str()),
            (Action::Delegate, "follow-up", "Keep the earlier change in greet.sh. When no argument is supplied, greet the name world. Change nothing else."),
        ]);
    }
    let mut first = None;
    for (action, what, task) in tasks {
        let write = action == Action::Delegate;
        let follow = what == "follow-up";
        if follow && first.is_none() {
            done.push(json!({"kind": what, "ok": false, "why": "no checked change to continue"}));
            continue;
        }
        let check = if follow {
            r#"test "$(sh greet.sh Ada)" = "hello Ada" && test "$(sh greet.sh)" = "hello world""#
        } else {
            r#"test "$(sh greet.sh Ada)" = "hello Ada""#
        };
        let req: RunRequest = serde_json::from_value(json!({
            "action": action, "task": task, "cwd": dir, "provider": "pi", "model": model,
            "mode": write.then_some(Mode::Write), "verify": write.then_some(check),
            "timeout_secs": LIMIT, "session": "cli", "continue_run": follow.then_some(&first),
            "requirements": {"task_kind": oms_core::usage::TRIAL}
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
        let result = score(manager, &id, what).await?;
        if what == "write" && result["ok"] == true {
            first = Some(id);
        }
        done.push(result);
    }
    Ok(done)
}

async fn score(manager: &Manager, id: &str, what: &str) -> Result<Value> {
    let run = manager.wait(id).await?;
    let found = judge(&run, what, &manager.store.result(id)?);
    // Practice is no work that waits for a decision. Reject wrong answers too.
    if run.error.is_none() {
        let verdict = if found.is_ok() {
            Verdict::Superseded
        } else {
            Verdict::Rejected
        };
        manager.judge(id, verdict)?;
    }
    let seconds = run.finished_at.unwrap_or(run.created_at) - run.created_at;
    Ok(json!({
        "kind": what, "ok": found.is_ok(), "why": found.err(), "seconds": seconds,
        "run": id, "model": run.model, "config": run.local_config, "tools": run.tools,
        "input_tokens": run.usage.as_ref().filter(|u| u.has_tokens() && !u.input_incomplete).map(|u| u.input_tokens),
        "queue_seconds": run.started_at.map(|t| t - run.created_at),
    }))
}

/// Submit before waiting. The core owns all slots and its existing dispatch
/// checks apply unchanged, including a fresh check that the model is local.
async fn load_trial(
    manager: &Arc<Manager>,
    model: &str,
    dir: &Path,
    server: &str,
) -> Result<Vec<Value>> {
    let mut done = Vec::new();
    for n in [1, 2, 4, 8] {
        let before = pi::gauges(server).await;
        let start = std::time::Instant::now();
        let mut ids = Vec::new();
        let mut rows = Vec::new();
        for i in 0..n {
            let req: RunRequest = serde_json::from_value(json!({
                "action": "ask", "mode": Mode::ReadOnly, "provider": "pi", "model": model, "cwd": dir,
                "task": format!("Sample {i} of {n}. {LOGS}"),
                "timeout_secs": LIMIT, "session": "cli",
                "requirements": {"preference": "local-only", "task_kind": oms_core::usage::TRIAL}
            })).map_err(|e| Failure::invalid(e.to_string()))?;
            match manager.start(req).await {
                Ok(started) => ids.push(started.run.id),
                Err(e) => rows.push(json!({"ok": false, "why": e.message})),
            }
        }
        for id in &ids {
            rows.push(score(manager, id, "logs").await?);
        }
        let elapsed = start.elapsed();
        let after = pi::gauges(server).await;
        let interval = before
            .as_ref()
            .zip(after.as_ref())
            .and_then(|(a, b)| b.interval(a, start.elapsed()));
        let passed = rows.iter().filter(|r| r["ok"] == true).count();
        let ok = passed == n;
        eprintln!(
            "{n} requests: {passed} passed in {} ms",
            elapsed.as_millis()
        );
        done.push(json!({
            "kind": format!("load-{n}"), "ok": ok, "requests": n, "passed": passed,
            "wall_ms": elapsed.as_millis(), "workers": manager.cfg.local.workers,
            "before": before, "after": after, "server_interval": interval, "results":rows
        }));
        if !ok {
            break;
        }
    }
    Ok(done)
}
