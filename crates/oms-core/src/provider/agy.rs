use super::*;
use crate::quota;
use serde_json::json;

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// A user opening Antigravity under their terminal grant, not a delegated job.
/// Keep credit-overage and MCP guards while running in the project checkout.
pub(crate) fn project_chat(job: &Job<'_>) -> Command {
    let mut settings = json!({});
    if !job.cfg.billing.allow_credit_overage {
        settings["useG1Credits"] = json!(false);
    }
    settings["permissions"] = json!({"deny": ["mcp(*)"]});
    let model = match job.effort {
        Some(effort) if !job.model.efforts.is_empty() => format!("{}-{effort}", job.model.id),
        _ => job.model.id.clone(),
    };
    let mut args: Vec<OsString> = [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--model",
        &model,
        "--settings",
        &settings.to_string(),
        "--mode",
        "auto",
    ]
    .map(Into::into)
    .into();
    if let Some(session) = job.resume {
        args.extend(["--conversation", session].map(OsString::from));
    }
    let line = json!({"event": "user", "message": {"content": job.prompt}});
    Command {
        args,
        stdin: format!("{line}\n").into_bytes(),
        env: Vec::new(),
    }
}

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
        env: Vec::new(),
    }
}

fn tokens(row: &Value) -> Usage {
    let usage = &row["usage"];
    separate_cache(
        maybe_count(usage, "input_tokens"),
        maybe_count(usage, "output_tokens"),
        usage.get("cache_read_tokens"),
        None,
    )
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
                ("agent_response", state) => {
                    if !text(step, "text_delta").is_empty() {
                        out.push(Event::Delta(text(step, "text_delta").into()));
                    }
                    if matches!(state, "DONE" | "ERROR") {
                        out.push(Event::StepUsage(
                            maybe_count(step, "step_index"),
                            tokens(step),
                        ));
                    }
                }
                _ => {}
            }
        }
        "result" => {
            let result = &row["result"];
            out.push(Event::Usage(tokens(result)));
            out.push(if text(result, "status") == "SUCCESS" {
                Event::Done(Some(text(result, "response").into()))
            } else {
                let message = match text(result, "error") {
                    "" => text(result, "status"),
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
    let (models, usage) = tokio::join!(p.text(&["models"]), p.json(&["usage", "--json"]));
    let groups = usage.as_ref().map_or(Vec::new(), quota::agy_groups);
    match models {
        Ok(list) => {
            s.models_source = "agy models".into();
            s.models = catalog(&list, &groups);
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
                // `agy usage` names groups of models and no tier, and the tier
                // behind a programme's allowance is not Google AI Ultra by default.
                s.plan = Some("tier not reported".into());
                let names = groups.iter().map(|(g, _)| g.as_str()).collect::<Vec<_>>();
                s.notes.push(format!(
                    "entitlement: agy reports quota groups ({}) and no tier",
                    names.join(", ")
                ));
            } else {
                s.notes
                    .push("usage: no valid allowance reading; subscription not confirmed".into());
            }
        }
        Ok(row) => s
            .notes
            .push(format!("usage: {}", classify(text(&row, "error"), 1))),
        Err(e) => {
            if e.kind == FailureKind::AuthRequired {
                s.auth = Auth::Required;
                s.notes.push(format!("usage: {e}"));
            } else {
                s.unread(format!("usage: {e}"));
            }
        }
    }
}

/// `slug<TAB>label` lines; the effort is a suffix of the slug. A model's quota
/// group is the one whose usage listing names its label; the slug prefix only
/// stands in when usage does not say.
fn catalog(list: &str, groups: &[(String, Vec<String>)]) -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = Vec::new();
    for (slug, label) in list
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(slug, label)| (slug.trim(), label.trim()))
    {
        let (id, effort) = match slug.rsplit_once('-') {
            Some((id, effort)) if EFFORTS.contains(&effort) => (id, Some(effort)),
            _ => (slug, None),
        };
        let at = models.iter().position(|m| m.id == id).unwrap_or_else(|| {
            // Parentheses can name a distinct model, not just its effort.
            // Prefer an exact label even if a shorter label comes first.
            let listed = |name: &str| {
                groups
                    .iter()
                    .find(|(_, names)| names.iter().any(|n| n == name))
                    .map(|(group, _)| group.as_str())
            };
            let group = listed(label)
                .or_else(|| {
                    let (bare, suffix) = label.rsplit_once(" (")?;
                    if suffix.strip_suffix(')')?.eq_ignore_ascii_case(effort?) {
                        listed(bare)
                    } else {
                        None
                    }
                })
                .or_else(|| match id.split('-').next()? {
                    "gemini" => Some("gemini"),
                    "claude" | "gpt" => Some("3p"),
                    _ => None,
                });
            models.push(ModelInfo {
                quota_group: group.map(Into::into),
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
        let models = catalog(list, &[]);
        assert_eq!(models[0].id, "gemini-4-neon");
        assert_eq!(models[0].efforts, ["low", "high"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("low"));
        assert!(models[1].efforts.is_empty());
        assert_eq!(models[2].quota_group.as_deref(), Some("3p"));
    }

    #[test]
    fn a_variant_is_not_its_parent_and_an_unlisted_family_has_no_known_pool() {
        let groups = [
            ("first".into(), vec!["Orchestrator".into(), "Test".into()]),
            ("second".into(), vec!["Orchestrator (Variant)".into()]),
        ];
        let models = catalog(
            "custom-variant\tOrchestrator (Variant)\ncustom-high\tTest (High)\nother\tOther\n",
            &groups,
        );
        assert_eq!(models[0].quota_group.as_deref(), Some("second"));
        assert_eq!(models[1].quota_group.as_deref(), Some("first"));
        assert_eq!(models[2].quota_group, None);
        assert_eq!(models[2].vendor, None);
    }

    fn fixture(name: &str) -> String {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn the_real_usage_and_models_listings_give_each_model_its_group() {
        let usage: Value = serde_json::from_str(&fixture("agy/usage.json")).unwrap();
        let groups = quota::agy_groups(&usage);
        assert_eq!(groups.len(), 2);
        let models = catalog(&fixture("agy/models.txt"), &groups);
        let group = |id: &str| {
            let model = models.iter().find(|m| m.id == id).unwrap();
            model.quota_group.clone().unwrap()
        };
        assert_eq!(group("gemini-4-neon"), "gemini");
        assert_eq!(group("gemini-pro-orchestrator-neon"), "gemini");
        assert_eq!(group("claude-sonnet-5-5"), "3p");
        // Without usage the prefix rule stands in.
        let bare = catalog(&fixture("agy/models.txt"), &[]);
        assert_eq!(bare[0].quota_group.as_deref(), Some("gemini"));
    }

    #[test]
    fn a_claude_served_run_asked_as_gemini_is_a_mismatch() {
        let served = |name: &str| {
            fixture(name)
                .lines()
                .flat_map(|l| events(&serde_json::from_str(l).unwrap()))
                .find_map(|e| match e {
                    Event::Served(model) => Some(model),
                    _ => None,
                })
                .unwrap()
        };
        let check = |name, asked| crate::served::check(asked, &served(name));
        use crate::served::Served;
        assert_eq!(
            check("streams/agy.jsonl", "gemini-4-neon"),
            Served::OtherVendor
        );
        assert_eq!(
            check("streams/agy.jsonl", "claude-sonnet-5-5"),
            Served::Same
        );
        assert_eq!(
            check("streams/agy-gemini.jsonl", "gemini-4-neon"),
            Served::Same
        );
    }

    #[test]
    fn credits_stay_off_for_a_fresh_run_and_a_resumed_one() {
        let (cfg, model) = (Config::default(), ModelInfo::named("gemini-4-neon"));
        let at = PathBuf::from("/nowhere");
        let paths = crate::config::Paths {
            config: at.clone(),
            state: at.clone(),
            data: at.clone(),
        };
        for resume in [None, Some("conv")] {
            let job = Job {
                prompt: "x",
                model: &model,
                effort: None,
                mode: Mode::ReadOnly,
                resume,
                cfg: &cfg,
                paths: &paths,
                cwd: &at,
                copy: None,
                sandbox: None,
            };
            let args = command(&job).args;
            let at = args.iter().position(|a| a == "--settings").unwrap();
            let settings: Value = serde_json::from_str(args[at + 1].to_str().unwrap()).unwrap();
            assert_eq!(settings["useG1Credits"], false);
            assert_eq!(args.iter().any(|a| a == "--conversation"), resume.is_some());
        }
    }
}
