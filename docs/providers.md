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
| Write run | yes | yes | yes | no | no |
| Models from | `debug models` | control stream | `models` | `--list-models` | `--list-models` |
| Limits from | app server | control stream, no prompt; else the last run | `usage` | `/usage` | Codex limits, same account assumed |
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

- A worker inherits a short allowlist of variables; API keys are not on it.
- `subscription` runs. `metered` and `unknown` are refused, in fallback too.
- If an account holds credits, a run is refused from 98% of the plan, because
  some CLIs switch to credits silently. Codex is also refused while its limits
  cannot be read. agy also gets `useG1Credits: false`.
- If Claude reports overage during a run, the run is stopped.
- A long run can still cross a limit after it started. OMS sees that only if the
  provider reports it in the stream.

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
allow_main_providers = []           # Pi providers the main model may use anyway
on_quota_exhausted = "switch_or_stop" # to another subscription; or "stop"
overage_margin_percent = 2.0

[limits]
max_parallel_workers = 3            # per core process
max_nested_depth = 1
max_fallbacks = 2
timeout_secs = 1800
keep_runs = 200

[providers.agy]                     # name fragments, matched against the catalog
fast = ["hydrogen"]
balanced = ["neon"]
deep = ["neon"]
exclude = ["argon"]                 # never automatic, still usable by name
```

A repository can only narrow this, in `.oms-v2.toml`:

```toml
deny_providers = ["agy", "kiro"]
```
