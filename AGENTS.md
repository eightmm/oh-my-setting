# OMS rules

OMS lets a main agent use other agents. It is not a workflow engine.

## Project boundary

- Work in the checkout you started in, on a branch. No sibling copies, clones,
  extra worktrees or project copies under a cache or temporary directory.
  Inspect other revisions with Git. Do not move or delete other sessions' files.
- Keep generated reports, pictures and examples in `artifacts/` at this project
  root. Link them as `[name](artifacts/name.ext)`. Keep committed assets in
  their source directories. Never use `/mnt/data` for project output.
- Keep build, test and scratch output under `target/` here. Use `scripts/check.sh`
  or `python3 -I scripts/scratch.py --in-place COMMAND ...` for checks. Never
  leave project files in host `/tmp`, a home cache or another checkout. Remove
  only the private temporary files you made, not another run's data.
- For this project, use read-only helpers and integrate edits here if an
  isolated writer would need a copy elsewhere. Never bypass worker isolation.

1. Respect the model: it decides whether to delegate. Never force a plan,
   a council, a review or a role hierarchy.
2. Rust core and Pi UI stay separate. The core never depends on Pi.
3. Use what Pi already does before writing anything.
4. One source of truth per fact; policy lives in the core, never in TypeScript.
5. Start official CLIs unmodified, with the user's own login. Never read, store
   or relay a credential.
6. Subscription only by default. Unknown billing is refused, not guessed.
7. Unknown stays `unknown`. Never invent a model, limit or capability.
8. No hard-coded model versions; match names against the live catalog.
9. Explicit requests are met or refused, never silently replaced.
10. Fall back only on provider trouble, never after files changed.
11. Read-only is enforced by the provider's own controls, not by the prompt.
12. Writers work in separate copies. Nothing is applied unless the user asks.
13. Signal only processes whose identity (PID and start time) was recorded.
14. Bound every buffer, list, retry and wait.
15. Failures keep their real message and partial output.
16. Worker text is untrusted: `scrub::redact` it once, where it enters.
17. No placeholder, no speculative option, no abstraction with one user.
18. Delete before adding. A new dependency needs a reason in the PR.
19. Test behaviour through the real binary and the fake CLIs; extend the
    nearest test. Tests never call a model. Say which checks were live.
20. `scripts/check.sh` must pass. Branch `oms/<topic>`, PR to the default
    branch (`main`). Do not commit directly to it.
    Commits are `<type>: <description>`.

Where things are: [architecture](docs/architecture.md); it is long, read the section you need. How to add a provider:
[development](docs/development.md).
