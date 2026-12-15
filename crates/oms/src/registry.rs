//! Read-only root navigation over embedded command descriptions.
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const USAGE: &[u8] = br#"Usage: oms <tool> [args...]
       oms                         # select a native session (interactive TTY)
       oms panel --layout split    # tmux Board and Room
       oms list [--all]
       oms help
       oms --version

Dispatch to an oh-my-setting harness tool by name. `list` prints daily work,
collaboration, delivery and maintenance entrypoints; `list --all` also reveals
optional workflows and lower-level tools. The command-routing reference selects
intent variants behind those entries. docs/COMPONENTS.md
describes the existing subsystems and docs/OMS-RUNTIME.md explains the typed
runtime projection.

An interactive session uses its native tools and permissions. Collaboration
and managed workflows are optional.
"#;

const FRONTDOOR: &str = "# Daily work\npanel\ninbox\njournal\n# Collaboration and delivery\nconsult\npeer-delegate\npeer-review\nland\n# Setup and maintenance\ninit\nstatus\ndoctor\nupdate\nuninstall";

const DESCRIPTIONS: &[(&str, &str)] = &[
    (
        "advise",
        "Ask for a second opinion with recent failure evidence and optional session context.",
    ),
    (
        "agent-call",
        "Call one local agent CLI for a read-only independent pass.",
    ),
    (
        "agent-events",
        "Append, follow, validate, and project the normalized agent lifecycle stream.",
    ),
    (
        "agent-memory",
        "Maintain harness-owned memory shared by Codex, Claude Code, and Antigravity.",
    ),
    (
        "agent-plan",
        "Manage optional task dependencies, claims and review state.",
    ),
    (
        "agent-supervisor",
        "Queue and supervise bounded attempts without landing, committing, or pushing.",
    ),
    ("agent-task", "Keep the current resume note."),
    (
        "approval-inbox",
        "Request, decide, and consume durable approvals with compare-and-set fencing.",
    ),
    ("artifact-index", "Inspect the harness artifact index."),
    ("auto-update", "Check for or apply oh-my-setting updates."),
    ("autopilot", "Run a bounded, explicitly approved goal."),
    (
        "candidate",
        "Keep results from different tools and runs attached to one candidate id in .oms/candidates.jsonl.",
    ),
    ("change-guard", "Advisory guard for live agent edits."),
    (
        "checkpoint",
        "Save reversible snapshots of tracked Git state.",
    ),
    ("ci-status", "Check CI evidence for a branch or commit."),
    (
        "cite",
        "Per-repo literature notes and identifier checks: add/list/verify/export over .oms/literature.jsonl.",
    ),
    ("cleanup", "Clean safe oh-my-setting install leftovers."),
    (
        "connect-services",
        "Connect account-backed services used by the harness without ever reading or persisting their credentials.",
    ),
    (
        "consult",
        "Ask a peer, continue a conversation or collect an asynchronous result.",
    ),
    (
        "doctor",
        "Verify managed install identity, tools, skills, and manifest synchronization.",
    ),
    (
        "draft-pr",
        "Publish one verified clean HEAD as a create-only GitHub branch and Draft PR.",
    ),
    (
        "external",
        "Record provenance and disclosure settings for external tools and data.",
    ),
    ("fail-ledger", "Cross-session, cross-agent failure memory."),
    (
        "gc",
        "Retention sweep for repo-local .oms state (--dry-run by default).",
    ),
    (
        "github",
        "Same-repository GitHub issue and PR references: offline status and cache freshness, explicit validated refresh, merged-PR adoption by previewed selection, and one idempotent evidence comment.",
    ),
    (
        "goal-drive",
        "Run an approved plan within its acceptance checks and budget.",
    ),
    (
        "graph",
        "Query code structure or validate and run an explicit workflow.",
    ),
    (
        "harness",
        "Optional experimental bridge to run Codex models in Pi or Claude Code, or launch native Codex.",
    ),
    (
        "hud",
        "Render the compact OMS status strip for terminals, tmux, and provider statuslines.",
    ),
    (
        "inbox",
        "Prioritized attention view derived entirely from `oms state`.",
    ),
    ("init", "Initialize project state."),
    (
        "input",
        "Capture attachments and prepare inputs for explicit room delivery.",
    ),
    (
        "install-profile",
        "Inspect or provision tools required by a capability profile.",
    ),
    (
        "intake",
        "Receive external tracker webhooks into an OMS Room and send outbound-scanned replies with retry-safe receipts.",
    ),
    (
        "intent",
        "Vague goal -> reviewed intent spec -> PROJECT.md.",
    ),
    (
        "journal",
        "Read, inspect, rebuild, configure, or sync the local Work Journal.",
    ),
    (
        "land",
        "Gate a committed worktree and open its pull request (merge on request) as one detached job.",
    ),
    (
        "lease",
        "Advisory file leases: parallel sessions in one repository declare, with a time limit, which paths they intend to edit, so others see it before they collide.",
    ),
    (
        "models",
        "Inspect cached models or diagnose provider availability.",
    ),
    (
        "output-digest",
        "Run a command and print a bounded digest of its output instead of the whole log.",
    ),
    (
        "panel",
        "Open a native session or connect to a shared Board.",
    ),
    ("patch-admit", "Admission gate for delegated patches."),
    (
        "patch-land",
        "Land a delegated patch onto the main tree, safely.",
    ),
    (
        "peer-ask",
        "Ask the same question to a provider council, then persist each answer as an artifact.",
    ),
    (
        "peer-delegate",
        "Delegate a write task to another agent CLI.",
    ),
    (
        "peer-review",
        "Review an existing diff with an independent provider council.",
    ),
    ("plan-from-spec", "PROJECT.md -> proposed plan tasks."),
    (
        "plan-run",
        "Execute exactly one pre-authorized agent-plan task.",
    ),
    (
        "project",
        "Apply or remove managed templates, check project files or manage local Git exclusions.",
    ),
    (
        "provider-permissions",
        "Check, and optionally grant, the standing permissions a provider CLI needs to work headlessly for this harness.",
    ),
    (
        "recipe",
        "Explicit local recipes, workspace actions, extension packs and requests.",
    ),
    (
        "report",
        "Preview a privacy-checked OMS bug report or feature request before publication.",
    ),
    (
        "room",
        "Shared work rooms and addressed messages on the existing OMS thread log.",
    ),
    (
        "run",
        "Track runs, ledgers, queues, study boards, manifests, reports and job diagnostics.",
    ),
    (
        "runtime",
        "Typed projections and optional execution services over the existing OMS plane.",
    ),
    (
        "scratch-worktree",
        "Create, inspect or retire isolated Git worktrees.",
    ),
    (
        "session",
        "Search local sessions, fork conversations and code, or restore them.",
    ),
    (
        "session-handoff",
        "Prepare a portable handoff from a local session transcript.",
    ),
    (
        "skill-forge",
        "Manage project skills and diagnose installed skills.",
    ),
    (
        "slurm",
        "Lint a job script or submit it once per request key.",
    ),
    ("snapshot", "Refresh private machine context."),
    (
        "state",
        "Inspect project state, verify consistency or open the dashboard.",
    ),
    ("status", "Inspect installation, task and update state."),
    (
        "sync-shared",
        "Fetch and fast-forward the shared checkout only between canonical snapshots.",
    ),
    (
        "thread",
        "Shared conversations and live delivery use one append-only thread log.",
    ),
    ("tick", "Unattended maintenance tick for registered repos."),
    (
        "uninstall",
        "Remove oh-my-setting managed links/copies (and restore backups when available).",
    ),
    (
        "update",
        "Check, update, or roll back the managed installation.",
    ),
];

// The first column is the CLI spelling. The second is the existing service
// identifier used by receipts and in-process callers.
const GROUPED: &[(&str, &str)] = &[
    ("models doctor", "model-doctor"),
    ("project apply", "apply-project-template"),
    ("project doctor", "project-doctor"),
    ("project private", "project-private"),
    ("project remove", "remove-project-template"),
    ("run board", "experiment-board"),
    ("run digest", "job-digest"),
    ("run ledger", "run-ledger"),
    ("run manifest", "data-manifest"),
    ("run queue", "tsp-queue"),
    ("run reconcile", "run-reconcile"),
    ("run report", "artifact-view"),
    ("skill-forge doctor", "skill-doctor"),
    ("slurm lint", "slurm-lint"),
    ("slurm submit", "slurm-submit"),
    ("state dashboard", "dashboard"),
    ("state verify", "state-verify"),
];

pub(super) fn is_public(tool: &std::ffi::OsStr) -> bool {
    DESCRIPTIONS.iter().any(|(name, _)| tool == *name)
}

pub(super) fn spelling(service: &str) -> &str {
    GROUPED
        .iter()
        .find(|(_, id)| *id == service)
        .map_or(service, |(name, _)| name)
}

pub(super) fn resolve(args: &[OsString]) -> Option<(&str, &[OsString])> {
    let (raw, tail) = args.split_first()?;
    let tool = raw.to_str()?;
    if spelling(tool) != tool {
        return None;
    }
    if let Some((action, rest)) = tail.split_first()
        && let Some((_, id)) = GROUPED.iter().find(|(name, _)| {
            name.split_once(' ')
                .is_some_and(|(prefix, child)| tool == prefix && action == child)
        })
    {
        return Some((id, rest));
    }
    Some((tool, tail))
}

pub(super) fn owns(args: &[OsString]) -> bool {
    args.first().is_some_and(|arg| {
        matches!(
            arg.as_bytes(),
            b"help" | b"list" | b"-h" | b"--help" | b"--version"
        ) || (matches!(arg.as_bytes(), b"project" | b"slurm")
            && args.get(1).is_none_or(|v| v == "-h" || v == "--help"))
    })
}

pub(super) fn run(args: &[OsString], _source: &Path) -> (i32, Vec<u8>, Vec<u8>) {
    let mut out = Vec::new();
    let err = Vec::new();
    let selected = match args.first().map(|arg| arg.as_bytes()) {
        Some(b"-h" | b"--help") => return (0, USAGE.to_vec(), err),
        Some(b"--version") if args.len() == 1 => {
            return (
                0,
                format!("{}\n", oms_runtime::CORE_VERSION).into_bytes(),
                err,
            );
        }
        Some(b"--version") => {
            return (
                2,
                out,
                b"error: oms --version takes no arguments\n".to_vec(),
            );
        }
        Some(b"project" | b"slurm") => {
            let root = args[0].to_string_lossy();
            for (name, _) in GROUPED {
                if name
                    .split_once(' ')
                    .is_some_and(|(prefix, _)| prefix == root)
                {
                    out.extend_from_slice(format!("oms {name} --help\n").as_bytes());
                }
            }
            return (0, out, err);
        }
        Some(b"help") => {
            out.extend_from_slice(USAGE);
            out.push(b'\n');
            FRONTDOOR
        }
        Some(b"list") => match args.get(1).map(|arg| arg.as_bytes()) {
            None | Some(b"") => FRONTDOOR,
            Some(b"--all") => {
                for (name, description) in DESCRIPTIONS {
                    out.extend_from_slice(format!("{name:<26} {description}\n").as_bytes());
                }
                return (0, out, err);
            }
            _ => return (2, out, b"error: oms list accepts --all\n".to_vec()),
        },
        _ => {
            return (
                2,
                out,
                b"error: invalid root navigation invocation\n".to_vec(),
            );
        }
    };
    for name in selected.lines() {
        if let Some(title) = name.strip_prefix("# ") {
            out.extend_from_slice(title.as_bytes());
            out.extend_from_slice(b":\n");
            continue;
        }
        let description = DESCRIPTIONS
            .iter()
            .find(|(tool, _)| *tool == name)
            .expect("every listed tool has an embedded description")
            .1;
        out.extend_from_slice(format!("{name:<26} {description}").as_bytes());
        out.push(b'\n');
    }
    (0, out, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_registry_covers_public_and_frontdoor_without_scripts() {
        let names: Vec<_> = DESCRIPTIONS.iter().map(|row| row.0).collect();
        assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
        for name in &names {
            if !matches!(*name, "slurm" | "project") {
                assert!(
                    super::super::owns_invocation(&[name.into(), "--unknown".into()]),
                    "{name}"
                );
            }
        }
        for (command, id) in GROUPED {
            let argv: Vec<OsString> = command.split_whitespace().map(Into::into).collect();
            assert!(is_public(&argv[0]));
            assert!(super::super::owns_invocation(&argv), "{command}");
            assert_eq!(resolve(&argv).unwrap().0, *id);
            assert!(super::super::owns_service(id, &["--unknown".into()]));
            assert!(!super::super::owns_invocation(&[id.into()]));
        }
        for retired in [
            "run-claims",
            "run-checkpoints",
            "run-capsule",
            "oms-mcp-server",
            "agent-role",
            "deps",
            "import-agent-result",
            "agent-ml-context",
            "detect-project-style",
            "generate-slurm-reference",
        ] {
            assert!(!super::super::owns_invocation(&[retired.into()]));
        }
        for tool in FRONTDOOR.lines().filter(|line| !line.starts_with("# ")) {
            assert!(names.contains(&tool));
        }
        let missing = Path::new("no-scripts-here");
        let (code, all, err) = run(&["list".into(), "--all".into()], missing);
        assert_eq!(code, 0);
        assert!(err.is_empty());
        let rendered = std::str::from_utf8(&all).unwrap();
        assert_eq!(rendered.lines().count(), names.len());
        for (line, name) in rendered.lines().zip(&names) {
            assert!(line.starts_with(&format!("{name:<26} ")));
            assert!(line.len() > 27);
        }
        let (code, front, _) = run(&["list".into()], missing);
        assert_eq!(code, 0);
        assert!(front.starts_with(b"Daily work:\n"));
        let front = std::str::from_utf8(&front).unwrap();
        assert_eq!(
            front.lines().filter(|line| !line.ends_with(':')).count(),
            12
        );
        for advanced in [
            "agent-plan",
            "autopilot",
            "harness",
            "state",
            "hud",
            "runtime",
            "tick",
            "patch-land",
            "lease",
            "intake",
        ] {
            assert!(is_public(std::ffi::OsStr::new(advanced)));
            assert!(
                !front
                    .lines()
                    .any(|line| line.starts_with(&format!("{advanced:<26} ")))
            );
        }
        assert!(!is_public(std::ffi::OsStr::new("linear")));
        let (code, help, _) = run(&["help".into()], missing);
        assert_eq!(code, 0);
        assert!(help.ends_with(front.as_bytes()));
        assert_eq!(run(&["list".into(), "bad".into()], missing).0, 2);
    }
}
