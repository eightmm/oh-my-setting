<p align="center"><img src="docs/assets/hero-providers.png" alt="The oh-my-setting Rust OMS hub connects Claude Code with a coral pixel emblem, Codex with a blue-violet terminal cloud, and Antigravity with a multicolor orbit" width="100%"></p>

<p align="center">
  <a href="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml"><img src="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/rust-1.99.1-orange" alt="Rust 1.99.1">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20WSL2-0ea5e9" alt="Linux, macOS, Windows via WSL2">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-22c55e" alt="MIT license"></a>
</p>

<p align="center"><a href="README.ko.md">한국어</a></p>

**oh-my-setting (`oms`)** is a native-first collaboration control plane written in Rust. Keep using your CLI’s tools, planning and editing. OMS adds session recovery, shared evidence, permission checks and optional cross-provider collaboration.

---

## What you can do

| Task | OMS tools and behavior | Guide |
|---|---|---|
| **Start a project session** | In a terminal, `oms` starts only the selected Codex, Claude Code, Antigravity (Agy) or gateway-backed Pi session. Main identifies the user-facing session. The optional Board shows recorded calls, quota and usage. Codex desktop and ChatGPT Work support interactive control through `@OMS`. Other apps offer read-only views. | [Terminal panel](docs/TERMINAL-PANEL.md) · [Host support](#one-panel-every-host) |
| **Work directly or in parallel** | Your CLI can edit, plan and use native tools and subagents. For scoped writes in a separate worktree, use `oms peer-delegate`. Role presets remain available through `oms panel --routes`. | [Native collaboration](docs/NATIVE-COLLABORATION.md) · [Accounts](docs/TERMINAL-PANEL.md#provider-accounts) |
| **Get independent advice and review** | Use `oms consult --auto --async` within a checkout grant. Explicit requests can use `oms consult` for a conversation, `oms peer-ask --debate 1` to compare answers or `oms peer-review` for a diff review. Check findings against the source. | [Peer collaboration](docs/COMPONENTS.md#asking-other-agents) |
| **Capture project intent and find affected code** | `oms init` sets up project policy. `PROJECT.md` records the agreed scope, decisions, and verification. `oms graph project` finds symbols, dependencies, and affected paths, and `oms runtime context` builds bounded context for a task. | [Project context](docs/PROJECT-CONTEXT.md) · [Graph guide](docs/GRAPH-ENGINEERING.md#project-graph) |
| **Plan, track, and hand off work** | `oms agent-plan` tracks dependencies and review state. `oms inbox` and `oms state dashboard` surface work that needs attention. `oms agent-task`, `oms journal`, and `oms session-handoff` preserve resume notes, work history, and session summaries. | [Planning](docs/COMPONENTS.md#plans-and-bounded-autonomy) · [State and handoff](docs/COMPONENTS.md#state-memory-and-handoff) |
| **Verify and publish changes** | `oms patch-admit` and `oms patch-land` check and apply delegated patches. `oms land` gates a committed change, opens an authorized GitHub pull request and waits for CI; it merges only with `--merge`. `oms draft-pr` publishes a verified HEAD as a draft PR when authorized. | [Verification and release](docs/COMPONENTS.md#verification-and-release) |
| **Install and maintain OMS** | Choose capability profiles, inspect configuration with `oms status` and `oms doctor`, update through `oms update`, and restore managed configuration with `oms uninstall`. | [Installation and updates](docs/INSTALL.md) |
| **Extend into optional workflows** | `oms runtime` exposes task evidence, experiments, and supported execution backends. `oms recipe` and `oms autopilot` run explicit workflows. Research and HPC tools cover dataset checks, local queues, remote SSH targets, and Slurm submission and reconciliation. `oms harness` provides an experimental Codex inference bridge for Pi and Claude Code. | [Runtime](docs/OMS-RUNTIME.md) · [Recipes](docs/RECIPES.md) · [ML and HPC](docs/COMPONENTS.md#ml-and-hpc-components) · [Alternate harnesses](docs/CODEX-HARNESSES.md) |

---

## Quick start

```bash
curl -fsSL https://raw.githubusercontent.com/eightmm/oh-my-setting/main/install.sh | bash
```

In a Git repository, run `oms` to choose and start one native CLI. For the optional tmux Board, run `oms panel --layout split`. You can also open Codex, Claude Code, or Antigravity in a project directory and ask it to **“Start this project.”**

| Host | Requirements |
|---|---|
| **Linux (glibc, Ubuntu 20.04+)** | Bash 5.0+ and `curl`. The installer can add missing `git`, `tar`, `gzip`, and `find` with root or sudo. |
| **macOS** | Bash 5.0+ (`brew install bash`), `curl`, Command Line Tools (`xcode-select --install`). |
| **Windows via WSL2** | A glibc Linux distro on WSL2 filesystem (native Windows Git Bash / MSYS2 is refused). |

OMS runs as a native Rust CLI at `~/.local/bin/oms`. The core commands require no system Python setup. The default `core` install provisions one coding-agent provider, and the managed panel uses tmux. [Installation guide](docs/INSTALL.md)

Agent apps can show the same OMS panel; see [One panel, every host](#one-panel-every-host).

<details>
<summary>What the installer configures</summary>

- **Global rules** link provider files to OMS shared rules. The installer backs up existing files to `<file>.backup.<timestamp>` so `oms uninstall` can restore them.
- **Provider integrations** set up available skills, hooks, HUDs, plugins, and MCP server registrations according to the provider and install options.
- **Native CLI** uses the managed checkout at `~/.oh-my-setting` and the launcher under `~/.local/bin`.
- **Scheduled updates** require successful CI for the selected SHA and preserve local checkout edits. Pass `--no-auto-update` to the installer to skip scheduling. [Update policy](docs/INSTALL.md#verification-policy)

</details>

```bash
oms doctor       # Verify harness wiring and provider readiness
oms update       # Update the OMS installation through its configured ref
oms uninstall    # Remove managed links and restore backed-up config files
```

---

## One panel, every host

The goal of oh-my-setting is one project panel that follows you between agents. The Rust runtime keeps the project state (goal, plan, attempts, reviews, usage) and reads Git and GitHub status live, and every host draws its view from OMS instead of keeping its own copy. In the terminal, `oms panel --layout split` opens the Board with Main selection and switching, provider overview, quota, and the results reader ([In the terminal](#in-the-terminal) · [guide](docs/TERMINAL-PANEL.md)). Agent apps receive the panel from `oms mcp-server` as an MCP App, and the Claude Code pane reads OMS on the same machine.

`oms --version` prints the release shared by the runtime and bundled plugins, while the panel resource suffix identifies cached UI content. Hooks and panel plugins are independent, so projects can use the panel without enabling hooks.

### Plugins and integrations

| Plugin or marketplace entry | Host | What it adds | How to install | Manifest |
|---|---|---|---|---|
| **`oms@oh-my-setting-local`** | Codex desktop, ChatGPT Work (local OMS) | Interactive [MCP App panel](docs/assets/oms-chat-panel.png) plus `@OMS` (`oms-connect`, `oms-project` skills): select a session, set a goal, follow calls and handle approvals from chat | Marketplace: import the repository root catalog and install **OMS** ([guide](docs/DASHBOARD.md#oms-in-codex-and-chatgpt-work)) | [`plugins/oms/plugin.json`](plugins/oms/plugin.json) · [`.agents/plugins/marketplace.json`](.agents/plugins/marketplace.json) |
| **`oms@oms-ssh`** | Codex desktop, ChatGPT Work (remote OMS over SSH) | Same interactive [MCP App panel](docs/assets/oms-chat-panel.png) plus `@OMS` over the `oms-runtime` OpenSSH host alias | Marketplace: import catalog path `plugins/oms-ssh` and install **OMS** ([guide](docs/DASHBOARD.md#oms-in-codex-and-chatgpt-work)) | [`plugins/oms-ssh/oms/plugin.json`](plugins/oms-ssh/oms/plugin.json) · [`plugins/oms-ssh/.agents/plugins/marketplace.json`](plugins/oms-ssh/.agents/plugins/marketplace.json) |
| **`oms-panel`** (`plugins/oms-app`) | Claude Desktop, Antigravity App 2.34+ | Read-only [MCP App panel](docs/assets/oms-chat-panel.png) (projects, Board, Git and GitHub, usage, command catalog) inline, expanded, or as a side panel where the host and account allow it; checked-in config uses `oms-runtime` SSH | Manual: add `oms-panel` from `mcp_config.json` in Claude Desktop, or install `plugins/oms-app` in Antigravity App ([guide](docs/DASHBOARD.md#claude-and-antigravity)) | [`plugins/oms-app/plugin.json`](plugins/oms-app/plugin.json) · [`plugins/oms-app/mcp_config.json`](plugins/oms-app/mcp_config.json) |
| **`oms-panel@oh-my-setting`** | Claude Code v2.1.287+ | Read-only `oms-panel` pane beside the transcript (`/oms-panel`), drawn from `oms state dashboard --json` | Marketplace: `claude plugin marketplace add eightmm/oh-my-setting`, then `claude plugin install oms-panel@oh-my-setting` at user scope (or local `claude --plugin-dir plugins/claude-code`; [README](plugins/claude-code/README.md)) | [`plugins/claude-code/.claude-plugin/plugin.json`](plugins/claude-code/.claude-plugin/plugin.json) · [`.claude-plugin/marketplace.json`](.claude-plugin/marketplace.json) |
| **`oh-my-setting@oh-my-setting-local`** | Codex CLI, Codex desktop | Harness hooks (`OMS Hooks`): session handoff, permission checks, optional collaboration hints and lifecycle counters | Installer: registered automatically when `codex` is on `PATH` ([install guide](docs/INSTALL.md)) | [`plugins/oh-my-setting/.codex-plugin/plugin.json`](plugins/oh-my-setting/.codex-plugin/plugin.json) · [`.agents/plugins/marketplace.json`](.agents/plugins/marketplace.json) |
| **`oh-my-setting`** (`plugins/antigravity`) | Antigravity CLI, Antigravity IDE | Harness state over MCP: task packet, fail-ledger, handoff digests, and Work Journal | Installer: installed automatically when Antigravity is present ([install guide](docs/INSTALL.md)) | [`plugins/antigravity/plugin.json`](plugins/antigravity/plugin.json) |
| **`oms-skills@oh-my-setting`** | Claude Code (plugin-only skill setups) | Optional shared `oms-*` skills bundle; requires `oms` installed, and is not needed on normal installs where linked skills would appear twice | Marketplace (manual, optional): `claude plugin marketplace add eightmm/oh-my-setting`, then `claude plugin install oms-skills@oh-my-setting` ([note](docs/COMPONENTS.md#local-skills-and-optional-bundle-operations)) | [`.claude-plugin/marketplace.json`](.claude-plugin/marketplace.json) |

### In the terminal

Run `oms` in a terminal and choose one native CLI. `OMS_PANEL_MAIN` can preselect it.
You can edit, plan and use native subagents without creating a Room or a Plan.
For a tmux Board with Room ownership, use `oms panel --layout split`.
`oms panel --reopen` restores that Board. [Startup and recovery](docs/TERMINAL-PANEL.md#default-main-selection)

With a verified managed Codex Main, press `s` on the Board, pick a target such
as AGY and press `Y`. Eligible Linux hosts also support assisted Claude exit.
For AGY, Pi and other Claude hosts, exit normally and pick the next CLI at startup. [Main switching](docs/TERMINAL-PANEL.md#swap-the-main)

**Direct work** lists calls Main assigned itself (Enter opens the result),
**Needs you** links items that wait for input, and `w` shows reported weekly
quota; missing readings stay unknown. `oms panel --watch` opens a standalone
Board. [Panel controls](docs/TERMINAL-PANEL.md#keys)

`oms list` shows the everyday commands; `oms list --all` the full catalog. [Command catalog](docs/COMPONENTS.md) · [Command migration](docs/COMPONENTS.md#command-migration)

<p align="center"><img src="docs/assets/panel-board.svg" alt="OMS panel board showing weekly quota, goal progress, the Main session, attention items, and provider-grouped Codex, Claude, and Antigravity activity" width="100%"></p>

<details>
<summary>MCP App, results reader, and dashboard previews</summary>

- **MCP App panel (`oms mcp-server`)** shows the project goal, claimed plan tasks, result availability, and project map inside Codex desktop, ChatGPT Work, Claude Desktop, and the Antigravity App.

<p align="center"><img src="docs/assets/oms-chat-panel.png" alt="OMS MCP App panel showing the project goal, claimed tasks, result availability and project map" width="570"></p>

- **Results and diff reader** opens retained summaries, changed files, masked diffs, and captured transcripts where available.

<p align="center"><img src="docs/assets/panel-results.svg" alt="OMS panel results reader showing Summary through Transcript tabs, a failed verification result, and a completed task summary" width="100%"></p>

- **Project dashboard (`oms state dashboard`)** shows the goal, plan readiness, recent attempts, and suggested next commands. [Dashboard guide](docs/DASHBOARD.md)

<p align="center"><img src="docs/assets/dashboard.svg" alt="OMS dashboard showing observation status, goal, plan, lifecycle attempts, artifact operations, review gate, and acceptance criteria" width="100%"></p>

</details>

---

## How it works

<p align="center"><img src="docs/assets/panel-graph.svg" alt="OMS panel relationships view showing weekly quota, the Main session, attention items, and parent-linked builder, reviewer, and verifier tasks" width="100%"></p>

1. **Agree on the goal.** For a new project, the agent can conduct a short requirements interview. For an existing repository, it reads project policy, source, and retained state first. Record agreed constraints and completion checks in `PROJECT.md`.
2. **Work in the native CLI.** Investigate, edit and run checks directly. When parallel work helps, keep delegated writes in distinct path scopes. By default, `oms peer-delegate` uses detached Git worktrees under `${XDG_CACHE_HOME:-$HOME/.cache}/oh-my-setting/worktrees`.
3. **Check the result.** Run affected checks and request independent review where the change requires it. Admit a delegated patch against its scope and evidence before applying it.
4. **Land and hand off.** Use `oms land` to publish the verified change as an authorized pull request; merge with `--merge` only when asked. Record the delivery evidence and remaining work in the journal or handoff so the next session can resume.

<details>
<summary>Example prompts you can use</summary>

```text
Start this project.
Run a peer review of the current diff.
Ask all three models with one debate round: vector DB or pgvector?
Delegate this to codex: add input validation to scripts/train.py.
Take this confirmed PROJECT.md through implementation to a Draft PR.
Check this dataset's group split for leakage before I train.
Wait for Slurm job 12345, then digest its log and report.
Update oh-my-setting and re-run its doctor.
```

</details>

---

### Asking a peer during work

Ordinary work and automatic consultation need no OMS Plan, role or panel.
To allow read-only questions in one checkout, the user can grant a provider,
model and call limit from their own terminal. Replace `MODEL` with an available
model ID. Choose a provider other than the caller. The provider can read tracked files **including local tracked edits**
in a disposable worktree.

```bash
oms consult --allow-auto --share-project --to claude:model=MODEL --max-calls 4
oms consult --auto-status
```

An agent can submit `oms consult --auto --async --request-id parser-1 --prompt "Which input triggers the parser failure?"`
and keep working. The same session reads and acknowledges the answer with
`oms consult --result --request-id parser-1`. If the host supplies no session
ID, add the same `--session ID` to both commands. Supported hooks can offer a
brief reminder at a later event. There is no guaranteed wakeup.

Failed and cancelled calls count toward the limit. `oms consult --disable-auto`
stops new automatic calls and requests cancellation of background calls.
Explicit Plan, review and publication workflows retain their own checks.
See [native collaboration](docs/NATIVE-COLLABORATION.md) for limits and recovery.
For an optional task hint, add `--intent diagnosis` to an automatic consultation. It can select among approved efforts for the same model and account. See the [offline evaluation](docs/NATIVE-BENCHMARK.md) for measurement limits.

To record a proposed consultation locally without calling a provider, use
`--observe-auto`. Repeating the same proposal with the same ID returns the saved record.

```bash
oms consult --observe-auto --request-id trial-1 --to claude --reason conflicting-evidence
```

### Testing A2A offline

OMS tests Agent2Agent (A2A) 1.0.1 using a [recorded HelloWorld exchange](crates/oms-command-peer/tests/hello-world-v1.json)
and simulated failures. **OMS cannot connect to external A2A agents yet.**

Local clients can pass a single A2A JSON-RPC request to `oms consult --a2a`.
It supports asynchronous text-only `SendMessage`, `GetTask` and `CancelTask`
on the existing checkout grant. A successful result read acknowledges delivery.
The usual CLI and MCP commands still work with the same requests.

Run these tests from the OMS repository root with the [pinned Rust toolchain](rust-toolchain.toml).
If dependencies are missing, run `cargo fetch --locked` once while online.
The tests need no provider account, checkout grant or running server.

```bash
cargo test --locked --offline -p oms-command-peer --test a2a
cargo test --locked --offline -p oms-command-peer --test peer_contract \
  project_auto_consult_replays_one_read_only_native_call -- --exact
cargo test --locked --offline -p oms --test native_entry_contract \
  detached_peer_replays_only_to_requesting_session_and_cancels -- --exact
```

- **`a2a` (4 passed)** checks the Agent Card, `SendMessage` and `GetTask`. It also simulates a lost `CancelTask` reply and checks that recovery queries the original task without resubmitting it.
- **`peer_contract` (1 passed)** checks that two submissions to OMS with the same request ID return the same greeting. The mock CLI runs once and uses one call from a temporary grant.
- **`native_entry_contract`** submits through MCP, replays through local A2A and checks the CLI receipt, session isolation and cancellation with a fake provider.

See [protocol tests and limitations](docs/NATIVE-PROTOCOLS.md) for the reference exchange and the scope of MCP Tasks, ACP and A2A.

## Repository structure

```text
.
├── Cargo.toml             # Workspace root for all native Rust crates
├── crates/                # Native oms binary and modular control-plane crates
├── scripts/               # Thin Bash launcher (`scripts/oms`) and check gates
├── custom-skills/         # Shared `oms-*` skills and provider references
├── roles/                 # Bundled role definitions (builder, reviewer, advisor, ...)
├── templates/             # Project contract and workflow templates
├── config/                # Default panel routing and task routing policies
├── docs/                  # Architecture, CLI, install, and panel documentation
└── tests/                 # Focused Bash portability and lifecycle smoke suites
```

See the [documentation index](docs/README.md) for detailed guides and [CONTRIBUTING.md](CONTRIBUTING.md) for local verification and contribution rules.

## Design principles

- **Local-first and scoped.** OMS coordinates local files and native provider CLIs. Write delegates have a detached worktree and a declared path scope.
- **Protected outbound data.** Scrubbers check outbound text for secret patterns and mask local paths on supported surfaces. [Security boundary](docs/COMPONENTS.md#security-boundary)
- **Explicit ownership.** Delegated changes return with evidence. Accepting a patch and publishing it require separate authority.

If oh-my-setting helps your workflow, a ⭐ on [GitHub](https://github.com/eightmm/oh-my-setting) is appreciated.
