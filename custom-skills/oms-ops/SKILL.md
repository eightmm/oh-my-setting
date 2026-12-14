---
name: oms-ops
description: >
  Inspect, update or repair an OMS installation and its managed links.
  Repository task state belongs to oms-agent-harness.
---

# oh-my-setting Operations

Run OMS locally. Keep installation data out of external connectors.

1. Orient with `oms status` and use the canonical
   receipt owner it reports.
2. Use `oms update` for updates, `oms doctor` for install health, and
   `oms skill-forge doctor` for duplicate/missing skill entries. The standard doctor
   automatically reports model/CLI capability drift when a provider is present;
   use `--strict-diversity` or `--live-models` only when the task needs those
   checks to become a blocking gate. `--no-model-doctor` is a recovery-only
   escape hatch, not a normal operating mode.
   Before running `install.sh` or `oms update`, `install.sh --plan` /
   `oms update --plan` print what would change and write nothing (steps with no
   write-free preview are listed as `not-previewed`, not guessed).
   For CI, `oms ci-status triage [--sha C]` explains a red run read-only (failing
   jobs, log tail, whether the base is red too); `oms ci-status protection`
   reports whether CI job `gate` is a required check: exit 2 means unknown, never
   a pass, and a workflow file alone is not protection.
3. For legacy links, run `oms cleanup --dry-run`, inspect its exact scope, then
   use `--apply` when cleanup is authorized. Never delete unrelated plugins,
   caches, regular files, or directories.
4. After update, repair, cleanup, or snapshot regeneration, run `oms doctor` and
   report remaining warnings.

Machine and Slurm snapshot generators support `--dry-run` and `--check`; their
output is private local state. A stale UI skill list may require a new agent
session after the installed files are already correct.

Report the commands run, version/owner, and doctor result. Use compact prose;
do not force an implementation-style report for a status question.
