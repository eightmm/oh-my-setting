# Architecture

```
you ── Pi ── extensions/pi (TypeScript) ── JSON-RPC over stdio ── oms-v2 serve
                                                                      │
you ── oms-v2 run / agents / … ───────────────────── crates/oms-core ─┤
                                                                      ├─ codex
                                                                      ├─ claude
                                                                      ├─ agy
                                                                      ├─ kiro-cli
                                                                      └─ pi
```

| Part | Owns |
|---|---|
| `crates/oms-core` | providers, billing guard, routing, processes, worktrees, run records |
| `crates/oms-cli` | the `oms-v2` command, including the `serve` endpoint |
| `extensions/pi` | four tools, `/oms`, the Agent Hub. No policy |

Pi keeps the conversation, the model loop, its own logins, themes and sessions.
Pi starts one core per Pi process, on first use. It outlives `/new`, `/resume`,
`/fork` and `/reload` while agents work; a result reaches only the session that
asked for it. Quitting Pi stops them. Without a core Pi works as usual
and the tools return an error that says what is missing.

## A run

1. **Admission.** Depth limit, duplicate check, resumable session.
2. **Routing.** Candidates come from `order` or from the named provider. Each is
   dropped with a reason if it is missing, logged out, denied, not a
   subscription, or at its limit. The rest are ranked: providers that failed
   recently, the main model's own vendor (for opinions) and nearly full plans go
   last. Routing happens again when a queued run starts.
3. **Execution.** The official CLI runs in its own process group with the task
   on stdin. Its JSON stream becomes a few common events.
4. **Outcome.** Success needs the provider's end marker, an answer and exit
   code 0. Anything else is a named failure with the partial text kept.
5. **Fallback.** Only for an unnamed provider, only on login, limit, model or
   transport trouble, and only if no file changed. Billing is checked again
   before each one.

Cancel and timeout send TERM to the group, then KILL after three seconds. The
leader is reaped last, so its group id cannot have been reused. Agent CLIs start
tools in sessions of their own; on Linux those are found by the run id in their
environment and killed too. On macOS such a tool can outlive its run.

A core that was killed leaves records with its PID and start time. The next
core, and only one at a time, stops any surviving worker, collects its patch and
marks the run `interrupted`. Changes that cannot be collected stay in their
worktree, and the record says where.

## A background command

The extension gives Pi's own `bash` two more parameters, `background` and
`wake`, instead of adding a tool, so a permission extension that watches `bash`
sees these commands too. It leaves a `bash` of another extension alone. A
command is a run with the action `job`: same records, cancel and recovery, but
no routing, no duplicate check and, unless one is given, no time limit below a
week. It gets the environment of Pi. What it leaves running when its shell exits
is stopped.

Ends that fall within 400 ms share one message. A failure starts a model turn; a
success does so only with `wake`. Of the output the first 3 MiB and at least the
last 512 KiB are kept.

`output.digest` leaves out lines that say a step went well: passed tests,
compile and download progress, training steps, long repeats. It decides by fixed
patterns, keeps everything else word for word and leaves diffs alone. Long
foreground output goes through it before it first enters the context, so no
prompt cache is lost, and the result names the file with the whole.

## State

`~/.local/state/oms-v2/runs/<id>/` holds `run.json` (atomic), `result.md`,
`transcript.txt` and `change.patch`. The newest 200 runs stay. There is no
database and no other copy of this data; V1 files are never read.

## Protocol

JSON-RPC 2.0, one message per line; logs go to stderr. `initialize` comes first
and carries `protocol_version` (now 1), which changes only when an existing
field changes meaning.

| Method | Parameters | Result |
|---|---|---|
| `providers.list` | `refresh` | `providers` with login, billing, models, quota |
| `route.resolve` | as `agent.run` | `choices` in order, `excluded` with reasons |
| `agent.run` | `action`, `task`, `cwd`, options | `run`, `duplicate`; returns at once |
| `agent.wait`, `agent.get`, `agent.cancel` | `id` | `run` |
| `agent.list` | `session`, `limit` | `runs`, newest first |
| `agent.result` | `id` | `run`, full `text` |
| `agent.output` | `id`, `offset` | transcript `text`, `next` offset |
| `agent.verdict` | `id`, `verdict` | `run` |
| `job.start` | `command`, `cwd`, `name`, `timeout_secs`, `session`, `shell` | `run`; returns at once |
| `output.digest` | `text` | `text` without routine lines, how many were `dropped` |
| `workspace.changes` | `cwd`, `since` | `tree` of the files now, `files` that differ from `since` |
| `shutdown` | | cancels what runs, then exits |

Notifications: `agent.started` (one per attempt), `agent.progress` and
`agent.finished` (exactly one per run the core settles; a run settled by a later
core is only in the list). At most 64 requests are open at once; more are
refused, but a cancel always gets through. Progress is dropped when the client is slow;
replies and results are not. `tests/fixtures/protocol.json` is the contract that
Rust and TypeScript tests both check.
