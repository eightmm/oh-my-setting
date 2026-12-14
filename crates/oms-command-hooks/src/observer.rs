//! Advisory session memory. Only the peer runtime decides whether a call is allowed.
use crate::{Output, common::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    recent: Vec<String>,
    edited: bool,
    failed_command: String,
    failures: u32,
    #[serde(default)]
    other_failures: Vec<(String, u32)>,
    // Only a bounded event name and command hash cross a busy turn boundary.
    #[serde(default)]
    deferred: Option<(String, String)>,
    #[serde(default)]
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
fn task_receipt(command: &str, response: &Value) -> Option<&'static str> {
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
            Some("task_blocked")
        }
        "review"
            if allowed(&["--id", "--lease-id", "--artifact", "--patch"])
                && receipt == format!("plan: {} -> review", id?) =>
        {
            Some("task_review")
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
            .then_some("task_discovered")
        }
        _ => None,
    }
}

impl State {
    fn tool(&mut self, v: &Value) -> Option<&'static str> {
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
            let digest = if native_error {
                format!("agy:{operation}")
            } else {
                hash(command)
            };
            if failed {
                if self
                    .deferred
                    .as_ref()
                    .is_some_and(|(kind, cmd)| kind == "verification" && cmd == &digest)
                {
                    self.deferred = None;
                }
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
                if self
                    .deferred
                    .as_ref()
                    .is_some_and(|(_, cmd)| cmd == &digest)
                {
                    self.deferred = None;
                }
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
            self.deferred = None;
        } else {
            return None;
        }
        self.recent.truncate(15);
        self.recent.insert(0, fingerprint);
        let verifying = tool == "Bash" && self.edited && check(command);
        if verifying {
            self.edited = false;
        }
        if task.is_some() {
            task
        } else if failed && self.failures == 3 {
            Some("repeated_failure")
        } else if verifying {
            Some(if failed {
                "verification_failed"
            } else {
                "verification"
            })
        } else {
            None
        }
    }

    fn record(&mut self, v: &Value, evidence_only: bool) -> bool {
        let Some(kind) = self.tool(v) else {
            return false;
        };
        self.last_opportunity = kind.into();
        let digest = if kind == "repeated_failure" {
            self.failed_command.clone()
        } else {
            hash(text(&v["tool_input"], "command").trim())
        };
        self.deferred = Some((kind.into(), digest));
        self.deferred_boundary = evidence_only;
        true
    }

    fn observe(
        &mut self,
        v: &Value,
        projection: &Value,
        now: u64,
    ) -> Option<(&'static str, String)> {
        // Process evidence before choosing which single notice to deliver.
        let active = projection["enabled"] == true
            && projection["available"].as_u64().is_some_and(|n| n > 0);
        let observed = active
            && matches!(event(v), "PostToolUseFailure" | "PostToolUse")
            && self.record(v, false);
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
                    .take(16)
                    .map(move |id| {
                        (
                            verb,
                            id,
                            if verb == "consult" {
                                // Request IDs can be reused after grant replacement.
                                hash(format!("{}:{id}", text(projection, "noticeScope")))
                            } else {
                                hash(format!("delegate:{id}"))
                            },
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
        if restoring && pending > 0 {
            self.last_restore = Some(now);
            return Some((
                "peer_pending",
                format!(
                    "[oms] {pending} peer request(s) pending in this session. Status available via oms consult --auto-status."
                ),
            ));
        }
        if !active
            || pending != 0
            || projection["pending"]
                .as_u64()
                .zip(projection["limits"]["max_concurrent"].as_u64())
                .is_some_and(|(total, limit)| total >= limit)
            || !ready.is_empty()
            || !(observed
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
        let (deferred, _) = self.deferred.take()?;
        self.deferred_boundary = false;
        let (kind, reason) = match deferred.as_str() {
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
        && projection["available"].as_u64().is_some_and(|n| n > 0)
        && (matches!(event(v), "PostToolUse" | "PostToolUseFailure") || path.is_file());
    if !inbox && !restoring && !observe {
        return String::new();
    }
    let updated = mutate(&path, 8192, false, |raw| {
        let mut state = if raw.is_empty() {
            State::default()
        } else {
            serde_json::from_slice(raw).map_err(|_| "invalid collaboration hint state")?
        };
        let result = if deliver {
            state.observe(v, &projection, ctx.snapshot.seconds() as u64)
        } else {
            state.record(v, true);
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
            assert_eq!(state.record(&failure(id), true), id == 3);
        }
        assert!(state.deferred_boundary && state.last_nudge.is_none());
        let saved = serde_json::to_vec(&state).unwrap();
        for event in ["PiContext", "PreInvocation", "UserPromptSubmit"] {
            let mut recovered: State = serde_json::from_slice(&saved).unwrap();
            let boundary = json!({"hook_event_name":event});
            assert_eq!(
                recovered.observe(&boundary, &policy(), 7).unwrap().0,
                "repeated_failure"
            );
            assert!(!recovered.deferred_boundary);
            assert!(recovered.observe(&boundary, &policy(), 7000).is_none());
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
