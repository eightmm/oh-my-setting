//! Advisory session memory. Only the peer runtime decides whether a call is allowed.
use crate::{Output, common::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

// Advisory memory only. Keys are hashes of observed operations, never prompts.
#[derive(Deserialize, Serialize)]
struct Opportunity {
    kind: String,
    key: String,
    at: u64,
    boundary: bool,
    busy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    #[serde(default)]
    scope: String,
    recent: Vec<String>,
    edited: bool,
    failed_command: String,
    failures: u32,
    #[serde(default)]
    other_failures: Vec<(String, u32)>,
    #[serde(default)]
    opportunities: Vec<Opportunity>,
    #[serde(default)]
    nudged: Vec<(String, String)>,
    #[serde(default)]
    areas: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    area_cwd: Option<String>,
    // Import the pre-queue advisory at the first boundary after upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deferred: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    deferred_boundary: bool,
    last_opportunity: String,
    last_nudge: Option<u64>,
    announced: Vec<String>,
    last_restore: Option<u64>,
}

fn check(command: &str) -> bool {
    if command.contains(['|', ';', '&', '\n'])
        || command
            .split_ascii_whitespace()
            .any(|arg| matches!(arg, "--help" | "-h" | "--version" | "--list"))
    {
        return false;
    }
    cached_regex!(r"^(?:\./verify|(?:\./)?scripts/check\.sh|cargo (?:\+\S+ )?(?:test|check|clippy)|(?:npm|pnpm|yarn|go|make) test|(?:python3? -m )?pytest)(?:\s|$)")
        .is_match(command)
}

// The plan engine prints the transition only after saving it. Ignore other
// checkouts, shell chains and arbitrary output containing the word "blocked".
fn task_receipt(command: &str, response: &Value) -> Option<(&'static str, String)> {
    let args = command.strip_prefix("oms agent-plan ")?;
    if args.len() > 4096 || args.contains(['|', ';', '&', '\n', '$', '`', '<', '>']) {
        return None;
    }
    let words = shlex::split(args)?;
    let (action, rest) = words.split_first()?;
    let (pairs, remainder) = rest.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut fields = std::collections::BTreeMap::new();
    for [key, value] in pairs {
        if value.is_empty() || fields.insert(key.as_str(), value.as_str()).is_some() {
            return None;
        }
    }
    let receipt = text(response, "stdout").trim_end();
    let allowed = |keys: &[&str]| fields.keys().all(|k| keys.contains(k));
    let valid = |id: &str| identifier(id, 160);
    let id = fields.get("--id").copied().filter(|id| valid(id));
    match action.as_str() {
        "block"
            if allowed(&["--id", "--lease-id", "--reason"])
                && fields.contains_key("--reason")
                && receipt == format!("plan: {} -> blocked", id?) =>
        {
            Some(("task_blocked", hash(format!("task:{0}", id?))))
        }
        "review"
            if allowed(&["--id", "--lease-id", "--artifact", "--patch"])
                && receipt == format!("plan: {} -> review", id?) =>
        {
            Some(("task_review", hash(format!("task:{0}", id?))))
        }
        "reopen" if allowed(&["--id"]) && receipt == format!("plan: {} -> ready", id?) => {
            Some(("reopened", hash(format!("task:{0}", id?))))
        }
        "add"
            if allowed(&[
                "--id",
                "--title",
                "--discovered-from",
                "--allowed",
                "--verify",
            ]) && valid(fields.get("--discovered-from")?) =>
        {
            let recorded = receipt.strip_prefix("plan: added ")?.split_once(" (")?.0;
            (valid(recorded)
                && fields.get("--id").is_none_or(|v| *v == recorded)
                && receipt == format!("plan: added {recorded} ({})", fields.get("--title")?))
            .then(|| ("task_discovered", hash(format!("task:{recorded}"))))
        }
        _ => None,
    }
}

// A new signal can run alongside the roots already observed at discovery.
// When a root was added later it may already cover this issue. Wait for it.
fn active_roots(view: &Value) -> Option<String> {
    let pending = view["sessionPending"].as_u64()?;
    if pending == 0 {
        return None;
    }
    let roots = view["calls"]
        .as_array()?
        .iter()
        .filter(|row| matches!(text(row, "status"), "queued" | "running" | "cancelling"))
        .filter_map(|row| row["request_id"].as_str())
        .collect::<Vec<_>>();
    (roots.len() as u64 == pending)
        .then(|| hash(format!("{}:{roots:?}", text(view, "noticeScope"))))
}

impl State {
    fn resolve(&mut self, key: &str) {
        self.opportunities.retain(|o| o.key != key);
        self.nudged.retain(|(k, _)| k != key);
    }

    fn prepare(&mut self, view: &Value, now: u64) {
        let scope = text(view, "noticeScope");
        if !scope.is_empty() && self.scope != scope {
            if !self.scope.is_empty() {
                let announced = std::mem::take(&mut self.announced);
                *self = Self {
                    announced,
                    ..Self::default()
                };
            }
            self.scope = scope.into();
        }
        for id in &mut self.announced {
            if id.is_ascii() {
                id.truncate(32);
            }
        }
        // Old task hints hashed the command and cannot be matched to a reopen by ID.
        if let Some((kind, key)) = self.deferred.take()
            && !kind.starts_with("task_")
        {
            self.opportunities.push(Opportunity {
                kind,
                key,
                at: now,
                busy: None,
                task: None,
                boundary: std::mem::take(&mut self.deferred_boundary),
            });
        }
        self.opportunities
            .retain(|o| now.saturating_sub(o.at) < 7200);
    }

    #[cfg(test)]
    fn tool(&mut self, v: &Value) -> Option<(&'static str, String)> {
        self.scoped_tool(v, "")
    }

    fn scoped_tool(&mut self, v: &Value, scope: &str) -> Option<(&'static str, String)> {
        let response = &v["tool_response"];
        let id = text(v, "tool_use_id");
        if id.is_empty()
            || v["is_interrupt"] == true
            || v["tool_input"]["run_in_background"] == true
            || response["interrupted"] == true
            || !response["backgroundTaskId"].is_null()
        {
            return None;
        }
        let fingerprint = hash(id);
        if self.recent.contains(&fingerprint) {
            return None;
        }
        let tool = text(v, "tool_name");
        let command = text(&v["tool_input"], "command").trim();
        let exit = response["exit_code"]
            .as_i64()
            .or_else(|| response["exitCode"].as_i64())
            .or_else(|| {
                if event(v) != "PostToolUseFailure" {
                    return None;
                }
                cached_regex!(r"^Exit code (\d+)\b").captures(text(v, "error"))?[1]
                    .parse()
                    .ok()
            });
        if matches!(exit, Some(130 | 141 | 143)) {
            return None;
        }
        let failed = event(v) == "PostToolUseFailure"
            || response["success"] == false
            || v["success"] == false
            || exit.is_some_and(|n| n != 0);
        let mut task = None;
        let operation = text(v, "operation_sha256");
        let native_error = event(v) == "PostToolUseFailure"
            && matches!(
                tool,
                "invoke_subagent" | "swarm" | "run_workflow" | "manage_subagents"
            )
            && operation.len() == 64
            && operation.bytes().all(|b| b.is_ascii_hexdigit());
        if native_error || tool == "Bash" && !command.is_empty() {
            let mut digest = if native_error {
                format!("agy:{operation}")
            } else {
                hash(command)
            };
            if !scope.is_empty() {
                digest = hash(format!("{scope}:{digest}"));
            }
            if failed {
                self.opportunities
                    .retain(|o| o.kind != "verification" || o.key != digest);
                self.nudged
                    .retain(|(k, kind)| kind != "verification" || k != &digest);
                // Search and comparison utilities use exit 1 for ordinary results.
                if exit == Some(1)
                    && matches!(
                        command.split_ascii_whitespace().next(),
                        Some("rg" | "grep" | "diff" | "test" | "[")
                    )
                {
                    return None;
                }
                if self.failed_command != digest {
                    // Keep the previous single-command state readable across upgrades.
                    let count = self
                        .other_failures
                        .iter()
                        .position(|(cmd, _)| cmd == &digest)
                        .map_or(0, |index| self.other_failures.remove(index).1);
                    let previous = std::mem::replace(&mut self.failed_command, digest);
                    if !previous.is_empty() {
                        self.other_failures.truncate(2);
                        self.other_failures.insert(0, (previous, self.failures));
                    }
                    self.failures = count;
                }
                self.failures = self.failures.saturating_add(1);
            } else if exit == Some(0) || response["success"] == true || v["success"] == true {
                task = task_receipt(command, response);
                self.opportunities
                    .retain(|o| o.key != digest || o.kind == "verification");
                self.nudged
                    .retain(|(k, kind)| k != &digest || kind == "verification");
                self.other_failures.retain(|(cmd, _)| cmd != &digest);
                if self.failed_command == digest {
                    self.failed_command.clear();
                    self.failures = 0;
                } else if task.is_none() && (!self.edited || !check(command)) {
                    return None;
                }
            } else {
                return None;
            }
        } else if !failed && matches!(tool, "Edit" | "Write" | "MultiEdit" | "apply_patch") {
            self.edited = true;
            self.opportunities.retain(|o| o.kind != "verification");
            // Count only reported paths within one working directory, without
            // opening them or retaining file names. A check ends this edit run.
            let path = Path::new(text(&v["tool_input"], "file_path"));
            let raw = text(v, "cwd");
            let cwd = Path::new(raw);
            let known = cwd.is_absolute()
                && !cwd
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
                && !raw.contains('\0');
            let scope = known.then(|| hash(raw));
            if self.areas.len() < 3 && (scope.is_none() || self.area_cwd != scope) {
                self.areas.clear();
                self.area_cwd = scope;
            }
            let relative = if path.is_absolute() {
                path.strip_prefix(cwd).ok()
            } else {
                Some(path)
            };
            if known
                && self.areas.len() < 3
                && let Some(path) = relative
                && path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && path.components().count() > 1
                && let Some(area) = path.iter().next().and_then(|v| v.to_str())
            {
                let digest = hash(format!("{raw}:{area}"));
                if !self.areas.contains(&digest) {
                    self.areas.push(digest);
                    if self.areas.len() == 3 {
                        self.areas.sort();
                        task = Some(("scope_expanded", hash(self.areas.concat())));
                    }
                }
            }
        } else {
            return None;
        }
        self.recent.truncate(15);
        self.recent.insert(0, fingerprint);
        let verifying = tool == "Bash" && self.edited && check(command);
        if verifying {
            self.edited = false;
            self.areas.clear();
            self.area_cwd = None;
            self.opportunities.retain(|o| o.kind != "scope_expanded");
        }
        if let Some((kind, key)) = task {
            if kind == "reopened" {
                self.resolve(&key);
                return None;
            }
            if kind.starts_with("task_") {
                self.opportunities
                    .retain(|o| o.key != key || o.kind == kind);
            }
            return Some((kind, key));
        }
        if failed && self.failures == 3 {
            Some(("repeated_failure", self.failed_command.clone()))
        } else if verifying {
            Some((
                if failed {
                    "verification_failed"
                } else {
                    "verification"
                },
                hash(command),
            ))
        } else {
            None
        }
    }

    fn record(&mut self, v: &Value, boundary: bool, view: &Value, now: u64) -> bool {
        let Some((kind, key)) = self.scoped_tool(v, text(view, "taskDigest")) else {
            return false;
        };
        let same_problem = |other: &str| {
            other == kind
                || (matches!(other, "repeated_failure" | "verification_failed"))
                    && matches!(kind, "repeated_failure" | "verification_failed")
        };
        if self
            .nudged
            .iter()
            .any(|(k, previous)| k == &key && same_problem(previous))
            || self.opportunities.iter().any(|o| o.key == key)
        {
            return false;
        }
        self.last_opportunity = kind.into();
        if self.opportunities.len() >= 4 {
            self.opportunities.remove(0);
        }
        self.opportunities.push(Opportunity {
            kind: kind.into(),
            at: now,
            boundary,
            busy: active_roots(view),
            task: if kind.starts_with("task_") {
                Some(key.clone())
            } else {
                view["taskDigest"].as_str().map(str::to_owned)
            },
            key,
        });
        true
    }

    #[cfg(test)]
    fn observe(
        &mut self,
        v: &Value,
        projection: &Value,
        now: u64,
    ) -> Option<(&'static str, String)> {
        self.observe_if(v, projection, now, || true)
    }

    fn observe_if(
        &mut self,
        v: &Value,
        projection: &Value,
        now: u64,
        eligible: impl FnOnce() -> bool,
    ) -> Option<(&'static str, String)> {
        self.prepare(projection, now);
        // Process evidence before choosing which single notice to deliver.
        let active = projection["enabled"] == true
            && projection["available"].as_u64().is_some_and(|n| n > 0);
        let tool = matches!(event(v), "PostToolUseFailure" | "PostToolUse");
        if tool
            && (active
                || (projection["enabled"] == true
                    && projection["heldReturns"].as_u64().is_some_and(|n| n > 0)))
        {
            self.record(v, false, projection, now);
        }
        let pending = projection["sessionPending"].as_u64().unwrap_or_default();
        let ready: Vec<_> = [("ready", "consult"), ("delegated", "peer-delegate")]
            .into_iter()
            .flat_map(|(key, verb)| {
                projection[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|id| {
                        identifier(id, 160) && !id.starts_with(['-', '.']) && !id.contains(':')
                    })
                    .take(if verb == "consult" { 64 } else { 16 })
                    .map(move |id| {
                        (
                            verb,
                            id,
                            if verb == "consult" {
                                // Request IDs can be reused after grant replacement.
                                hash(format!("{}:{id}", text(projection, "noticeScope")))
                            } else {
                                hash(format!("delegate:{id}"))
                            }[..32]
                                .to_owned(),
                        )
                    })
            })
            .collect();
        let restoring = event(v) == "SessionStart"
            && matches!(text(v, "source"), "resume" | "compact")
            && self
                .last_restore
                .is_none_or(|last| now.saturating_sub(last) >= 30);
        self.announced
            .retain(|digest| ready.iter().any(|(_, _, d)| d == digest));
        let fresh = ready.iter().find(|(_, _, d)| !self.announced.contains(d));
        if let Some(&(verb, request, ref digest)) =
            fresh.or_else(|| if restoring { ready.first() } else { None })
        {
            if fresh.is_some() {
                self.announced.push(digest.clone());
            }
            if restoring {
                self.last_restore = Some(now);
            }
            self.last_opportunity = "peer_result".into();
            if safe_text(request, 160) != request {
                return Some((
                    "peer_result",
                    format!(
                        "[oms] A result from oms {verb} is ready. Check your saved request ID."
                    ),
                ));
            }
            return Some((
                "peer_result",
                format!(
                    "[oms] {} peer result(s) ready. Read with `oms {verb} --result --request-id {request}`.",
                    ready.len()
                ),
            ));
        }
        let slots = projection["advisoryCapacity"]
            .as_u64()
            .unwrap_or(u64::from(pending == 0));
        if restoring && pending > 0 {
            self.last_restore = Some(now);
            return Some((
                "peer_pending",
                format!(
                    "[oms] {pending} peer request(s) pending in this session. {slots} additional slot(s) within policy. Check oms consult --auto-status."
                ),
            ));
        }
        if !active
            || slots == 0
            || projection["pending"]
                .as_u64()
                .zip(projection["limits"]["max_concurrent"].as_u64())
                .is_some_and(|(total, limit)| total >= limit)
            || !(tool
                || restoring
                || matches!(event(v), "UserPromptSubmit" | "PreInvocation" | "PiContext"))
        {
            return None;
        }
        let cooldown = projection["cooldownSeconds"].as_u64().unwrap_or(600);
        if self
            .last_nudge
            .is_some_and(|last| now.saturating_sub(last) < cooldown)
        {
            return None;
        }
        let busy = active_roots(projection);
        let index = self.opportunities.iter().position(|o| {
            // An announced result stays unread. Unknown or delegated scopes
            // still take precedence over any unrelated-looking command.
            let distinct = ready.iter().all(|(verb, id, _)| {
                *verb == "consult"
                    && o.task.as_deref().is_some_and(|task| {
                        projection["calls"]
                            .as_array()
                            .and_then(|calls| calls.iter().find(|call| call["request_id"] == *id))
                            .and_then(|call| call["taskDigest"].as_str())
                            .is_some_and(|prior| prior != task)
                    })
            });
            distinct
                && (pending == 0
                    || (busy.is_some()
                        && o.busy == busy
                        && !matches!(o.kind.as_str(), "verification" | "scope_expanded")))
        })?;
        if !eligible() {
            return None;
        }
        let opportunity = self.opportunities.remove(index);
        let (kind, reason) = match opportunity.kind.as_str() {
            "scope_expanded" => (
                "scope_expanded",
                "Edits now span three directories. A peer could check their interactions.",
            ),
            "repeated_failure" => (
                "repeated_failure",
                "The same operation failed three times. An independent diagnosis may help.",
            ),
            "task_discovered" => (
                "task_discovered",
                "A new task was discovered during implementation. A peer could investigate it separately.",
            ),
            "task_review" => (
                "task_review",
                "A task entered review. An independent check may help.",
            ),
            "task_blocked" => (
                "task_blocked",
                "A task was marked blocked. A peer could explore alternatives.",
            ),
            "verification_failed" => (
                "verification_failed",
                "A check failed after edits. An independent diagnosis may help.",
            ),
            "verification" => (
                "verification",
                "A check passed after edits. A peer could review edge cases.",
            ),
            _ => return None,
        };
        self.nudged.truncate(7);
        self.nudged.insert(0, (opportunity.key, kind.into()));
        self.last_nudge = Some(now);
        self.last_opportunity = kind.into();
        Some((
            kind,
            format!("[oms] {reason} You can use oms consult --auto --async or continue locally."),
        ))
    }
}

pub(crate) fn hint(v: &Value, repo: &Path, ctx: &Context<'_>) -> String {
    process(v, repo, ctx, true)
}

// Some callbacks cannot return additional context. They must never advance
// notice history, even if a peer result is already waiting.
pub(crate) fn record(v: &Value, repo: &Path, ctx: &Context<'_>) {
    if !text(v, "tool_use_id").is_empty()
        && matches!(event(v), "PostToolUse" | "PostToolUseFailure")
    {
        process(v, repo, ctx, false);
    }
}

fn process(v: &Value, repo: &Path, ctx: &Context<'_>, deliver: bool) -> String {
    let sid = session(v);
    if child()
        || sid.is_empty()
        || sid == "nosession"
        || !adopted(repo)
        || !matches!(
            event(v),
            "PostToolUse"
                | "PostToolUseFailure"
                | "UserPromptSubmit"
                | "PreInvocation"
                | "PiContext"
                | "SessionStart"
        )
    {
        return String::new();
    }
    let mut projection = oms_command_peer::collaboration(repo, sid);
    if projection["enabled"] != true && projection["delegated"].is_null() {
        return String::new();
    }
    let task = env("OMS_TASK_ID");
    if identifier(&task, 160) && !task.is_empty() {
        projection["taskDigest"] = json!(hash(format!("task:{task}")));
    }
    if projection["awareness"] == false {
        projection["enabled"] = json!(false);
    }
    let inbox = deliver
        && ["ready", "delegated"].iter().any(|key| {
            projection[*key]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
        });
    let restoring = event(v) == "SessionStart"
        && matches!(text(v, "source"), "resume" | "compact")
        && projection["sessionPending"].as_u64().is_some_and(|n| n > 0);
    let path = state_path(repo, v, ".collaboration");
    let observe = projection["enabled"] == true
        && (projection["available"].as_u64().is_some_and(|n| n > 0)
            || projection["heldReturns"].as_u64().is_some_and(|n| n > 0) && path.is_file())
        && (matches!(event(v), "PostToolUse" | "PostToolUseFailure") || path.is_file());
    if !inbox && !restoring {
        if !observe {
            return String::new();
        }
        // A successful command cannot resolve evidence that does not exist.
        if !path.exists()
            && event(v) == "PostToolUse"
            && text(v, "tool_name") == "Bash"
            && v["tool_response"]["exit_code"] == 0
            && v["tool_response"]["success"] != false
            && v["success"] != false
            && !text(&v["tool_input"], "command")
                .trim()
                .starts_with("oms agent-plan ")
        {
            return String::new();
        }
    }
    let updated = mutate(&path, 8192, false, |raw| {
        let mut state = if raw.is_empty() {
            State::default()
        } else {
            serde_json::from_slice(raw).map_err(|_| "invalid collaboration hint state")?
        };
        let now = ctx.snapshot.seconds() as u64;
        let result = if deliver {
            state.observe_if(v, &projection, now, || {
                oms_command_peer::advisory_peer(repo, text(&projection, "noticeScope"))
            })
        } else {
            state.prepare(&projection, now);
            state.record(v, true, &projection, now);
            None
        };
        Ok((
            serde_json::to_vec(&state).map_err(|_| "invalid hint")?,
            result,
        ))
    });
    let Ok(Some((kind, hint))) = updated else {
        return String::new();
    };
    event_row(
        ctx,
        repo,
        v,
        json!({"action":"collaboration_opportunity","kind":kind,"status":"delivered"}),
    );
    hint
}

pub(crate) fn after_command(v: &Value, ctx: &Context<'_>) -> Output {
    if text(v, "tool_name") != "Bash" || !matches!(event(v), "PostToolUse" | "PostToolUseFailure") {
        return empty();
    }
    let Some(repo) = repo(v, ctx) else {
        return empty();
    };
    let advisory = hint(v, &repo, ctx);
    if advisory.is_empty() {
        return empty();
    }
    out(json_line(
        &json!({"hookSpecificOutput":{"hookEventName":event(v),"additionalContext":advisory}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Value {
        json!({"enabled":true,"available":2,"pending":3,"sessionPending":0,"ready":[],"cooldownSeconds":600})
    }

    fn failure(id: usize) -> Value {
        json!({"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Bash",
               "tool_input":{"command":"cargo test private_test"},"tool_use_id":format!("private{id}"),
               "error":"Exit code 1\nprivate message"})
    }

    #[test]
    fn a_completed_write_has_a_distinct_notice_even_without_a_read_grant() {
        let v = json!({"hook_event_name":"UserPromptSubmit"});
        let mut state = State::default();
        let mut view = json!({"enabled":false,"delegated":["writer"]});
        assert!(
            state
                .observe(&v, &view, 1)
                .unwrap()
                .1
                .contains("oms peer-delegate --result --request-id writer")
        );
        assert!(state.observe(&v, &view, 2).is_none());
        view["ready"] = json!(["writer"]);
        assert!(
            state
                .observe(&v, &view, 3)
                .unwrap()
                .1
                .contains("oms consult --result --request-id writer")
        );
    }

    #[test]
    fn unavailable_route_does_not_consume_a_nudge_or_block_delivery() {
        let mut state = State::default();
        let mut view = policy();
        for i in 1..=2 {
            assert!(
                state
                    .observe_if(&failure(i), &view, 1, || unreachable!())
                    .is_none()
            );
        }
        assert!(state.observe_if(&failure(3), &view, 1, || false).is_none());
        assert!(state.last_nudge.is_none());
        let prompt = json!({"hook_event_name":"UserPromptSubmit"});
        view["ready"] = json!(["answer"]);
        assert_eq!(
            state
                .observe_if(&prompt, &view, 2, || unreachable!())
                .unwrap()
                .0,
            "peer_result"
        );
        view["ready"] = json!([]);
        assert_eq!(
            state.observe_if(&prompt, &view, 3, || true).unwrap().0,
            "repeated_failure"
        );
    }

    #[test]
    fn announced_unread_result_only_yields_to_a_distinct_task() {
        for prior in [Some("old"), Some("new"), None] {
            let mut state = State {
                last_nudge: Some(0),
                ..Default::default()
            };
            let mut view = policy();
            view["ready"] = json!(["q1"]);
            view["calls"] =
                json!([{"request_id":"q1","taskDigest":prior.map(|t| hash(format!("task:{t}")))}]);
            view["taskDigest"] = json!(hash("task:new"));
            let prompt = json!({"hook_event_name":"UserPromptSubmit"});
            assert_eq!(state.observe(&prompt, &view, 1).unwrap().0, "peer_result");
            for i in 1..=3 {
                assert!(state.observe(&failure(i), &view, 2 + i as u64).is_none());
            }
            let mut state: State =
                serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
            assert_eq!(
                state.observe(&prompt, &view, 601).map(|p| p.0),
                (prior == Some("old")).then_some("repeated_failure")
            );
            assert!(state.observe(&failure(4), &view, 1300).is_none());
            assert_eq!(state.announced.len(), 1);
        }
    }

    #[test]
    fn repeated_failures_survive_compaction_without_transcript_or_repeat_notices() {
        let mut state = State::default();
        for id in [1, 1, 2] {
            assert!(state.observe(&failure(id), &policy(), 20).is_none());
        }
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(!encoded.contains("private"));
        let mut state: State = serde_json::from_str(&encoded).unwrap();
        let compact = json!({"hook_event_name":"SessionStart","source":"compact"});
        assert!(state.observe(&compact, &policy(), 30).is_none());
        let (kind, hint) = state.observe(&failure(3), &policy(), 40).unwrap();
        assert_eq!(kind, "repeated_failure");
        assert!(hint.contains("continue locally") && !hint.contains("private"));
        for id in [3, 4, 5] {
            assert!(state.observe(&failure(id), &policy(), 700).is_none());
        }

        let mut success = failure(6);
        success["hook_event_name"] = json!("PostToolUse");
        success["tool_response"] = json!({"exit_code":0});
        success.as_object_mut().unwrap().remove("error");
        assert!(state.observe(&success, &policy(), 750).is_none());
        assert!(state.observe(&failure(7), &policy(), 800).is_none());
        assert_eq!(state.failures, 1);
    }

    #[test]
    fn interleaved_failures_wait_for_the_inbox_and_survive_compaction_once() {
        let mut state = State::default();
        let mut busy = policy();
        busy["sessionPending"] = json!(1);
        let resume = json!({"hook_event_name":"SessionStart","source":"resume"});
        let (_, hint) = State::default().observe(&resume, &busy, 0).unwrap();
        assert!(hint.contains("1 peer request(s) pending"));
        assert!(State::default().observe(&resume, &policy(), 0).is_none());
        for id in 1..=5 {
            let mut v = failure(id);
            if id % 2 == 0 {
                v["tool_input"]["command"] = json!("cargo check");
            }
            assert!(state.observe(&v, &busy, 1).is_none());
        }
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(!encoded.contains("cargo"));
        let mut state: State = serde_json::from_str(&encoded).unwrap();
        let compact = json!({"hook_event_name":"SessionStart","source":"compact"});
        busy["ready"] = json!(["result-1"]);
        assert_eq!(state.observe(&compact, &busy, 2).unwrap().0, "peer_result");
        assert_eq!(
            state.observe(&compact, &policy(), 40).unwrap().0,
            "repeated_failure"
        );
        assert!(state.observe(&compact, &policy(), 900).is_none());
    }

    #[test]
    fn evidence_only_callbacks_wait_for_a_supported_boundary_across_compaction() {
        let mut state = State::default();
        for id in 1..=3 {
            assert_eq!(state.record(&failure(id), true, &policy(), 1), id == 3);
        }
        assert!(state.opportunities[0].boundary && state.last_nudge.is_none());
        let saved = serde_json::to_vec(&state).unwrap();
        for event in ["PiContext", "PreInvocation", "UserPromptSubmit"] {
            let mut recovered: State = serde_json::from_slice(&saved).unwrap();
            let boundary = json!({"hook_event_name":event});
            assert_eq!(
                recovered.observe(&boundary, &policy(), 7).unwrap().0,
                "repeated_failure"
            );
            assert!(recovered.opportunities.is_empty());
            assert!(recovered.observe(&boundary, &policy(), 7000).is_none());
        }
    }

    #[test]
    fn independent_failures_respect_grant_slots_inbox_and_changed_roots() {
        let mut state = State::default();
        let mut busy = policy();
        busy["pending"] = json!(1);
        busy["sessionPending"] = json!(1);
        busy["limits"] = json!({"max_concurrent":2});
        busy["advisoryCapacity"] = json!(1);
        busy["calls"] = json!([{"status":"running","request_id":"design"}]);
        for id in 1..=6 {
            let notice = state.observe(&failure(id), &busy, id as u64);
            assert_eq!(notice.is_some(), id == 3);
        }
        busy["ready"] = json!(["finished"]);
        for id in 7..=12 {
            let mut v = failure(id);
            v["tool_input"]["command"] = if id < 10 {
                json!("cargo test other")
            } else {
                json!("cargo check")
            };
            let notice = state.observe(&v, &busy, 10);
            assert_eq!(notice.map(|r| r.0), (id == 7).then_some("peer_result"));
        }
        let prompt = json!({"hook_event_name":"UserPromptSubmit"});
        assert!(state.observe(&prompt, &busy, 605).is_none());
        busy["ready"] = json!([]);
        assert!(state.observe(&prompt, &busy, 602).is_none());
        for patch in [
            json!({"available":0}),
            json!({"advisoryCapacity":0}),
            json!({"pending":2}),
            json!({"calls":[{"status":"running","request_id":"new"}]}),
        ] {
            let mut v = busy.clone();
            v.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(state.observe(&prompt, &v, 606).is_none());
        }
        let mut state: State =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(
            state.observe(&prompt, &busy, 609).unwrap().0,
            "repeated_failure"
        );
        assert_eq!(
            state.observe(&prompt, &policy(), 1210).unwrap().0,
            "repeated_failure"
        );
        assert!(state.observe(&prompt, &policy(), 1900).is_none());
    }

    #[test]
    fn advisory_state_is_bounded_and_never_replays_resolved_or_expired_evidence() {
        let mut state = State::default();
        let mut view = policy();
        let prompt = json!({"hook_event_name":"UserPromptSubmit"});
        view["ready"] = json!((0..64).map(|n| n.to_string()).collect::<Vec<_>>());
        view["delegated"] = view["ready"].clone();
        for i in 0..3000 {
            let mut v = failure(i);
            v["tool_input"]["command"] = json!(format!("cargo test private{}", i / 3));
            assert_eq!(state.observe(&v, &view, i as u64).is_some(), i < 80);
        }
        assert_eq!(state.opportunities.len(), 4);
        assert!(serde_json::to_vec(&state).unwrap().len() < 8192);
        assert!(state.observe(&prompt, &policy(), 11000).is_none());
        let receipt = |cmd: &str, after: &str| {
            json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":after,
            "tool_input":{"command":format!("oms agent-plan {cmd}")},"tool_response":{"exit_code":0,"stdout":format!("plan: t -> {after}")}})
        };
        state.observe(
            &receipt("block --id t --reason explain", "blocked"),
            &view,
            11001,
        );
        assert_eq!(state.opportunities.len(), 1);
        state.deferred = Some(("task_blocked".into(), hash("oms agent-plan block --id t")));
        state.observe(&receipt("reopen --id t", "ready"), &view, 11002);
        assert!(state.observe(&prompt, &policy(), 11003).is_none());
        state.deferred = Some(("verification".into(), hash("cargo test")));
        assert_eq!(
            state.observe(&prompt, &policy(), 11004).unwrap().0,
            "verification"
        );
        assert!(state.deferred.is_none());
    }

    #[test]
    fn a_passing_check_cannot_hide_a_later_failure_after_inbox_delivery() {
        let mut state = State::default();
        let edit = json!({"hook_event_name":"PostToolUse","tool_use_id":"e","tool_name":"Edit"});
        state.observe(&edit, &policy(), 1);
        let mut check = failure(0);
        check["hook_event_name"] = json!("PostToolUse");
        check["tool_response"] = json!({"exit_code":0});
        assert_eq!(
            state.observe(&check, &policy(), 10).unwrap().0,
            "verification"
        );
        for i in 1..=2 {
            assert!(state.observe(&failure(i), &policy(), 700).is_none());
        }
        let mut unread = policy();
        unread["ready"] = json!(["old"]);
        assert_eq!(
            state.observe(&failure(3), &unread, 701).unwrap().0,
            "peer_result"
        );
        check["tool_use_id"] = json!("read");
        check["tool_input"]["command"] = json!("oms consult --result --request-id old");
        assert_eq!(
            state.observe(&check, &policy(), 702).unwrap().0,
            "repeated_failure"
        );
        assert!(state.observe(&check, &policy(), 1500).is_none());
    }

    #[test]
    fn native_edits_need_distinct_observed_directories_and_no_plan() {
        let mut state = State::default();
        let edit = |id: &str, cwd: &str, path: &str| {
            json!({
            "hook_event_name":"PostToolUse","tool_name":"Edit","cwd":cwd,
            "tool_use_id":id,"tool_input":{"file_path":path}})
        };
        for cwd in ["/repo", "/repo/a", "/repo/a/b"] {
            assert!(
                state
                    .observe(&edit(cwd, cwd, "/repo/a/b/src/x.rs"), &policy(), 9)
                    .is_none()
            );
        }
        // Legacy partial counts lack the cwd needed to combine them safely.
        let mut old = serde_json::to_value(&state).unwrap();
        old.as_object_mut().unwrap().remove("area_cwd");
        old["areas"] = json!(["old1", "old2"]);
        state = serde_json::from_value(old).unwrap();
        for cwd in ["", "relative", "/repo/../other"] {
            assert!(
                state
                    .tool(&edit(&format!("bad-{cwd}"), cwd, "other/file"))
                    .is_none()
            );
        }
        for (id, path) in ["one/a", "../x/a", "/outside/x", "one/b", "two/b", "three/c"]
            .iter()
            .enumerate()
        {
            let v = json!({"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"/repo",
                "tool_use_id":id.to_string(),"tool_input":{"file_path":path}});
            assert_eq!(
                state.observe(&v, &policy(), 10).map(|r| r.0),
                (id == 5).then_some("scope_expanded")
            );
        }
        let saved = serde_json::to_string(&state).unwrap();
        assert!(!saved.contains("three") && !saved.contains("repo"));
        assert!(
            state
                .tool(&edit("extra", "/other", "another/path"))
                .is_none()
        );
        assert_eq!(state.areas.len(), 3);
        let mut verified = failure(888);
        verified["tool_input"]["command"] = json!("cargo test");
        state.tool(&verified);
        assert!(state.areas.is_empty());
        for (id, path) in [("a", "a/x"), ("a", "b/x"), ("b", "b/y"), ("c", "c/z")] {
            assert_eq!(
                state.tool(&edit(id, "/repo", path)).map(|v| v.0),
                (id == "c").then_some("scope_expanded")
            );
        }
    }

    #[test]
    fn matching_success_while_busy_clears_deferred_failure() {
        let mut state = State::default();
        let mut busy = policy();
        busy["ready"] = json!(["result-1"]);
        assert_eq!(
            state.observe(&failure(1), &busy, 1).unwrap().0,
            "peer_result"
        );
        for id in [2, 3] {
            assert!(state.observe(&failure(id), &busy, 2).is_none());
        }
        let mut success = failure(4);
        success["hook_event_name"] = json!("PostToolUse");
        success["tool_response"] = json!({"exit_code":0});
        busy["available"] = json!(0);
        busy["heldReturns"] = json!(1);
        assert!(state.observe(&success, &busy, 3).is_none());
        let prompt = json!({"hook_event_name":"UserPromptSubmit"});
        assert!(state.observe(&prompt, &policy(), 4).is_none());
        assert_eq!(state.failures, 0);
    }

    #[test]
    fn no_failure_is_inferred_from_delays_interruptions_or_missing_evidence() {
        for patch in [
            json!({"is_interrupt":true}),
            json!({"error":"Exit code 130"}),
            json!({"hook_event_name":"PostToolUse","tool_response":{"duration_ms":1000000000}}),
            json!({"tool_input":{"command":"cargo test","run_in_background":true}}),
            json!({"tool_use_id":""}),
            json!({"tool_input":{"command":"rg pattern"}}),
        ] {
            let mut state = State::default();
            for id in 1..=4 {
                let mut v = failure(id);
                v.as_object_mut()
                    .unwrap()
                    .extend(patch.as_object().unwrap().clone());
                assert!(
                    state.observe(&v, &policy(), 100 * id as u64).is_none(),
                    "{patch}"
                );
            }
            assert_eq!(state.failures, 0);
        }
    }

    #[test]
    fn a_block_needs_a_successful_command_and_matching_saved_task() {
        let command = "oms agent-plan block --id t1 --reason 'private reason'";
        let mut event = json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":"b",
            "tool_input":{"command":command},"tool_response":{"exit_code":0,"stdout":"plan: t1 -> blocked\n"}});
        for patch in [
            json!({"tool_input":{"command":format!("{command} || true")}}),
            json!({"tool_response":{"exit_code":0,"stdout":"plan: other -> blocked"}}),
            json!({"tool_response":{"exit_code":1,"stdout":"plan: t1 -> blocked"}}),
            json!({"tool_response":{"stdout":"plan: t1 -> blocked"}}),
        ] {
            let mut v = event.clone();
            v.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(State::default().observe(&v, &policy(), 1).is_none());
        }
        let mut state = State::default();
        let (kind, message) = state.observe(&event, &policy(), 2).unwrap();
        assert_eq!(kind, "task_blocked");
        assert!(!message.contains("private"));
        assert!(state.observe(&event, &policy(), 700).is_none());
        event["tool_use_id"] = json!("b2");
        assert!(state.observe(&event, &policy(), 3).is_none());
    }

    #[test]
    fn only_matching_saved_discovery_and_review_generate_advice() {
        for (cmd, receipt, kind) in [
            (
                "add --title 'Check parser' --discovered-from t1",
                "plan: added t2 (Check parser)",
                "task_discovered",
            ),
            (
                "review --id t2 --artifact a",
                "plan: t2 -> review",
                "task_review",
            ),
        ] {
            let mut event = json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":"abc",
                "tool_input":{"command":format!("oms agent-plan {cmd}")},"tool_response":{"exit_code":0,"stdout":receipt}});
            let mut state = State::default();
            assert_eq!(state.observe(&event, &policy(), 10).unwrap().0, kind);
            assert!(state.observe(&event, &policy(), 900).is_none());
            assert!(!serde_json::to_string(&state).unwrap().contains("parser"));
            for extra in [" --id wrong", " --repo other", " && echo done"] {
                event["tool_input"]["command"] = json!(format!("oms agent-plan {cmd}{extra}"));
                assert!(State::default().observe(&event, &policy(), 10).is_none());
            }
        }
    }

    #[test]
    fn verification_cooldown_does_not_suppress_a_peer_result_or_acknowledge_it() {
        assert!(!check("cargo test || true"));
        assert!(!check("cargo test --help"));
        let mut state = State::default();
        let mut edit =
            json!({"hook_event_name":"PostToolUse","tool_use_id":"e","tool_name":"apply_patch"});
        let mut failed = State::default();
        assert!(failed.observe(&edit, &policy(), 1).is_none());
        let (kind, hint) = failed.observe(&failure(1), &policy(), 2).unwrap();
        assert_eq!(kind, "verification_failed");
        assert!(!hint.contains("passed"));
        assert!(failed.observe(&failure(2), &policy(), 700).is_none());
        let mut check = json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":"v","tool_input":{"command":"./verify"},"tool_response":{"exit_code":0}});
        assert!(state.observe(&edit, &policy(), 1).is_none());
        assert_eq!(
            state.observe(&check, &policy(), 2).unwrap().0,
            "verification"
        );
        edit["tool_use_id"] = json!("e2");
        check["tool_use_id"] = json!("v2");
        assert!(state.observe(&edit, &policy(), 3).is_none());
        assert!(state.observe(&check, &policy(), 4).is_none());
        let mut inbox = policy();
        inbox["available"] = json!(0);
        inbox["ready"] = json!(["unsafe arg", "req_42"]);
        let prompt = json!({"hook_event_name":"UserPromptSubmit"});
        let (kind, hint) = state.observe(&prompt, &inbox, 5).unwrap();
        assert_eq!(kind, "peer_result");
        assert!(hint.contains("--request-id req_42") && !hint.contains("unsafe"));
        assert!(state.observe(&prompt, &inbox, 6).is_none());
        let resume = json!({"hook_event_name":"SessionStart","source":"resume"});
        assert!(
            state
                .observe(&resume, &inbox, 7)
                .unwrap()
                .1
                .contains("req_42")
        );
        assert!(state.observe(&resume, &inbox, 8).is_none());
        inbox["noticeScope"] = json!("replacement");
        assert_eq!(state.observe(&prompt, &inbox, 9).unwrap().0, "peer_result");
        assert!(state.observe(&prompt, &inbox, 10).is_none());
        assert_eq!(inbox["ready"][1], "req_42");
    }
}
