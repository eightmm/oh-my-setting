use super::*;
use crate::{quota, scrub};
use serde_json::json;
use std::io::Read;

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// For workers and the probe alike: JSON both ways, and no user or project settings,
/// which can carry hooks, MCP servers or an API key helper.
const ISOLATED: &[&str] = &[
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--strict-mcp-config",
    "--setting-sources",
    "",
];

/// A user opening Claude Code under their terminal grant, not a delegated job.
/// Keep the subscription login and JSON transport; let the CLI enforce its own rules.
pub(crate) fn project_chat(job: &Job<'_>) -> Command {
    let mut args = vec![OsString::from("-p")];
    args.extend(ISOLATED.iter().map(OsString::from));
    args.extend(
        [
            "--model",
            &job.model.id,
            "--permission-mode",
            "acceptEdits",
            "--allowedTools",
            "Bash",
            "--permission-prompts",
            "none",
        ]
        .map(OsString::from),
    );
    if let Some(effort) = job.effort {
        args.extend(["--effort", effort].map(OsString::from));
    }
    if let Some(session) = job.resume {
        args.extend(["--resume", session].map(OsString::from));
    }
    Command {
        args,
        stdin: message(job.prompt, None),
        env: Vec::new(),
    }
}

pub fn command(job: &Job<'_>, chat: bool) -> Command {
    // Plan mode is avoided because it may swap the model.
    let mut args = vec![OsString::from("-p")];
    args.extend(ISOLATED.iter().map(OsString::from));
    args.extend(["--permission-prompts", "none", "--model", &job.model.id].map(OsString::from));
    match job.mode {
        // Without a write or shell tool there is nothing to escape with.
        Mode::ReadOnly => {
            args.extend(
                ["--permission-mode", "dontAsk", "--tools", "Read,Grep,Glob"].map(OsString::from),
            );
        }
        Mode::Write => {
            let workflow = job.effort == Some("ultracode");
            let tools = if workflow {
                "Read,Grep,Glob,Edit,Write,Bash,Workflow"
            } else {
                "Read,Grep,Glob,Edit,Write,Bash"
            };
            args.extend(["--permission-mode", "acceptEdits", "--tools", tools].map(OsString::from));
            // Without the rule for Bash the CLI refuses each command that it cannot read
            // itself, as one with a variable, though the sandbox holds it all the same.
            let home = crate::sandbox::home();
            let mut hidden = home.map(|h| crate::sandbox::logins(&h)).unwrap_or_default();
            hidden.extend(Some(job.paths.state.join("web")).filter(|p| p.exists()));
            let mut allow = vec!["Bash"];
            if workflow {
                allow.push("Workflow");
            }
            let settings = serde_json::json!({
                "permissions": {"allow": allow},
                "sandbox": {
                    "enabled": true, "failIfUnavailable": true, "autoAllowBashIfSandboxed": true,
                    "allowUnsandboxedCommands": false, "filesystem": {"denyRead": hidden},
                },
            });
            args.extend(["--settings".into(), settings.to_string().into()]);
        }
    }
    if let Some(effort) = job.effort {
        args.extend(["--effort", effort].map(OsString::from));
    }
    let skills = skills(root(job.cwd), crate::sandbox::home().as_deref());
    // To read only, also in a run that writes; `//` begins an absolute path.
    for (_, _, dir) in &skills {
        args.push(format!("--allowedTools=Read(/{dir}/**)").into());
    }
    let mut prompt = job.prompt.to_string();
    if let Some(session) = job.resume {
        args.extend(["--resume", session].map(OsString::from));
    } else if !chat && !skills.is_empty() {
        prompt.push_str("\n\nSkills: if the task matches one, read its SKILL.md first.\n");
        for (name, about, dir) in &skills {
            prompt.push_str(&format!("- {name}: {about} ({dir}/SKILL.md)\n"));
        }
    }
    Command {
        args,
        stdin: message(&prompt, None),
        env: Vec::new(),
    }
}

fn root(cwd: &Path) -> &Path {
    let mut up = cwd.ancestors();
    up.find(|d| d.join(".git").exists()).unwrap_or(cwd)
}

/// The name, description and folder of each skill in `.agents/skills` of the repository and
/// of the user, the first of a name. Codex, agy and Pi find these themselves; Claude would
/// not even with all of the user's settings.
fn skills(repo: &Path, home: Option<&Path>) -> Vec<(String, String, String)> {
    // Of each place, so that a repository with many leaves room for the user's own.
    const MOST: usize = 12;
    let mut found: Vec<(String, String, String)> = Vec::new();
    let repo = repo.canonicalize().unwrap_or_default();
    for place in [Some(repo.as_path()), home].into_iter().flatten() {
        let dirs = std::fs::read_dir(place.join(".agents/skills"));
        let dirs = dirs.into_iter().flatten().flatten().take(200);
        let mut dirs: Vec<_> = dirs.filter_map(|d| d.path().canonicalize().ok()).collect();
        dirs.sort();
        let most = found.len() + MOST;
        for dir in dirs {
            if found.len() == most {
                break;
            }
            // A link in a repository opens nothing outside it; the user's own may. Never a
            // pipe, which would keep us waiting.
            let inside = |p: &Path| Some(place) == home || p.starts_with(&repo);
            let file = dir.join("SKILL.md").canonicalize().ok();
            let file = file.filter(|f| f.is_file() && inside(f) && inside(&dir));
            let Some(file) = file.and_then(|f| std::fs::File::open(f).ok()) else {
                continue;
            };
            let mut head = Vec::new();
            let _ = file.take(16 << 10).read_to_end(&mut head);
            let head = String::from_utf8_lossy(&head);
            let Some((head, _)) = head
                .strip_prefix("---\n")
                .and_then(|t| t.split_once("\n---"))
            else {
                continue;
            };
            let field = |key: &str| {
                let mut lines = head.lines();
                let mut text = lines.find_map(|l| l.strip_prefix(key))?.trim().to_string();
                if text.starts_with(['>', '|']) {
                    let more = lines.take_while(|l| l.starts_with(' '));
                    text = more.map(str::trim).collect::<Vec<_>>().join(" ");
                }
                let text = scrub::foreign(text.trim_matches(['"', '\'']), false);
                Some(text.chars().take(400).collect::<String>())
            };
            // Of a path with other characters the CLI would make other rules.
            let plain = |c: char| c.is_alphanumeric() || "/._-".contains(c);
            let at = dir.display().to_string();
            if let (Some(name), Some(about)) = (field("name:"), field("description:"))
                && at.chars().all(plain)
                && !found.iter().any(|(n, _, _)| *n == name)
            {
                found.push((name, about, at));
            }
        }
    }
    found
}

/// It reads one that arrives during a turn with the next tool result, and
/// otherwise answers it in a turn of its own. It ends when its input does. A
/// message with a `uuid` is acknowledged once taken in; see `events`.
pub fn message(text: &str, uuid: Option<&str>) -> Vec<u8> {
    let mut row = json!({"type": "user", "message": {"role": "user", "content": text}});
    if let Some(uuid) = uuid {
        row["uuid"] = uuid.into();
    }
    format!("{row}\n").into_bytes()
}

pub fn events(row: &Value) -> Vec<Event> {
    match text(row, "type") {
        "system" if text(row, "subtype") == "init" => {
            vec![Event::Session(text(row, "session_id").into())]
        }
        "assistant" => {
            let Some(message) = row.get("message") else {
                return vec![];
            };
            let mut out = Vec::new();
            if row["parent_tool_use_id"].is_null() {
                out.push(Event::Served(text(message, "model").into()));
                // Repeated blocks carry the same request. Replace, never sum across turns.
                let usage = &message["usage"];
                if let (Some(input), Some(read), Some(write)) = (
                    maybe_count(usage, "input_tokens"),
                    maybe_count(usage, "cache_read_input_tokens"),
                    maybe_count(usage, "cache_creation_input_tokens"),
                ) && let Some(tokens) =
                    input.checked_add(read).and_then(|n| n.checked_add(write))
                {
                    out.push(Event::ContextInput(tokens));
                }
            }
            for part in rows(message, "/content") {
                match text(part, "type") {
                    "thinking" | "redacted_thinking" => out.push(Event::Thinking),
                    "text" => out.push(Event::Text(text(part, "text").into())),
                    "tool_use" => {
                        let name = text(part, "name");
                        let launch = matches!(name, "Agent" | "Task");
                        let key = if launch {
                            text(part, "id")
                        } else {
                            text(row, "parent_tool_use_id")
                        };
                        let detail = if launch {
                            let role = text(&part["input"], "subagent_type");
                            if role.len() <= 64
                                && role
                                    .bytes()
                                    .all(|c| c.is_ascii_alphanumeric() || b"_:-".contains(&c))
                            {
                                role.to_owned()
                            } else {
                                String::new()
                            }
                        } else {
                            brief(&part["input"])
                        };
                        out.push(if (1..=128).contains(&key.len()) {
                            Event::AgentTool {
                                key: key.into(),
                                launch,
                                name: name.into(),
                                detail,
                            }
                        } else {
                            Event::Tool {
                                name: name.into(),
                                detail,
                                failed: false,
                            }
                        });
                    }
                    _ => {}
                }
            }
            out
        }
        // Claude 2.1.352 says so once it has taken the message in for a turn,
        // also while that turn is still waiting for its API.
        "command_lifecycle" if text(row, "state") == "queued" => {
            vec![Event::Received(text(row, "command_uuid").into())]
        }
        "rate_limit_event" => {
            let info = row.get("rate_limit_info").cloned().unwrap_or_default();
            let paid = info.get("isUsingOverage") == Some(&Value::Bool(true));
            let refused = text(&info, "status") == "rejected";
            let resets = info.get("resetsAt").and_then(Value::as_i64);
            let mut out: Vec<_> = paid.then_some(Event::Overage).into_iter().collect();
            out.extend(resets.filter(|_| refused).map(Event::Resets));
            out
        }
        // Only while the CLI itself waits for the limit to reset.
        "system" if text(row, "subtype") == "api_retry" => row
            .pointer("/usage_limit/resets_at")
            .and_then(Value::as_i64)
            .map(Event::Resets)
            .into_iter()
            .collect(),
        "result" => {
            let usage = row.get("usage").cloned().unwrap_or_default();
            let mut out = vec![Event::Usage(separate_cache(
                maybe_count(&usage, "input_tokens"),
                maybe_count(&usage, "output_tokens"),
                usage.get("cache_read_input_tokens"),
                usage.get("cache_creation_input_tokens"),
            ))];
            if let Some(models) = row
                .get("model_usage_since_last_result")
                .or_else(|| row.get("modelUsage"))
                .and_then(Value::as_object)
            {
                for (model, detail) in models.iter().take(64) {
                    if let Some(size) = maybe_count(detail, "contextWindow").filter(|&n| n > 0) {
                        out.push(Event::ContextWindow(model.clone(), size));
                    }
                }
            }
            let failed = row.get("is_error") == Some(&Value::Bool(true));
            out.push(if text(row, "subtype") == "success" && !failed {
                Event::Done(Some(text(row, "result").into()))
            } else {
                let errors: Vec<_> = rows(row, "/errors").filter_map(Value::as_str).collect();
                let message = match (text(row, "result"), errors.is_empty()) {
                    ("", true) => text(row, "subtype").to_string(),
                    ("", false) => errors.join("; "),
                    (result, _) => result.to_string(),
                };
                Event::Error(classify(&message, 1))
            });
            out
        }
        _ => vec![],
    }
}

fn model(row: &Value, quota: Option<&quota::Quota>) -> ModelInfo {
    let id = text(row, "value");
    let efforts = row.get("supportedEffortLevels").and_then(Value::as_array);
    // Some models have a limit of their own beside the plan's.
    let mut groups = quota
        .into_iter()
        .flat_map(|q| &q.windows)
        .filter_map(|w| w.group.as_deref());
    let own = groups.find(|g| id.contains(g));
    // Claude lists the current release under a floating value, and older
    // releases under full IDs. Never send a display label as a selector.
    let alias_version = text(row, "displayName")
        .split_once(' ')
        .filter(|(family, version)| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_alphabetic())
                && family.eq_ignore_ascii_case(id)
                && version.len() <= 24
                && version.contains('.')
                && version.split('.').all(|n| {
                    !n.is_empty()
                        && n.bytes().all(|b| b.is_ascii_digit())
                        && n.parse::<u32>().is_ok()
                })
        })
        .map(|(_, version)| version.to_owned());
    ModelInfo {
        alias_version,
        context_window: maybe_count(row, "contextWindow").filter(|&n| n > 0),
        efforts: efforts
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(Into::into)
            .collect(),
        quota_group: Some(own.unwrap_or("plan").into()),
        ..ModelInfo::named(id)
    }
}

/// The catalog and the plan limits over the CLI's control stream. No prompt is
/// sent, so no model is called.
async fn control(p: &Probe<'_>) -> Result<[Value; 2]> {
    let args = [ISOLATED, &["--no-session-persistence", "-p"]].concat();
    let input = concat!(
        r#"{"type":"control_request","request_id":"0","request":{"subtype":"initialize"}}"#,
        "\n",
        r#"{"type":"control_request","request_id":"1","request":{"subtype":"get_usage","skip_behaviors":true}}"#,
        "\n",
    );
    p.ask(&args, input, |row| {
        let reply = row.get("response")?;
        let at = text(reply, "request_id").parse().ok()?;
        Some((at, reply.get("response").cloned().unwrap_or_default()))
    })
    .await
}

pub async fn probe(p: &Probe<'_>, s: &mut Status) {
    let (login, control) = tokio::join!(process::capture(p.spec(&["auth", "status"])), control(p));
    match control {
        Ok([hello, usage]) => {
            s.quota = quota::claude_usage(&usage);
            if usage.pointer("/rate_limits/extra_usage/spend_limit_reached")
                == Some(&Value::Bool(true))
            {
                s.notes
                    .push("extra usage spend limit reached: credits can't pay".into());
            }
            s.models_source = "claude initialize".into();
            s.models = rows(&hello, "/models")
                .filter(|m| text(m, "value") != "default")
                .map(|m| model(m, s.quota.as_ref()))
                .collect();
        }
        Err(e) => s.unread(format!("usage: {e}")),
    }
    if s.models.is_empty() {
        // These aliases always track the latest.
        s.models_source = "cli aliases".into();
        s.models = ["haiku", "sonnet", "opus", "fable"]
            .map(|id| ModelInfo {
                efforts: EFFORTS.iter().map(|e| e.to_string()).collect(),
                ..ModelInfo::named(id)
            })
            .into();
    }
    // A logged-out CLI prints the same JSON with a non-zero exit.
    let row = match login {
        Ok((_, out, err)) => match serde_json::from_str::<Value>(&out) {
            Ok(row) => row,
            Err(_) => {
                s.notes.push(format!("auth status: {}", classify(&err, 1)));
                return;
            }
        },
        Err(e) => {
            s.notes.push(format!("auth status: {e}"));
            return;
        }
    };
    if row.get("loggedIn") != Some(&Value::Bool(true)) {
        s.auth = Auth::Required;
        return;
    }
    s.auth = Auth::Ok;
    s.auth_method = Some(text(&row, "authMethod").into());
    s.account = fingerprint(text(&row, "orgId"));
    s.plan = row
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(Into::into);
    s.billing = match (text(&row, "authMethod"), text(&row, "apiProvider")) {
        ("claude.ai", "firstParty") if s.plan.is_some() => Billing::Subscription,
        ("api_key", _) => Billing::Metered,
        (_, provider) if provider != "firstParty" => Billing::Metered,
        (method, _) => {
            let text = format!("a `{method}` login does not show which plan pays for it");
            s.notes.push(text);
            Billing::Unknown
        }
    };
    // A plan always has limits: an answer without them is a failed reading.
    if s.billing == Billing::Subscription && s.quota.is_none() && s.unread.is_none() {
        s.unread("plan limits could not be read".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_steps_reference_the_launch_without_its_prompt() {
        let launch = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Agent","input":{"subagent_type":"Explore","prompt":"private"}}]}});
        let child = json!({"type":"assistant","parent_tool_use_id":"a","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"src/lib.rs"}}]}});
        for (row, start, summary) in [(launch, true, "Explore"), (child, false, "src/lib.rs")] {
            assert!(
                matches!(events(&row).last(), Some(Event::AgentTool {key, launch, detail, ..}) if key == "a" && *launch == start && detail == summary)
            );
        }
    }

    /// Recorded from Claude 2.1.352 for a message sent with that uuid.
    #[test]
    fn reasoning_only_reports_the_phase() {
        let row = json!({"type":"assistant","message":{"model":"test","content":[{"type":"thinking","thinking":"private"}]}});
        assert_eq!(
            events(&row),
            [Event::Served("test".into()), Event::Thinking]
        );
    }

    #[test]
    fn a_message_with_a_uuid_is_confirmed_when_read() {
        let row = json!({"type": "command_lifecycle",
            "command_uuid": "11111111-2222-3333-4444-555555555555", "state": "queued",
            "uuid": "67b0607b-774c-43e7-8e41-c4f7e503d895", "session_id": "s"});
        assert_eq!(
            events(&row),
            [Event::Received(
                "11111111-2222-3333-4444-555555555555".into()
            )]
        );
        let sent: Value = serde_json::from_slice(&message("x", Some("u"))).unwrap();
        assert_eq!(sent["uuid"], "u");
    }

    #[test]
    fn shared_skills_are_named_and_a_repository_opens_nothing_else() {
        let at = std::env::temp_dir().join(format!("oms-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        let (home, repo) = (at.join("home"), at.join("repo"));
        let put = |dir: PathBuf, text: &str| {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), text).unwrap();
        };
        put(
            home.join(".agents/skills/papers"),
            "---\nname: papers\ndescription: >\n  Find\n  papers.\n---\nbody\n",
        );
        put(home.join(".agents/skills/none"), "no head\n");
        put(
            home.join(".agents/skills/own"),
            "---\nname: own\ndescription: theirs\n---\n",
        );
        put(
            repo.join(".agents/skills/own"),
            "---\nname: own\ndescription: \"ours\"\n---\n",
        );
        put(
            home.join("private"),
            "---\nname: leak\ndescription: x\n---\n",
        );
        std::os::unix::fs::symlink(home.join("private"), repo.join(".agents/skills/leak")).unwrap();
        std::fs::create_dir_all(repo.join(".agents/skills/in")).unwrap();
        let link = repo.join(".agents/skills/in/SKILL.md");
        std::os::unix::fs::symlink(home.join("private/SKILL.md"), link).unwrap();
        let long = "가".repeat(9000);
        let text = |n: &str| format!("---\nname: {n}\ndescription: long\n---\n{n}{long}");
        for n in ["z", "zz", "zzz"] {
            put(home.join(".agents/skills").join(n), &text(n));
        }
        let found = skills(&repo, Some(&home));
        let _ = std::fs::remove_dir_all(&at);
        let shown: Vec<_> = found
            .iter()
            .map(|(n, d, _)| (n.as_str(), d.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("own", "ours"),
                ("papers", "Find papers."),
                ("z", "long"),
                ("zz", "long"),
                ("zzz", "long")
            ]
        );
        assert!(
            found[1].2.ends_with("/home/.agents/skills/papers"),
            "{found:?}"
        );
    }

    /// The allowed event is recorded from Claude 2.1.352; a refusal differs in
    /// its status. The retry row is as the CLI documents it.
    #[test]
    fn a_refusing_limit_says_when_it_resets() {
        let limit = |status: &str| {
            json!({"type": "rate_limit_event", "rate_limit_info": {"status": status,
                "resetsAt": 1797724800, "rateLimitType": "seven_day", "isUsingOverage": false}})
        };
        assert_eq!(events(&limit("allowed")), []);
        assert_eq!(events(&limit("rejected")), [Event::Resets(1797724800)]);
        let retry = json!({"type": "system", "subtype": "api_retry", "attempt": 1,
            "usage_limit": {"rate_limit_type": "five_hour", "resets_at": 1797724800}});
        assert_eq!(events(&retry), [Event::Resets(1797724800)]);
    }
}
