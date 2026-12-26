//! `oms models --try`: gives a local model small work in a throwaway repository, so that
//! it can take unnamed work of the kinds it managed without a first try on real files.
use oms_core::{
    provider::Billing,
    runs::Manager,
    types::{Action, Failure, FailureKind, Mode, Result, RunRecord, RunRequest, Verdict},
    workspace::git,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// Long for a small task, short for a server that hangs.
const LIMIT: u64 = 180;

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
pub async fn run(manager: &Arc<Manager>, model: &str, skills: bool) -> Result<Option<Vec<Value>>> {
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
    let dir = std::env::temp_dir().join(format!("oms-try-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let done = tokio::select! {
        done = steps(manager, model, &dir, skills) => done.map(Some),
        () = crate::stop_signal() => {
            manager.shutdown().await;
            Ok(None)
        }
    };
    std::fs::remove_dir_all(&dir)?;
    done
}

async fn steps(
    manager: &Arc<Manager>,
    model: &str,
    dir: &Path,
    skills: bool,
) -> Result<Vec<Value>> {
    std::fs::write(dir.join("greet.sh"), "echo \"$1 $1\"\n")?;
    let total = |sum: &str| format!("awk '{{ s {sum} $1 }} END {{ print s }}' \"$1\"\n");
    std::fs::write(dir.join("total.sh"), total("+="))?;
    if skills {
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
            (Action::Ask, "logs", "Read events. Return only the most frequent error code and its count separated by one space."),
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
        let run = manager.wait(&id).await?;
        let found = judge(&run, what, &manager.store.result(&id)?);
        if what == "write" && found.is_ok() {
            first = Some(id.clone());
        }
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
        done.push(json!({"kind": what, "ok": found.is_ok(), "why": found.err(), "seconds": seconds, "run": id, "model": run.model, "config": run.local_config, "tools": run.tools, "input_tokens": run.usage.as_ref().map(|u| u.input_tokens)}));
    }
    Ok(done)
}
