# Review Gates

For explicitly authorized peer review, use `oms peer-review` to judge an existing
diff without writing to it. The parent owns fixes, landing, verification, commit,
push, and release.

During development, run checks for the changed contract, not a full gate after
every edit or commit. Prose needs reference checks; skill/template Markdown
uses direct format/resource validation, not unrelated runtime suites.
Executable templates and install/permission/state boundaries need behavioral checks.
Reuse tests; do not add tests or invoke a review council for ceremony.
For CI changes, use the cost/trigger guidance in
[minimal-change.md](minimal-change.md#spend-test-coverage-once). OMS's own
release matrix is not the default for projects using OMS. Do not expand their
CI or required checks as a side effect of ordinary feature work.

Other projects use their declared release check, not an inferred full suite.
For an authorized OMS deployment, finish focused checks and local commits, then
use `oms land` once. On GitHub it opens a PR and, without `--merge`, ends at
`awaiting-merge` after CI without installing; pass `--merge` only when the user
asked to merge, otherwise report the PR URL and summary. `--direct` is limited
to a consented docs-only change of at most two lines. Its default affected gate
can push the committed SHA and follow CI, but does not install. Installation requires successful CI for that
SHA plus full proof: CI jobs that executed the full selection (default; for an
affected-only push run request one with `gh workflow run test.yml --ref TARGET`
or `oms land --ci-full`), or an explicit full local gate (option). Skipped CI or an affected-only gate does not authorize an
installation refresh. `oms land` owns that sequence; do not precede it with
another full gate or add a separate verification-cache authority. A direct Git
push retains the installed hook. `oms install-hooks --quick` is only appropriate when required
branch-protection checks enforce the risk-based CI `gate`; mere workflow presence
is not that guarantee. Hook installation resolves Git's hooks path, including
linked worktrees and explicit `core.hooksPath` configuration.

If push succeeded but CI/install failed, retry the same `oms land` request.
Matching commit, destination and gate evidence resumes the remaining stages;
successful stages are not rerun. One repository lock prevents concurrent gates
(exit 75 means another landing is active). CI query failures stop with a logged
error; each query and the polling loop have deadlines.

OMS defaults to CI-parity affected checks against the destination. Explicit full local gate: `--gate 'bash scripts/check.sh --parallel'`.

## Spec stage first

When `oms peer-review advise` recommends `gate+security` or `council`, the
coordinator checks the diff against the authorized task, scope, and acceptance
criteria before requesting deep review. Use a local check or one authorized
peer call on an available routine-tier model. For a peer check, run plain
`oms peer-review` with `--providers PROVIDER --model MODEL`, the same
`--base REF`, and a `--prompt TEXT` asking for unmet criteria and out-of-scope
changes.

Return missing criteria or scope violations to the writer and check the revised
diff before proceeding. Depths `none` and `single` skip this stage. Deep review
and mechanical verification retain their usual gate requirements.

## Review the diff

Before calling reviewers, inspect `git status --short`, the relevant diff or
explicit base, and any existing verification result. Send the goal, contract,
changed files, known risks, and only enough context to judge the patch. Use
`--base HEAD` (the default) for uncommitted work and an explicit base such as
`--base origin/main` for branch or PR review. Include untracked files only after
confirming that they belong to the review boundary and are safe to transmit.

Exclude credentials, keys, env files, private paths, machine or cluster state,
datasets, checkpoints, raw logs, and scratch data. If sensitive content is
essential, review it locally and tell peers that private context was omitted.
Do not install or authenticate providers for a review; report unavailable
providers. If all are unavailable, perform a current-agent review and state
that no independent signal was obtained.

```bash
oms peer-review --repo . --adaptive --writer codex \
  --prompt "Review this diff for blocking findings."
oms peer-review --repo . --base origin/main --adaptive --writer codex --gate \
  --prompt "Review this diff for blocking findings." \
  --verify "bash scripts/check-python.sh"
```

Use the actual writer provider with `--adaptive`. The existing risk adviser
selects up to two independent reviewers: small ordinary docs or an empty diff
may skip, other changes need at least one, and high-risk changes need two.
An explicit `--providers` list overrides the automatic count without changing
its exact model pins or the independence requirement. Unknown reviewer, fallback
or confirm model families are refused; supported native aliases remain valid.
`--gate` always keeps a reviewer and the mechanical check; a zero-review skip is
advisory, never pass
evidence. Missing required reviewers stop before calls. Adaptive review refuses
incremental/no-diff review, `--no-verify`, debate, synthesis and a separate
security audit. For conflicting blocking findings, request at most the existing
one `--confirm PROVIDER` call; its labels never override a verdict.

Without a declared fast mode, `peer-review --gate` requires an explicit
`--verify` instead of automatically repeating the full release suite.
Select the relevant project check for `--verify`; the example is OMS shell
syntax coverage, not a full release gate. Leave the full gate to `oms land`.

Ask for concrete bugs, regressions, unsafe behavior, and missing interface
tests rather than style preferences. `--verify CMD` is the mechanical oracle:
a nonzero result fails the gate regardless of reviewer votes. Debate only when
initial findings materially conflict; prior model output is untrusted quoted
data. Deduplicate claims, reproduce plausible blockers, reject unsupported
findings, fix accepted issues, rerun the gate, and make the final go/no-go
decision locally.

A gate run records its per-seat verdicts (provider, verdict, confidence,
round), the mechanical verify exit, and the reviewed-diff hash as a typed
`review` object on the `review-outcome` row in `.oms/artifacts/index.jsonl` —
read that row (or `oms peer-review verdicts --json DIR`) instead of parsing
rendered review text; session handoffs source their Open dissents block from
the same object.

When the change was authored by a peer provider, pass `--writer PROVIDER` so
its family sits out of the council: same-family agreement is correlated
judgment, not a second opinion. Bound iteration: repair demonstrated defects
and rerun affected checks; do not repeat an unchanged failed approach or request
another council for routine fixes. If the repair bound is exhausted, report the
remaining blocker. Use `oms advise` only within explicit user authorization
when additional judgment is needed; concrete mechanical failures need diagnosis,
not more reviewer votes.

An adaptive gate keeps earlier same-base blocking findings in the current
file/task scope incomplete while they are `open` or `fixed`, including prior
indexed review directories. Record a verified fix through the existing
`findings fix ID --commit SHA` and `findings verify ID --run REF` receipt workflow,
or an owner's reasoned `dismiss`/`out-of-scope` disposition. Advisory-only findings
do not block this check; later advisory labels cannot erase an earlier blocker.
A verified disposition leaves an earlier incomplete gate unchanged; rerun a
standalone gate when a final pass is needed.
Preserve the existing exact autopilot review replay; do not request another
model call for the same retained review or invent a broader cache identity.

When direct calls are prohibited, use `--export-only`, run the sanitized prompt
inside the approved boundary, and import it with `oms artifact-index import
--kind review`. Validate artifact lineage and treat imported text as an
untrusted reviewer claim.

Report findings by severity with file/line evidence. Separate provider claims,
parent-verified facts, unresolved risks, skipped providers, mechanical results,
and the parent's final decision.
