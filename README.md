<p align="center"><img src="docs/assets/hero-providers.png" alt="The oh-my-setting Rust OMS hub connects Claude Code with a coral pixel emblem, Codex with a blue-violet terminal cloud, and Antigravity with a multicolor orbit" width="100%"></p>

<p align="center">
  <a href="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml"><img src="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/rust-1.99.1-orange" alt="Rust 1.99.1">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20WSL2-0ea5e9" alt="Linux, macOS, Windows via WSL2">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-22c55e" alt="MIT license"></a>
</p>

<p align="center"><a href="README.ko.md">한국어</a></p>

**oh-my-setting (OMS)** starts one coding CLI in your Git repository. Choose Codex, Claude Code, Antigravity or Pi through the Codex gateway. Edit files, run tests and use native subagents directly. OMS can keep work history, resume sessions and ask another provider for a second opinion.

## Quick start

Install on Linux, macOS or WSL2 with Bash 5+ and curl. The installer configures shared instructions and available provider integrations. See [installation and rollback](docs/INSTALL.md) for prerequisites and options.

```bash
curl -fsSL https://raw.githubusercontent.com/eightmm/oh-my-setting/main/install.sh | bash -s -- --ref main
```

In your project directory, run `oms` and pick a CLI. You can start coding without a Plan, a Room or a peer call.

| Task | Command |
|---|---|
| Open a session with the tmux Board | `oms panel --layout split` |
| Watch without launching another agent | `oms panel --watch` |
| Reopen the Board | `oms panel --reopen` |
| Check pending decisions | `oms inbox` |
| Check your installation or update it | `oms doctor` or `oms update` |
| Browse commands | `oms list` or `oms list --all` |

## Reading the Board

<p align="center"><img src="docs/assets/panel-board.svg" alt="Example Board showing the current task, Main session, pending decisions and provider activity" width="100%"></p>

*Example with an active Plan and Room. Starting OMS alone does not launch these extra sessions.*

Overview prioritizes the Room’s assigned task, then work in progress. **Plan counts track recorded task states.** Merging a PR does not automatically mark those tasks done.

If all non-cancelled tasks were last updated over 24 hours ago and no claim or Room task keeps the Plan active, Overview hides its goal and counts. Summary still shows the Plan. History and outstanding decisions stay intact.

[Board controls](docs/TERMINAL-PANEL.md#keys) · [Plan visibility](docs/TERMINAL-PANEL.md#goal-and-task-states) · [Desktop and SSH integrations](docs/DASHBOARD.md)

## Optional collaboration

Use `oms peer-review` for a second look at a diff or `oms peer-delegate` for scoped edits in a separate worktree. Accepting a patch and publishing it require separate authorization.

For background advice, the user first approves a provider, model and call limit for the checkout. **By default the peer can read tracked files, including local edits.** Failed and cancelled calls count toward the limit.

Check access with `oms consult --auto-status`. Use `--committed-only` when granting access to exclude local edits. Revoke access with `oms consult --disable-auto`.

With a grant, an agent can ask a question and continue working. The same session retrieves the answer later.

```bash
oms consult --auto --async --request-id parser-1 --intent diagnosis --prompt "Which input triggers the failure?"
oms consult --result --request-id parser-1
```

Reading the answer records receipt. Verify it before acting. See [grants, limits and recovery](docs/NATIVE-COLLABORATION.md).

## More guides

- [Project context](docs/PROJECT-CONTEXT.md) · [Work history and handoff](docs/COMPONENTS.md#state-memory-and-handoff)
- [Experiments and execution](docs/OMS-RUNTIME.md) · [SSH and Slurm](docs/COMPONENTS.md#ml-and-hpc-components)
- [MCP, ACP and local A2A tests](docs/NATIVE-PROTOCOLS.md) · [Offline evaluation](docs/NATIVE-BENCHMARK.md)
- [Documentation](docs/README.md) · [Contributing](CONTRIBUTING.md)
