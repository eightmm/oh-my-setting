//! Native-owned ACP v1 stdio channel: one read-only session and one prompt on
//! the shared supervisor duplex loop. Protocol decisions live in
//! `oms_command_peer::acp`; this driver only moves frames and bounds time.
use super::{
    CollabServices, Job, OwnedDuplexConsumer, peer_activity_heartbeat, prelaunch_error,
    supervise_flags,
};
use oms_command_peer::acp::{Client, LaunchBinding, MAX_OUTBOUND_FRAME, Refusal, Terminal};
use oms_command_peer::process::{Completed, Invocation};
use oms_command_peer::{Error, Result};
use oms_supervisor::process::{DuplexOptions, JobId, OutputEvent, Reactor, StopReason};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Bounded wait for the prompt response after `session/cancel`.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// A child may linger after the protocol and both output streams have ended.
const EXIT_GRACE: Duration = Duration::from_secs(3);

fn err(message: impl Into<String>) -> Error {
    Error::new(75, message)
}

/// Why this client asked the agent to stop its turn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cause {
    Interrupted,
    Deadline,
    /// The client refused the turn on its own account and cancelled it.
    Refused(Refusal),
}
impl Cause {
    fn stop(self) -> StopReason {
        if self == Self::Deadline {
            StopReason::Deadline
        } else {
            StopReason::Cancelled
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Interrupted => "interrupt",
            Self::Deadline => "deadline",
            Self::Refused(refusal) => refusal.name(),
        }
    }
}

fn options() -> DuplexOptions {
    DuplexOptions {
        max_frame_bytes: MAX_OUTBOUND_FRAME,
        max_input_bytes: MAX_OUTBOUND_FRAME + 64 * 1024,
        max_input_frames: 16,
        max_output_bytes: 1024 * 1024,
        max_output_events: 256,
        max_read_bytes_per_turn: 256 * 1024,
        max_write_bytes_per_turn: 256 * 1024,
    }
}

struct Channel {
    client: Client,
    soft_deadline: Instant,
    hard_deadline: Instant,
    cancel: Option<(Cause, Instant)>,
    closed: Option<Instant>,
    shutdown_after_eof: bool,
    spawned: bool,
}

impl Channel {
    fn send(reactor: &mut Reactor, job: JobId, frames: Vec<Vec<u8>>) -> Result<()> {
        for frame in frames {
            reactor
                .send(job, &frame)
                .map_err(|e| err(format!("ACP input unavailable: {e}")))?;
        }
        Ok(())
    }
    fn close_when_finished(&mut self, reactor: &mut Reactor, job: JobId) {
        if self.client.finished() && self.closed.is_none() {
            // A finished child has no input left to close.
            let _ = reactor.close_input(job);
            self.closed = Some(Instant::now());
        }
    }
}

impl OwnedDuplexConsumer for Channel {
    fn check(&self) -> Result<()> {
        if Instant::now() >= self.hard_deadline {
            Err(Error::new(124, "ACP channel deadline expired"))
        } else {
            Ok(())
        }
    }
    fn note_spawned(&mut self) {
        self.spawned = true;
    }
    fn duplex_options(&self) -> DuplexOptions {
        options()
    }
    fn defers_interrupt(&self) -> bool {
        true
    }
    fn start_failure(&self, error: Error) -> String {
        format!("ACP channel start failed: {}", error.message)
    }
    fn started(&mut self, reactor: &mut Reactor, job: JobId) -> Result<()> {
        let generation = reactor
            .snapshot(job)
            .map_err(err)?
            .duplex
            .ok_or_else(|| err("ACP child has no duplex channel"))?
            .generation;
        let frames = self.client.start(generation)?;
        Self::send(reactor, job, frames)
    }
    fn event(&mut self, reactor: &mut Reactor, job: JobId, event: OutputEvent) -> Result<()> {
        // A terminal job has already left the reactor, so no further request can be answered.
        let next_sequence = if !self.client.may_issue_request() {
            event.sequence.saturating_add(1)
        } else {
            reactor
                .snapshot(job)
                .ok()
                .and_then(|s| s.duplex)
                .map_or(u64::MAX, |d| d.next_sequence)
        };
        let frames = self.client.receive(&event, next_sequence)?;
        if self.client.closing() {
            self.soft_deadline = self.soft_deadline.min(Instant::now() + EXIT_GRACE);
        }
        Self::send(reactor, job, frames)?;
        self.close_when_finished(reactor, job);
        Ok(())
    }
    fn tick(
        &mut self,
        reactor: &mut Reactor,
        job: JobId,
        interrupted: bool,
    ) -> Result<Option<StopReason>> {
        let now = Instant::now();
        let cause = if interrupted {
            Some(Cause::Interrupted)
        } else if now >= self.soft_deadline && !self.client.finished() {
            Some(Cause::Deadline)
        } else {
            None
        };
        if let Some(cause) = cause
            && self
                .cancel
                .is_none_or(|(held, _)| matches!(held, Cause::Refused(_)))
        {
            let frames = self.client.cancel();
            // Only an in-flight prompt has a response worth a grace period.
            if !self.client.prompting() || Self::send(reactor, job, frames).is_err() {
                self.cancel = Some((cause, now));
                return Ok(Some(cause.stop()));
            }
            let until = self.cancel.map_or(now + CANCEL_GRACE, |(_, until)| until);
            self.cancel = Some((cause, until));
        } else if self.cancel.is_none()
            && self.client.prompting()
            && let Some(refusal) = self.client.refusal()
        {
            self.cancel = Some((Cause::Refused(refusal), now + CANCEL_GRACE));
        }
        self.close_when_finished(reactor, job);
        if let Some((cause, until)) = self.cancel
            && now >= until
        {
            return Ok(Some(cause.stop()));
        }
        if let Some(closed) = self.closed
            && now >= closed + EXIT_GRACE
        {
            // The supervisor may close a pipe during teardown without seeing
            // EOF. Only accept a forced shutdown after both streams drained.
            let snapshot = reactor.snapshot(job).map_err(err)?;
            self.shutdown_after_eof = snapshot.exit.is_none()
                && snapshot.stdout.eof
                && snapshot.stderr.as_ref().is_none_or(|s| s.eof);
            return Ok(Some(StopReason::ConsumerCutoff));
        }
        Ok(None)
    }
}

impl CollabServices<'_> {
    pub(super) fn acp(
        &self,
        mut input: Invocation,
        binding: LaunchBinding<'_>,
        stop: &AtomicBool,
    ) -> Result<Completed> {
        let cwd = std::fs::canonicalize(&input.cwd)?;
        if input.physical_call.as_ref().map(|call| call.id())
            != Some(binding.identity().call_id.as_str())
            || cwd != std::fs::canonicalize(binding.attempt().execution_repo)?
        {
            return Err(err("ACP invocation differs from its launch binding"));
        }
        let prompt = input
            .input
            .take()
            .ok_or_else(|| err("ACP invocation carries no prompt"))?;
        let client = Client::new(&cwd, &prompt, input.max_bytes)?;
        let argv = self
            .resolve_argv(std::mem::take(&mut input.argv))
            .map_err(err)?;
        if let Some(fence) = &input.launch_fence {
            fence.check(stop)?;
        }
        // Physical-call requalification is the last check before spawn.
        binding.check(self, stop)?;
        let now = Instant::now();
        let hard_deadline = now
            .checked_add(input.timeout)
            .ok_or_else(|| Error::new(2, "execution deadline overflow"))?;
        let soft_deadline = hard_deadline
            .checked_sub(CANCEL_GRACE.min(input.timeout / 4))
            .unwrap_or(now);
        let mut channel = Channel {
            client,
            soft_deadline,
            hard_deadline,
            cancel: None,
            closed: None,
            shutdown_after_eof: false,
            spawned: false,
        };
        let heartbeat = peer_activity_heartbeat(input.heartbeat.as_ref());
        let supervised = supervise_flags(
            Job {
                stdin: None,
                heartbeat: heartbeat.as_ref(),
                environment: std::mem::take(&mut input.environment),
                remove_environment: std::mem::take(&mut input.remove_environment),
                merged: false,
                physical_call: input.physical_call.take(),
                channel: Some(&mut channel),
                // The supervisor worker only supports one-shot stdin. Native
                // ACP needs an exclusive direct owner throughout the exchange.
                #[cfg(target_os = "linux")]
                require_whole_tree: !self.control.supervise_worker().is_empty(),
                launch_fence: input.launch_fence.as_ref(),
                plan_services: Some(&self.control),
                ..Job::new(argv, &cwd, input.timeout, input.max_bytes)
            },
            stop,
        );
        let (done, _, protocol_failed) = match supervised {
            Ok(done) => done,
            Err(message) if !channel.spawned => {
                return Err(prelaunch_error(err(message), stop, hard_deadline, None));
            }
            Err(message) => {
                return Err(Error::new(
                    if message == "interrupted" { 130 } else { 125 },
                    format!("ACP supervision failed: {message}"),
                ));
            }
        };
        let forced = channel.shutdown_after_eof
            && done.stop == Some(StopReason::ConsumerCutoff)
            && done.exit.is_some_and(|exit| {
                exit.code == Some(0)
                    || exit.signal.is_some_and(|number| {
                        done.signals
                            .iter()
                            .any(|s| s.delivered && s.pid == done.pid && s.number == number)
                    })
            });
        let natural = done.stop.is_none() && done.exit.is_some_and(|exit| exit.shell_code() == 0);
        let delivered = done.duplex.as_ref().is_some_and(|d| {
            d.status.input_drained && !d.status.input_broken_pipe && !d.status.output_closed_early
        }) && done.output_complete();
        let bounded =
            !done.stdout.limited && done.stderr.as_ref().is_none_or(|stderr| !stderr.limited);
        let answer = channel.client.answer();
        let complete = answer.is_some()
            && !protocol_failed
            && (natural || forced)
            && delivered
            && bounded
            && done.cleanup_complete();
        let code = if complete {
            0
        } else if let Some((cause, _)) = channel.cancel {
            // A client-requested cancel keeps its cause even when the agent
            // answered `cancelled` and exited on its own; a turn the client
            // refused is a definite failure.
            match cause {
                Cause::Deadline => 124,
                Cause::Interrupted => 130,
                Cause::Refused(_) => 1,
            }
        } else if done.stop.is_some() && !forced {
            super::stop_code(&done).max(1)
        } else if !protocol_failed
            && matches!(channel.client.terminal(), Some(Terminal::Stopped(_)))
        {
            1
        } else {
            75
        };
        // Free-form child stderr can repeat session IDs or account details.
        // Preserve the fact that it was emitted without copying it into artifacts.
        let mut cues = vec![channel.client.diagnostic()];
        if done.stderr.as_ref().is_some_and(|s| !s.bytes.is_empty()) {
            cues.push("child-stderr-withheld".into());
        }
        if !complete {
            if let Some((cause, _)) = channel.cancel {
                cues.push(format!("cancel={}", cause.name()));
            }
            if protocol_failed {
                cues.push("protocol-failed".into());
            }
            if let Some(reason) = done.stop.filter(|_| !forced) {
                cues.push(format!("supervisor-stopped={reason:?}"));
            }
            if !bounded {
                cues.push("output-limited".into());
            }
            // Undelivered frames are distinct from unproven cleanup.
            let duplex = done.duplex.as_ref().map(|duplex| &duplex.status);
            if !done.output_complete() || duplex.is_some_and(|status| status.output_closed_early) {
                cues.push("output-incomplete".into());
            }
            if duplex.is_some_and(|status| status.input_broken_pipe) {
                cues.push("input-broken-pipe".into());
            } else if duplex.is_none_or(|status| !status.input_drained) {
                cues.push("input-undrained".into());
            }
            if !done.cleanup_complete() {
                cues.push("cleanup-incomplete".into());
            }
            cues.push(format!(
                "exit={}",
                done.exit
                    .map_or("none".to_owned(), |exit| exit.shell_code().to_string())
            ));
        }
        let stderr = format!("{}\n", cues.join("; ")).into_bytes();
        Ok(Completed {
            code,
            stdout: if complete {
                answer.unwrap_or_default().as_bytes().to_vec()
            } else {
                Vec::new()
            },
            stderr,
            complete,
            stalled: None,
            cleanup_complete: Some(done.cleanup_complete()),
            owned_cleanup: done.owned_cleanup().cloned(),
            elapsed: done.duration,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::CollabServices;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    const RUN: &str = "OMS_ACP_FIXTURE_RUN";
    const NAME: &str = "services_collab::acp::tests::acp_peer_ask_answers_a_mid_prompt_permission_in_the_native_host";
    // A fake ACP agent. It answers only after the client replies to its
    // mid-prompt requests, so reading stdout after exit cannot pass.
    const AGENT: &str = r#"#!/bin/sh
set -eu
dir=${ACP_FIXTURE_DIR:?}
IFS= read -r mode < "$dir/mode"
log=$dir/$mode.log
note() { printf '%s\n' "$1" >> "$log"; }
need() { case "$1" in *"$2"*) ;; *) note "missing $2"; exit "$3";; esac; }
[ "$#" -eq 6 ] && [ "$1 $2 $3 $4 $5" = "acp --stdio --sandbox --disable-telemetry --add-dir" ] || exit 9
IFS= read -r line; note "$line"
need "$line" '"method":"initialize"' 10
need "$line" '"terminal":false' 10
need "$line" '"readTextFile":false' 10
need "$line" '"writeTextFile":false' 10
version=1
[ "$mode" = version ] && version=2
close=null
[ "$mode" = positive ] && close='{}'
printf '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":%s,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"close":%s}},"agentInfo":{"name":"fixture-agent","version":"1"},"authMethods":[]}}\n' "$version" "$close"
if [ "$mode" = version ]; then
  if IFS= read -r line; then note "unexpected $line"; exit 11; fi
  note eof; exit 0
fi
IFS= read -r line; note "$line"
need "$line" '"method":"session/new"' 12
need "$line" '"mcpServers":[]' 12
if [ "$mode" = premature ]; then
  exec 0<&-
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"sess-fixture"}}' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
  exit 0
fi
printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-fixture","update":{"sessionUpdate":"available_commands_update","availableCommands":[]}}}\n'
case "$mode" in
auto)
  printf '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"sess-fixture","modes":{"currentModeId":"auto","availableModes":[{"id":"default","name":"Default"},{"id":"auto","name":"Auto"}]}}}\n'
  IFS= read -r line; note "$line"
  need "$line" '"method":"session/set_mode"' 19
  need "$line" '"modeId":"default"' 19
  printf '{"jsonrpc":"2.0","id":3,"result":{}}\n' ;;
drain)
  # The prompt write meets a closed pipe; no terminal response follows.
  exec 0<&-
  printf '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"sess-fixture","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]},"configOptions":null}}\n'
  sleep 1; note drained; exit 0 ;;
*)
  printf '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"sess-fixture","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]},"configOptions":null}}\n' ;;
esac
IFS= read -r line; note "$line"
need "$line" '"method":"session/prompt"' 13
need "$line" '"sessionId":"sess-fixture"' 13
need "$line" '"type":"text"' 13
if [ "$mode" = cancel ] || [ "$mode" = deadline ]; then
  [ "$mode" = deadline ] || kill -USR1 "$PPID"
  IFS= read -r line; note "$line"
  need "$line" '"method":"session/cancel"' 17
  printf '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}\n'
  if IFS= read -r line; then note "unexpected $line"; exit 18; fi
  note eof; exit 0
fi
printf 'agent log line on stdout\n'
printf 'agent log line on stderr for sess-fixture\n' >&2
printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ACP fixture "}}}}\n'
printf '{"jsonrpc":"2.0","id":"fs-1","method":"fs/read_text_file","params":{"sessionId":"sess-fixture","path":"/etc/hostname"}}\n'
IFS= read -r line; note "$line"
need "$line" '"id":"fs-1"' 14
need "$line" '-32601' 14
if [ "$mode" = noreject ]; then
  printf '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"sess-fixture","toolCall":{"toolCallId":"call-1"},"options":[{"optionId":"allow","name":"Reject","kind":"allow_once"},{"optionId":"always","name":"Reject always","kind":"allow_always"}]}}\n'
  IFS= read -r line; note "$line"
  IFS= read -r line; note "$line"
  while :; do sleep 1; done
fi
printf '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"sess-fixture","toolCall":{"toolCallId":"call-1","title":"Approved edit"},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Reject","kind":"reject_once"}]}}\n'
IFS= read -r line; note "$line"
need "$line" '"id":7' 15
need "$line" '"outcome":"selected"' 15
need "$line" '"optionId":"deny"' 15
printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answered"}}}}\n'
printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-fixture","update":{"sessionUpdate":"usage_update","used":35,"size":1000}}}\n'
printf '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn","usage":{"inputTokens":9,"outputTokens":2,"totalTokens":11}}}\n'
if [ "$mode" = positive ]; then
  IFS= read -r line; note "$line"
  need "$line" '"method":"session/close"' 20
  need "$line" '"sessionId":"sess-fixture"' 20
  printf '{"jsonrpc":"2.0","id":4,"result":{}}\n'
fi
if IFS= read -r line; then note "unexpected $line"; exit 16; fi
note eof
[ "$mode" != exit ] || exit 3
case "$mode" in
  linger) exec 1>&- 2>&- ;;
  open) ;;
  *) exit 0 ;;
esac
while :; do sleep 1; done
"#;

    fn osv(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }
    fn host_tool(name: &str) -> Option<PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(name))
            .find(|path| {
                std::fs::metadata(path)
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
    }

    #[test]
    fn acp_start_failure_is_not_reported_as_a_team_issuance() {
        use super::super::{Job, supervise_flags};
        let mut client = super::Client::new(Path::new("/"), b"q", 64).unwrap();
        client.start(1).unwrap();
        let far = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut channel = super::Channel {
            client,
            soft_deadline: far,
            hard_deadline: far,
            cancel: None,
            closed: None,
            shutdown_after_eof: false,
            spawned: false,
        };
        let cwd = std::env::temp_dir();
        let error = supervise_flags(
            Job {
                channel: Some(&mut channel),
                ..Job::new(
                    osv(&["/bin/sh", "-c", "sleep 5"]),
                    &cwd,
                    std::time::Duration::from_secs(5),
                    1024,
                )
            },
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(
            error,
            "ACP channel start failed: ACP client already started"
        );
        assert!(channel.spawned);
    }

    #[test]
    fn acp_peer_ask_answers_a_mid_prompt_permission_in_the_native_host() {
        if let Some(root) = std::env::var_os(RUN) {
            child(Path::new(&root));
            return;
        }
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!("oms-acp-host-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let fixture = Fixture(root.canonicalize().unwrap());
        let root = &fixture.0;
        for dir in ["home", "bin", "sysbin", "repo", "tmp"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        let agent = root.join("bin/agy");
        std::fs::write(&agent, AGENT).unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Only the fake agent and plain tools are reachable; a real agy never is.
        for tool in ["sh", "bash", "git", "env", "true", "false", "sleep"] {
            if let Some(target) = host_tool(tool) {
                std::os::unix::fs::symlink(target, root.join("sysbin").join(tool)).unwrap();
            }
        }
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(root.join("repo"))
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success());
        };
        git(&["init", "-q"]);
        std::fs::write(root.join("repo/tracked.txt"), "baseline\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ]);
        let output = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .args(["--exact", NAME, "--nocapture"])
            .env(RUN, root)
            .env("ACP_FIXTURE_DIR", root)
            .env("OMS_PROVIDER_ACP", "other, antigravity ,")
            .env("HOME", root.join("home"))
            .env("TMPDIR", root.join("tmp"))
            .env(
                "PATH",
                std::env::join_paths([root.join("bin"), root.join("sysbin")]).unwrap(),
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        let out = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{out}");
        assert!(out.contains("1 passed;"), "child ran no test: {out}");
    }

    fn child(root: &Path) {
        use oms_command_telemetry::store::usage;
        let repo = root.join("repo");
        let stop = Arc::new(AtomicBool::new(false));
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let collab = CollabServices::new(&stop, source).unwrap();
        let ask_within = |mode: &str, timeout: &str| {
            std::fs::write(root.join("mode"), format!("{mode}\n")).unwrap();
            let args = osv(&[
                "--providers",
                "antigravity",
                "--model",
                "provider-default",
                "--prompt",
                "Summarize tracked.txt",
                "--no-task",
                "--no-memory",
                "--no-verify",
                "--no-ml-context",
                "--no-graph-context",
                "--allow-no-change",
                "--print-timeout",
                timeout,
            ]);
            let (code, stdout, stderr) = oms_command_peer::run_with_executor(
                "peer-ask", &args, &repo, source, &stop, &collab,
            );
            let log = std::fs::read_to_string(root.join(format!("{mode}.log"))).unwrap();
            let mut out = format!(
                "{}{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            // The rendered artifact carries the provider answer and diagnostics.
            if let Some(artifact) = out.lines().find(|line| line.ends_with(".md")) {
                out.push_str(&std::fs::read_to_string(artifact).unwrap_or_default());
            }
            (code, out, log)
        };
        let ask = |mode: &str| ask_within(mode, "60s");

        let (code, out, log) = ask("positive");
        assert_eq!(code, 0, "{out}\n{log}");
        assert!(out.contains("ACP fixture answered"), "{out}");
        assert!(!out.contains("agent log line"), "{out}");
        // A short digest correlates this session without exposing its ID.
        assert!(!out.contains("sess-fixture"), "{out}");
        assert!(out.contains("child-stderr-withheld"), "{out}");
        assert!(
            out.contains(
                "protocolVersion=1; capabilities=loadSession,sessionCapabilities.close; session_sha256=33f783a17625; mode=default; session_context_tokens=35/1000"
            ),
            "{out}"
        );
        assert!(
            log.ends_with("eof\n"),
            "stdin was not closed after end_turn: {log}"
        );
        let calls = usage::load(&repo).unwrap().calls;
        let receipt = &calls.last().unwrap().receipt;
        assert_eq!(receipt.identity.provider, "antigravity");
        assert_eq!(
            receipt.phase,
            usage::Phase::Unknown,
            "ACP v1 reports no invocation usage"
        );
        assert_eq!(receipt.usage, usage::Usage::default());
        assert_eq!(receipt.cleanup_complete, Some(true));

        let (code, out, log) = ask("version");
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("no prompt sent"), "{out}");
        assert!(
            !log.contains("session/new") && !log.contains("session/prompt"),
            "{log}"
        );
        assert!(log.ends_with("eof\n"), "{log}");

        let (code, out, log) = ask("premature");
        assert_ne!(code, 0, "{out}\n{log}");
        assert!(!log.contains("session/prompt"), "{log}");

        // A nonzero exit after end_turn is not success.
        let (code, out, _) = ask("exit");
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("exit=3"), "{out}");
        assert!(!out.contains("ACP fixture answered"), "{out}");

        // A child can outlive a complete stdio exchange. The supervisor can
        // terminate that idle process without truncating either stream.
        let (code, out, log) = ask("linger");
        assert_eq!(code, 0, "{out}\n{log}");
        assert!(out.contains("ACP fixture answered"), "{out}");
        assert!(log.ends_with("eof\n"), "{log}");
        let calls = usage::load(&repo).unwrap().calls;
        assert_eq!(calls.last().unwrap().receipt.cleanup_complete, Some(true));

        // An open output stream at shutdown could still contain a partial
        // frame or a duplicate response. Cleanup alone cannot prove EOF.
        let (code, out, log) = ask("open");
        assert_ne!(code, 0, "{out}\n{log}");
        assert!(log.ends_with("eof\n"), "{log}");
        assert!(out.contains("supervisor-stopped=ConsumerCutoff"), "{out}");
        assert!(!out.contains("ACP fixture answered"), "{out}");

        // A non-asking mode is switched back before the prompt is sent.
        let (code, out, log) = ask("auto");
        assert_eq!(code, 0, "{out}\n{log}");
        assert!(out.contains("ACP fixture answered"), "{out}");
        assert!(out.contains("mode=auto->default"), "{out}");
        let set_mode = log.find("session/set_mode").expect(&log);
        assert!(set_mode < log.find("session/prompt").expect(&log), "{log}");

        // A prompt written to a closed pipe is an input failure, not unknown cleanup.
        let (code, out, log) = ask("drain");
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("no terminal prompt response"), "{out}");
        assert!(out.contains("input-broken-pipe"), "{out}");
        assert!(!out.contains("cleanup-incomplete"), "{out}");
        assert!(
            log.ends_with("drained\n") && !log.contains("session/prompt"),
            "{log}"
        );

        // The soft deadline asks the agent to cancel before the hard deadline.
        let (code, out, log) = ask_within("deadline", "12s");
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("timed out after"), "{out}");
        assert!(out.contains("stop_reason=cancelled"), "{out}");
        assert!(out.contains("cancel=deadline"), "{out}");
        assert!(!out.contains("supervisor-stopped"), "{out}");
        assert!(log.contains("\"method\":\"session/cancel\""), "{log}");
        assert!(
            log.ends_with("eof\n"),
            "agent was killed instead of answering: {log}"
        );
        let calls = usage::load(&repo).unwrap().calls;
        assert_eq!(calls.last().unwrap().receipt.cleanup_complete, Some(true));

        // No offered rejection: the client cancels and bounds its own wait.
        let started = std::time::Instant::now();
        let (code, out, log) = ask("noreject");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(40),
            "{out}"
        );
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("cancel=permission-without-reject"), "{out}");
        assert!(log.contains("\"method\":\"session/cancel\""), "{log}");
        assert!(log.contains("\"outcome\":\"cancelled\""), "{log}");
        assert!(!log.contains("\"outcome\":\"selected\""), "{log}");

        // Interruption asks the agent first; the flag stays set, so run last.
        let handler =
            signal_hook::flag::register(signal_hook::consts::SIGUSR1, Arc::clone(&stop)).unwrap();
        let (code, out, log) = ask("cancel");
        signal_hook::low_level::unregister(handler);
        assert_ne!(code, 0, "{out}");
        assert!(log.contains("\"method\":\"session/cancel\""), "{log}");
        assert!(
            log.ends_with("eof\n"),
            "agent was killed instead of answering: {log}"
        );
        let calls = usage::load(&repo).unwrap().calls;
        let receipt = &calls.last().unwrap().receipt;
        assert_eq!(receipt.phase, usage::Phase::Unknown);
        assert_eq!(receipt.cleanup_complete, Some(true));
    }
}
