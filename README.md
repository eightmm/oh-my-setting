![OMS — one request branches into code, review and tests, then returns as a patch](docs/assets/oms.svg)

**OMS lets [Pi](https://pi.dev) delegate coding tasks, review changes and run work on your own machines.** You can also use it directly from the terminal. Workers use the official Codex, Claude Code, Antigravity, Kiro or Pi CLI with your existing login.

[Quick start](#quick-start) · [Examples](#try-it-in-a-project) · [User guide](docs/usage.md) · [Remote compute](docs/machines.md) · [Development](docs/development.md)

## Quick start

Install Git, [Rust](rust-toolchain.toml) and at least one [provider CLI](docs/providers.md). Sign in through that CLI. For the Pi extension, install Pi and the [pinned Node.js version](.node-version) too. Put `~/.local/bin` on your `PATH`.

```bash
git clone https://github.com/eightmm/oh-my-setting.git
cd oh-my-setting
scripts/install.sh --pi
oms doctor
```

For **CLI only**, omit `--pi`. To preview the installation without changing anything, run `scripts/install.sh --dry-run --pi` first. Updating an older one? Read [updating](docs/migration.md).

## Try it in a project

Run `oms` in a checkout to open Pi. Ask for an outcome, not a specific workflow:

> Find out why this test sometimes fails. Fix it and show me the test result.

Pi can work directly or bring in another agent as it learns more. A write worker edits an isolated copy. **You decide whether to apply its patch.** Open the Agent Hub with `/oms` or `Alt+A` to inspect results and diffs.

| Ask Pi | What happens |
| --- | --- |
| “Review my changes while I keep working.” | A reviewer gets the diff. You can keep editing during the review. |
| “Have another model verify that patch.” | A second agent can inspect the proposed change before you accept it. |
| “Keep fixing this until the tests pass.” | A [goal](docs/architecture.md#a-goal) tracks the checks you approve, not just the model's claim. |
| “Run this benchmark on the lab server.” | OMS uses a [registered machine](docs/machines.md) and records the code and the machine alongside the result. |

### Choose who does the work

- For work already in your Pi conversation, stay there. For a lighter new Pi session with the OMS extension installed, `OMS_PI_CONNECTED=1 pi` keeps web messages, the billing guard and usage receipts, without the OMS prompt, tools, commands or Hub. Pi still owns its model and context. No automatic delegation in that session.
- For a self-contained job, start it directly from the [project page](docs/web.md#a-task-without-a-pi-turn) or terminal. No Pi or Codex turn is needed. Use the official login of the chosen CLI, not a Claude API login in Pi.

```sh
oms run --preference subscription-only --provider claude 'Review the parser. Cite the failing case.'
oms run --preference subscription-only --provider agy --action delegate --write --verify 'npm test' 'Fix the parser and add a regression test.'
oms run --preference subscription-only --continue RUN_ID 'Keep the fix. Cover empty input too.'
```

Use a short correction on the same run instead of sending all the files again. Review patches before applying them. `oms status --usage --days 1 --by login` shows shared plan readings separately from worker use.

### From the terminal

Preview the route without calling a model, then run the review when ready:

```bash
oms run --dry-run --action review "Check the retry logic"
oms run --action review "Check the retry logic"
```

For a change in a Rust project, request a patch and a test. Replace `ID` with the returned run ID:

```bash
oms run --action delegate --write --verify "cargo test" "Fix the parser"
oms result ID --patch
oms result ID --recheck "cargo test"
```

`--recheck` tests the patch against your current files in a fresh copy. It does not apply the change to your checkout. See [more CLI examples](docs/usage.md#on-the-command-line).

On Linux, you can [limit how much CPU and memory a project uses](docs/usage.md#limit-compute-use).

## Where work runs and what it costs

OMS defaults to subscription logins and eligible local models. It blocks metered or unknown billing by default. A worker's `local-only` restriction **does not** move Pi's main model, web tools or remote commands onto your computer. See [routing and costs](docs/usage.md#costs) before using multiple accounts or enabling paid runs.

### From your other devices

[Reconnect over SSH with tmux](docs/usage.md#from-your-other-devices), or [look on from a browser](docs/web.md), which may also write to your Pi sessions, stop runs, decide on patches and look at machines if you allow it. A background shell in Pi stops when Pi quits. For longer computations, [run a remote command](docs/machines.md#running-something-there) or [submit a Slurm job](docs/machines.md#slurm).

### Optional Pi packages

[Add or remove charts, LSP or mobile support](docs/usage.md#optional-pi-packages). None is required for the CLI.

## Documentation

[Update or uninstall](docs/usage.md#update-or-uninstall) · [Settings](docs/providers.md#settings) · [Pi extensions](docs/extensions.md) · [Architecture](docs/architecture.md) · [Evaluation](docs/evaluation.md) · [Security](SECURITY.md)
