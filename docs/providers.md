# Providers

Checked on 2026-12-17 with codex 0.178.0, claude 2.1.351, agy 1.5.32,
kiro-cli 3.11.1 and pi 1.10.0. "Live" means a real model call was made.
A write check also tried to write outside the copy, and a cancel check stopped
the run while its shell tool was working and looked for survivors.

| | codex | claude | agy | kiro | pi |
|---|---|---|---|---|---|
| Plan | ChatGPT | Claude | Google AI | Kiro | logins made in Pi |
| Picked automatically | yes | yes | yes | no | no |
| Read-only by | OS sandbox | no write or shell tool | deny rules | denied approvals | read tools only |
| Apps, plugins, MCP, hooks closed by | feature switches | tool list, empty settings | deny rule | untrusted workspace, denied approvals | start options |
| Write run | yes | yes | yes | no | no |
| Models from | `debug models` | control stream | `models` | `--list-models` | RPC `get_available_models` |
| Limits from | app server | control stream, no prompt; else the last run | `usage` | `/usage` | nowhere |
| Live: read-only | yes | yes | yes | yes | yes |
| Live: write, escape blocked | yes | yes | yes | – | – |
| Live: cancel, nothing left | yes | yes | yes | no | – |
| Live: follow-up | yes | yes | yes | yes | – |

**Kiro** is used only when you name it. Its
[FAQ](https://kiro.dev/faq/) allows Kiro CLI and software development
automation, but forbids "third-party automation harnesses … that route requests
outside of Kiro's native interfaces". OMS starts the official CLI unchanged, yet
the text does not name this case, so automatic use is your decision: add
`"kiro"` to `order`. Its catalog has no effort levels, so an effort is refused.

**agy** accepts use as a subagent of another harness in its unmodified form
([FAQ](https://antigravity.google/docs/faq)). **Claude** runs through its own
CLI; Pi's Anthropic login is not used as a worker.

## Billing

- A worker inherits a short allowlist of variables. API keys, endpoints and cloud
  switches are dropped even if `pass_env` names them, and a login variable goes
  only to the CLI it belongs to. `oms-v2 doctor` lists what was kept back.
- `subscription` runs. `metered` and `unknown` are refused, in fallback too.
- A plan login and its remaining quota are separate questions, and so are
  credits. Status shows each one, or says that it is not known.

| | Beyond the plan | What OMS does |
|---|---|---|
| codex | pays from credits silently; no switch per run | refuses from 98%, and while limits cannot be read; reads them every 60 s during a run and stops it |
| claude | pays if extra usage is on | refuses from 98% unless extra usage is off; stops when the stream reports overage |
| agy | pays if AI credits are on | runs with `useG1Credits: false`, its official switch, so up to 100% |
| kiro | not reported | refuses from 98% |
| pi | accounts, limits and credits are not reported | runs when you name it, and says so in the route |

**What this cannot promise.** 98% is a margin, not a limit: percentages are
rounded, arrive late, and one long request can use more than 2%. What was used
before a stop is spent, possibly from credits. Only the provider's own account
settings rule that out. With `strict_no_overage = true` OMS runs nothing unless
the provider shows a current quota and credits that are off; that refuses Pi,
Kiro and any account that holds credits.

### A second account

`home` points a provider at another configuration directory, so that workers use
a second login of yours while your own sessions keep the first:

```bash
CODEX_HOME=~/.codex-work codex login       # or CLAUDE_CONFIG_DIR, PI_CODING_AGENT_DIR
```

Then set `home = "~/.codex-work"` under `[providers.codex]`. `oms-v2 doctor`
shows a short fingerprint for each account. OMS never changes accounts by itself.
agy and Kiro offer no such directory.

### Pi's own model

Workers are checked by the core. The main model belongs to Pi, so the extension
checks it, from the kind of login only. `/oms quota` shows the result:

| | |
|---|---|
| `verified subscription` | a plan login of a provider Pi documents as one; sent |
| `local` | an endpoint on this machine; sent |
| `verified metered` | an API key, or a Claude login, which Anthropic bills per token in Pi; stopped |
| `unknown billing` | virtual models, unknown logins, keys that may belong to a plan; stopped |

Pi cannot refuse a model switch, so the request is stopped before it is sent:
prompts, follow-ups, retries, compaction and cache warming. Not covered: Pi
without this extension, calls other extensions make on their own, and credits a
plan may spend by itself. Name a provider in `allow_main_providers` to use it
anyway; workers stay on subscriptions.

## How one is chosen

A provider or model you name is used or refused, never replaced. Otherwise the
first one in `order` that can do the job is taken, moved down or up by what can
be observed:

1. failed twice in the last ten minutes: last
2. for opinions, reviews and checks, same vendor as the main model: later
3. little of its plan left: later, from 90% used, or from 70% for work that is
   not `deep`
4. at least half left in a window that resets within the hour: earlier, also not
   for `deep` work, because what is left expires

The run's route records these reasons and why others were skipped. Small tasks
need no worker at all; the tool text tells the main model so.

agy uses Neon for both `balanced` and `deep`, with medium and high effort. Carbon
exists, but Google ranks it beside Neon, not above it, both draw on the same
quota, and it has no `xhigh`. Name it if you want it.

Efforts come from each CLI's own catalog, per model. An effort a model lacks is
an error. Pi would lower it silently, so OMS asks Pi for its model map first.

Places are file locks that the kernel frees when a session ends or dies, so a
crash leaves none behind. A run that finds all of them taken waits and says so;
nothing decides who is next.

## Settings

`~/.config/oms-v2/config.toml`, all optional; these are the defaults:

```toml
order = ["codex", "claude", "agy"]
pass_env = []                       # more variables for workers, `NAME` or `PREFIX*`

[billing]
subscription_only = true
allow_metered_api = false           # needs subscription_only = false as well
allow_paid_fallback = false
allow_credit_overage = false
strict_no_overage = false           # run only where nothing beyond the plan can be spent
allow_main_providers = []           # Pi providers the main model may use anyway
on_quota_exhausted = "switch_or_stop" # to another subscription; or "stop"
overage_margin_percent = 2.0
recheck_secs = 60                   # limits during a run, where the stream lacks them

[limits]
max_parallel_workers = 3            # per Pi session
max_global_workers = 6              # over all sessions of this user
max_provider_workers = 3            # over all sessions, for one provider
max_nested_depth = 1
max_fallbacks = 2
timeout_secs = 1800
keep_runs = 200

[providers.agy]                     # name fragments, matched against the catalog
fast = ["hydrogen"]
balanced = ["neon"]
deep = ["neon"]
exclude = ["argon", "orchestrator"]                 # never automatic, still usable by name
```

A repository can only narrow this, in `.oms-v2.toml`:

```toml
deny_providers = ["agy", "kiro"]    # or one login of Pi: "pi/xai"
```

Files in nested directories add to it and cannot take anything back. `codex` and
`agy` also cover the same vendor's login in Pi. An unknown name or a file that
cannot be read refuses every run there, so a typo does not open the project.

## Advisor

`/oms advisor MODE` applies to the Pi session. The files before and after a turn
are compared, so edits by a shell command, a formatter, a generator or Git count,
and work that was already there does not.

- `off`: the default.
- `manual`: says when a change is worth a review. `/oms advisor now` asks for one.
- `smart`: reviews code when a check failed on the way, the request mentions a
  review, at least 3 code files or 30 lines changed. Prose, lock files and layout
  do not count. It cannot tell that a short change is numerically delicate; use
  `now` for that.
- `always`: reviews every turn that changed a file.

The same change is reviewed once. Advice waits for your next prompt and starts no
turn of its own, so it cannot trigger another review.
