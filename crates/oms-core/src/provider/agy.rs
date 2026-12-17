use super::*;
use crate::quota;
use serde_json::json;

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub fn command(job: &Job<'_>) -> Command {
    let overage = job.cfg.billing.allow_credit_overage;
    let mut settings = json!({});
    if !overage {
        settings["useG1Credits"] = json!(false);
    }
    let mode = match job.mode {
        Mode::ReadOnly => {
            settings["permissions"] = json!({"deny":
                ["write_file(*)", "edit_file(*)", "command(*)", "mcp(*)"]});
            None
        }
        Mode::Write => {
            settings["permissions"] = json!({"deny": ["mcp(*)"]});
            Some("auto")
        }
    };
    let model = match job.effort {
        Some(effort) if !job.model.efforts.is_empty() => format!("{}-{effort}", job.model.id),
        _ => job.model.id.clone(),
    };
    let mut args: Vec<OsString> = [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--sandbox",
        "--model",
        &model,
        "--settings",
        &settings.to_string(),
    ]
    .map(Into::into)
    .into();
    if let Some(mode) = mode {
        args.extend(["--mode", mode].map(OsString::from));
    }
    if let Some(session) = job.resume {
        args.extend(["--conversation", session].map(OsString::from));
    }
    let line = json!({"event": "user", "message": {"content": job.prompt}});
    Command {
        args,
        stdin: format!("{line}\n").into_bytes(),
    }
}

pub fn events(row: &Value) -> Vec<Event> {
    let mut out = Vec::new();
    match text(row, "event") {
        "init" => {
            out.push(Event::Session(text(row, "conversation_id").into()));
            if let Some(model) = row.pointer("/init/model").and_then(Value::as_str) {
                out.push(Event::Served(model.into()));
            }
        }
        "step_update" => {
            let Some(step) = row.get("step_update") else {
                return out;
            };
            match (text(step, "step_type"), text(step, "state")) {
                ("tool", state @ ("ACTIVE" | "ERROR")) => out.push(Event::Tool {
                    name: text(step, "tool_name").into(),
                    detail: brief(
                        step.pointer("/tool_info/parameters")
                            .unwrap_or(&Value::Null),
                    ),
                    failed: state == "ERROR",
                }),
                ("agent_response", _) if !text(step, "text_delta").is_empty() => {
                    out.push(Event::Delta(text(step, "text_delta").into()));
                }
                _ => {}
            }
        }
        "result" => {
            let result = row.get("result").cloned().unwrap_or_default();
            let usage = result.get("usage").cloned().unwrap_or_default();
            // Unlike the others, agy counts cached input separately.
            let cached = count(&usage, "cache_read_tokens");
            out.push(Event::Usage(Usage {
                input_tokens: count(&usage, "input_tokens") + cached,
                output_tokens: count(&usage, "output_tokens"),
                cached_tokens: cached,
                ..Usage::default()
            }));
            out.push(if text(&result, "status") == "SUCCESS" {
                Event::Done(Some(text(&result, "response").into()))
            } else {
                let message = match text(&result, "error") {
                    "" => text(&result, "status"),
                    error => error,
                };
                Event::Error(classify(message, 1))
            });
        }
        _ => {}
    }
    out
}

pub async fn probe(p: &Probe<'_>, s: &mut Status) {
    s.supports = Supports {
        streaming: true,
        resume: true,
        read_only: true,
        write: true,
        ..Supports::default()
    };
    let (models, usage) = tokio::join!(p.text(&["models"]), p.json(&["usage", "--json"]));
    match models {
        Ok(list) => {
            s.models_source = "agy models".into();
            s.models = catalog(&list);
        }
        Err(e) => s.notes.push(format!("model catalog: {e}")),
    }
    match usage {
        // Only a plan login has an account quota; key logins are refused here.
        Ok(row) if text(&row, "status") == "SUCCESS" => {
            s.quota = quota::agy(&row);
            if let Some(quota) = &mut s.quota {
                // Every run switches credits off for itself; see `command`.
                if !p.cfg.billing.allow_credit_overage {
                    quota.overage = quota::Overage::Disabled;
                }
                (s.auth, s.billing) = (Auth::Ok, Billing::Subscription);
                s.auth_method = Some("google account".into());
            }
        }
        Ok(row) => s
            .notes
            .push(format!("usage: {}", classify(text(&row, "error"), 1))),
        Err(e) => {
            if e.kind == FailureKind::AuthRequired {
                s.auth = Auth::Required;
            }
            s.notes.push(format!("usage: {e}"));
        }
    }
}

/// `slug<TAB>label` lines; the effort is a suffix of the slug.
fn catalog(list: &str) -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = Vec::new();
    for slug in list
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(slug, _)| slug.trim())
    {
        let (id, effort) = match slug.rsplit_once('-') {
            Some((id, effort)) if EFFORTS.contains(&effort) => (id, Some(effort)),
            _ => (slug, None),
        };
        let at = models.iter().position(|m| m.id == id).unwrap_or_else(|| {
            let group = if id.starts_with("gemini") {
                "gemini"
            } else {
                "3p"
            };
            models.push(ModelInfo {
                quota_group: Some(group.into()),
                ..ModelInfo::named(id)
            });
            models.len() - 1
        });
        if let Some(effort) = effort {
            models[at].efforts.push(effort.into());
        }
    }
    for model in &mut models {
        model
            .efforts
            .sort_by_key(|e| EFFORTS.iter().position(|x| x == e));
        // A slug without its effort is not a valid model name.
        model.default_effort = model
            .efforts
            .iter()
            .find(|e| *e == "medium")
            .or(model.efforts.first())
            .cloned();
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_fold_into_models_with_efforts_and_quota_groups() {
        let list = "gemini-4-neon-high\tNeon\ngemini-4-neon-low\tNeon\n\
                    gemini-pro-orchestrator\tOrchestrator\nclaude-opus-5-5-medium\tOpus\n";
        let models = catalog(list);
        assert_eq!(models[0].id, "gemini-4-neon");
        assert_eq!(models[0].efforts, ["low", "high"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("low"));
        assert!(models[1].efforts.is_empty());
        assert_eq!(models[2].quota_group.as_deref(), Some("3p"));
    }
}
