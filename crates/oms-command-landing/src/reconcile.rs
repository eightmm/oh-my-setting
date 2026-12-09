//! `land reconcile`: observation-only recovery for a pull-request landing whose
//! exact reviewed head was merged after the delivery ancestor guard stopped a
//! rerun. It reads the saved receipt, GitHub, the live target and CI; it never
//! writes receipts, refs, status, installs, claims, pushes or merges.
//! [`observe_delivery`] exposes the same observation as a typed result for an
//! owner that froze the PR identity before any land dispatch; it also reads
//! that owner's saved DL-00 draft intent, bound before any GitHub call.
use crate::{
    Context, Output, Result, V, ci, cli::Options, delivery, git::Git, hex, obj, require, string,
};
use std::{path::Path, sync::atomic::AtomicBool, time::Duration};

pub(super) fn matches_request(head: &str, stamp: &str) -> bool {
    stamp
        .strip_prefix(head)
        .and_then(|s| s.strip_prefix('-'))
        .is_some_and(|s| hex(s, 24))
}

pub(super) fn read_private(root: &oms_safe_fs::Root, name: &str) -> Option<Vec<u8>> {
    root.read_no_follow(
        Path::new(name),
        oms_safe_fs::ByteReadOptions {
            max_bytes: 64 * 1024,
            missing_ok: false,
        },
    )
    .ok()
}

pub(super) fn matches_checkout(row: &V, head: &str, stamp: &str, repo_digest: &str) -> bool {
    row.get("schema") == &1usize.into()
        && row.get("sha").text() == Some(head)
        && row.get("request").text() == Some(stamp)
        && row.get("repo").text() == Some(repo_digest)
}

pub(super) fn successor_request(row: &V) -> Option<&str> {
    let successor = row.get("successor_request").text()?;
    let update = row.get("superseding_update");
    let commit = update.get("commit").text()?;
    let parents = update.get("parents").array();
    (row.get("state").text() == Some("superseded")
        && (hex(commit, 40) || hex(commit, 64))
        && row.get("sha").text() != Some(commit)
        && matches_request(commit, successor)
        && update.get("predecessor_request") == row.get("request")
        && matches!(parents, [head, tip] if head == row.get("sha")
            && tip.text().is_some_and(|tip| hex(tip, commit.len()))))
    .then_some(successor)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RequestShape {
    Unflagged,
    Pinned(String),
}

impl RequestShape {
    fn parts<'a>(
        &'a self,
        destination: &'a str,
        remote: &'a str,
        target: &'a str,
        gate: &'a str,
        head_branch: &'a str,
    ) -> Vec<&'a str> {
        delivery::pr_request_parts(
            destination,
            remote,
            target,
            gate,
            head_branch,
            match self {
                Self::Unflagged => None,
                Self::Pinned(number) => Some(number.as_str()),
            },
        )
    }
}

fn canonical_pr_number(value: &V) -> Option<String> {
    if !value.integer(true) {
        return None;
    }
    let number = value.py();
    number
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == number)
        .then_some(number)
}

#[allow(clippy::too_many_arguments)]
fn verified_request_shape(
    row: &V,
    unrecorded_pr: Option<String>,
    head: &str,
    stamp: &str,
    destination: &str,
    remote: &str,
    target: &str,
    gate: &str,
    head_branch: &str,
) -> Result<Option<RequestShape>> {
    let unflagged = RequestShape::Unflagged.parts(destination, remote, target, gate, head_branch);
    if delivery::request_stamp(head, &unflagged)? == stamp {
        return Ok(Some(RequestShape::Unflagged));
    }
    if let Some(number) = canonical_pr_number(row.get("pr_number")).or(unrecorded_pr) {
        let shape = RequestShape::Pinned(number);
        let pinned = shape.parts(destination, remote, target, gate, head_branch);
        if delivery::request_stamp(head, &pinned)? == stamp {
            return Ok(Some(shape));
        }
    }
    Ok(None)
}

fn verified_successor_request<'a>(
    row: &'a V,
    shape: &RequestShape,
    destination: &str,
    remote: &str,
    target: &str,
    gate: &str,
    head_branch: &str,
) -> Result<Option<&'a str>> {
    let Some(successor) = successor_request(row) else {
        return Ok(None);
    };
    let commit = string(row.get("superseding_update"), "commit");
    let parts = shape.parts(destination, remote, target, gate, head_branch);
    let expected = delivery::request_stamp(&commit, &parts)?;
    Ok((successor == expected).then_some(successor))
}

const ALLOWED: [&str; 6] = [
    "repo",
    "remote",
    "target",
    "reviewed-head",
    "request",
    "json",
];

/// Frozen delivery identity: the land request and the exact PR it pins.
pub struct DeliveryRequest<'a> {
    pub repo: &'a Path,
    /// GitHub `owner/name` frozen with the publication destination.
    pub repository: &'a str,
    pub remote: &'a str,
    pub target: &'a str,
    pub head_branch: &'a str,
    pub reviewed_head: &'a str,
    pub pr_number: u64,
    /// Immutable digest of the completed DL-00 draft intent for
    /// `(head_branch, reviewed_head)`; it also freezes the reviewed tree and base.
    pub publication_intent_sha256: &'a str,
    /// Land request stamp of a recorded dispatch; `None` before any dispatch.
    pub request: Option<&'a str>,
}

/// Read-only delivery classification. Only `MergedVerified` proves a merge;
/// `OpenAtReviewedHead` proves full PR CI on the frozen open PR, not merge
/// authority. Cancellation is returned as an error, never as a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryObservation {
    OpenAtReviewedHead {
        run_id: String,
        attempt: String,
    },
    MergedVerified {
        request: String,
        merge_commit: String,
        reviewed_tree: String,
        target_tip: String,
        run_id: String,
        attempt: String,
    },
    Pending {
        reason: &'static str,
    },
    Unknown {
        reason: &'static str,
    },
    IdentityChanged {
        reason: &'static str,
    },
}

impl DeliveryObservation {
    /// `unknown`: not readable or provable; `identity-changed`: read, and a
    /// frozen field differs; `pending`: only waiting can resolve it.
    fn refused(reason: &'static str) -> Self {
        match reason {
            "pr-ci-pending" | "merge-dispatched" => Self::Pending { reason },
            "destination-ambiguous"
            | "destination-changed"
            | "destination-invalid"
            | "destination-not-github"
            | "receipt-identity-mismatch"
            | "receipt-head-branch-invalid"
            | "request-identity-mismatch"
            | "receipt-successor-invalid"
            | "frozen-identity-mismatch"
            | "pr-identity-mismatch"
            | "pr-foreign-repository"
            | "pr-head-moved"
            | "pr-ref-mismatch"
            | "merge-not-on-target"
            | "remote-head-moved"
            | "local-head-moved"
            | "local-tree-changed"
            | "intent-mismatch"
            | "reviewed-tree-mismatch"
            | "base-not-ancestor"
            | "target-updated" => Self::IdentityChanged { reason },
            _ => Self::Unknown { reason },
        }
    }
}

struct Frozen<'a> {
    repository: &'a str,
    head_branch: &'a str,
    pr_number: u64,
    intent_sha256: &'a str,
}

struct Refusal {
    verdict: &'static str,
    reason: &'static str,
    /// Typed result where it differs from `DeliveryObservation::refused(reason)`.
    typed: Option<DeliveryObservation>,
}
macro_rules! need {
    ($cond:expr, $verdict:expr, $reason:expr) => {
        if !$cond {
            return Ok(Err(Refusal {
                verdict: $verdict,
                reason: $reason,
                typed: None,
            }));
        }
    };
}
/// A child that exited 130 was cancelled, even before the flag is observed.
fn cancelled<E: 'static>(error: &E) -> bool {
    (error as &dyn std::any::Any)
        .downcast_ref::<crate::Error>()
        .is_some_and(|e| e.code == 130)
}
/// Exit code of a Git probe; cancellation stays an error, other failures are `None`.
fn probe(
    git: &Git<'_>,
    args: &[&str],
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<Option<i32>> {
    let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
    let code = match git.output(&args, None, environment) {
        Ok(out) => Some(out.code),
        Err(e) if e.code == 130 => return Err(e),
        Err(_) => None,
    };
    crate::check(git.interrupted)?;
    if code == Some(130) {
        return Err(crate::Error::new(130, "Git interrupted"));
    }
    Ok(code)
}
macro_rules! tri {
    ($c:expr, $e:expr, $verdict:expr, $reason:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => {
                if cancelled(&e) {
                    return Err(crate::Error::new(130, "interrupted"));
                }
                crate::check($c.interrupted)?;
                return Ok(Err(Refusal {
                    verdict: $verdict,
                    reason: $reason,
                    typed: None,
                }));
            }
        }
    };
}
fn typed(observation: DeliveryObservation) -> Result<std::result::Result<V, Refusal>> {
    Ok(Err(Refusal {
        verdict: "refused",
        reason: "typed-only",
        typed: Some(observation),
    }))
}

pub(crate) fn execute(c: &Context<'_>, o: &Options) -> Result<Output> {
    require(
        o.words.len() == 1 && o.values.keys().all(|k| ALLOWED.contains(&k.as_str())),
        "land reconcile accepts only --repo, --remote, --target, --reviewed-head, --request and --json",
    )?;
    let head = o.get("reviewed-head");
    require(
        hex(head, 40) || hex(head, 64),
        "--reviewed-head must be a full lowercase commit id",
    )?;
    require(
        !o.has("request") || matches_request(head, o.get("request")),
        "--request must be <reviewed-head>-<24 hex>",
    )?;
    let remote = o.value("remote", "origin");
    require(
        !remote.is_empty()
            && !remote.starts_with('-')
            && remote
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid remote name",
    )?;
    let repo = c.repo(o)?;
    let git = Git::new(&repo, c.interrupted);
    let target = o.value("target", "main");
    require(target.len() <= 255, "target branch name is too long")?;
    git.run(&["check-ref-format", &format!("refs/heads/{target}")])?;
    let request = o.has("request").then(|| o.get("request"));
    let observed = observe(c, &git, &repo, head, remote, target, request, None)?;
    // A cancelled read must exit 130, never as a refusal.
    crate::check(c.interrupted)?;
    let (mut row, code) = match observed {
        Ok(row) => {
            let code = i32::from(row.get("verdict").text() == Some("superseded"));
            (row, code)
        }
        Err(r) => (
            obj([
                ("verdict", r.verdict.into()),
                ("reason", r.reason.into()),
                ("reviewed_head", head.into()),
            ]),
            1,
        ),
    };
    row.set("schema", 1usize);
    row.set("kind", "oms-land-reconcile-v1");
    row.set("writes", "none");
    let mut out = if o.has("json") {
        Output::json(&row)?
    } else {
        let mut text = format!(
            "land reconcile: {} ({})\n  reviewed head: {head}\n",
            string(&row, "verdict"),
            string(&row, "reason")
        );
        if let Some(successor) = row.get("successor_request").text() {
            text.push_str(&format!("  successor request: {successor}\n"));
        }
        Output::text(text)
    };
    out.code = code;
    Ok(out)
}

/// Observe the frozen delivery without writing receipts, refs, GitHub state or
/// installs. Errors are cancellation (130) or an invalid frozen request (2).
pub fn observe_delivery(
    input: &DeliveryRequest<'_>,
    services: &dyn crate::Services,
    interrupted: &AtomicBool,
) -> Result<DeliveryObservation> {
    crate::check(interrupted)?;
    let _groups = crate::storage::with_group_resolver(
        services
            .plan()
            .and_then(|plan| plan.group_membership_resolver()),
    );
    let (head, remote, target, branch) = (
        input.reviewed_head,
        input.remote,
        input.target,
        input.head_branch,
    );
    require(
        (hex(head, 40) || hex(head, 64))
            && input
                .request
                .is_none_or(|stamp| matches_request(head, stamp))
            && input.pr_number > 0
            && !remote.is_empty()
            && !remote.starts_with('-')
            && remote
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && !target.is_empty()
            && !target.starts_with('-')
            && target.len() <= 255
            && !branch.is_empty()
            && !branch.starts_with('-')
            && branch.len() <= 255
            && branch != target
            && hex(input.publication_intent_sha256, 64),
        "invalid frozen delivery request",
    )?;
    let c = Context {
        cwd: input.repo,
        source: input.repo,
        interrupted,
        services,
        relay_receipt: std::cell::RefCell::new(None),
    };
    require(
        Git::root(input.repo, interrupted)? == input.repo,
        "delivery repository root changed",
    )?;
    let git = Git::new(input.repo, interrupted);
    for name in [target, branch] {
        require(
            probe(
                &git,
                &["check-ref-format", &format!("refs/heads/{name}")],
                &[],
            )? == Some(0),
            "invalid frozen delivery branch",
        )?;
    }
    let frozen = Frozen {
        repository: input.repository,
        head_branch: branch,
        pr_number: input.pr_number,
        intent_sha256: input.publication_intent_sha256,
    };
    let observed = observe(
        &c,
        &git,
        input.repo,
        head,
        remote,
        target,
        input.request,
        Some(&frozen),
    )?;
    // A cancelled read must surface as 130, never as an unknown observation.
    crate::check(interrupted)?;
    Ok(match observed {
        Ok(row) if row.get("verdict").text() == Some("verified") => {
            DeliveryObservation::MergedVerified {
                request: string(&row, "request"),
                merge_commit: string(&row, "merge_commit"),
                reviewed_tree: string(&row, "reviewed_tree"),
                target_tip: string(&row, "target_tip"),
                run_id: row.get("ci").get("run_id").py(),
                attempt: row.get("ci").get("attempt").py(),
            }
        }
        Ok(_) => DeliveryObservation::refused("target-updated"),
        Err(refusal) => refusal
            .typed
            .unwrap_or_else(|| DeliveryObservation::refused(refusal.reason)),
    })
}

/// Bind the frozen publication to local state before any GitHub call: the
/// DL-00 intent digest and its head, tree, base, PR and exact remote URLs;
/// before a dispatch also the checkout, which the land dispatch will publish from.
/// Returns the frozen base, which the intent digest binds.
#[allow(clippy::too_many_arguments)]
fn bind_local(
    git: &Git<'_>,
    head: &str,
    remote: &str,
    destination: &str,
    target: &str,
    repository: &str,
    frozen: &Frozen<'_>,
    pre_dispatch: bool,
) -> Result<std::result::Result<String, DeliveryObservation>> {
    use DeliveryObservation as D;
    let intent = match crate::review::saved_intent(git, frozen.head_branch, head) {
        Ok(intent) => intent,
        Err(e) if e.code == 130 => return Err(e),
        Err(_) => {
            crate::check(git.interrupted)?;
            return Ok(Err(D::Unknown {
                reason: "intent-unreadable",
            }));
        }
    };
    let tree = string(&intent, "tree_sha");
    let base = string(&intent, "base_sha");
    if crate::review::immutable_digest(&intent)? != frozen.intent_sha256
        || string(&intent, "head_sha") != head
        || string(&intent, "branch") != frozen.head_branch
        || string(&intent, "base") != target
        || string(&intent, "remote") != remote
        || !string(&intent, "repo_slug").eq_ignore_ascii_case(repository)
    {
        return Ok(Err(D::refused("intent-mismatch")));
    }
    if string(&intent, "phase") != "complete" {
        return Ok(Err(D::Unknown {
            reason: "intent-not-published",
        }));
    }
    // The PR URL is outside the immutable digest; only its canonical form binds.
    let number = frozen.pr_number;
    if intent.get("pr_number").py() != number.to_string()
        || string(&intent, "pr_url") != format!("https://github.com/{repository}/pull/{number}")
    {
        return Ok(Err(D::refused("intent-mismatch")));
    }
    // Land fetches through the fetch URL and pushes through the push URL.
    let fetch = match git.text(&["remote", "get-url", "--all", remote]) {
        Ok(fetch) => fetch,
        Err(e) if e.code == 130 => return Err(e),
        Err(_) => {
            crate::check(git.interrupted)?;
            return Ok(Err(D::refused("destination-unreadable")));
        }
    };
    if fetch != string(&intent, "fetch_url") || destination != string(&intent, "push_url") {
        return Ok(Err(D::refused("destination-changed")));
    }
    let object = format!("{head}^{{tree}}");
    let args = [
        "--no-replace-objects",
        "rev-parse",
        "--verify",
        "-q",
        &object,
    ];
    let reviewed_tree = match git.text(&args) {
        Ok(tree) => tree,
        Err(e) if e.code == 130 => return Err(e),
        Err(_) => {
            crate::check(git.interrupted)?;
            return Ok(Err(D::Unknown {
                reason: "reviewed-head-not-local",
            }));
        }
    };
    if reviewed_tree != tree {
        return Ok(Err(D::refused("reviewed-tree-mismatch")));
    }
    match ancestor(git, &base, head)? {
        Some(true) if base != head => {}
        Some(_) => return Ok(Err(D::refused("base-not-ancestor"))),
        None => {
            return Ok(Err(D::Unknown {
                reason: "reachability-unreadable",
            }));
        }
    }
    if pre_dispatch && let Some(observation) = local_checkout(git, head)? {
        return Ok(Err(observation));
    }
    Ok(Ok(base))
}

/// The checkout a land dispatch publishes from: HEAD at the reviewed head
/// with no tracked change in the worktree or the index.
fn local_checkout(git: &Git<'_>, head: &str) -> Result<Option<DeliveryObservation>> {
    use DeliveryObservation as D;
    let local = match git.commit("HEAD") {
        Ok(local) => local,
        Err(e) if e.code == 130 => return Err(e),
        Err(_) => {
            crate::check(git.interrupted)?;
            return Ok(Some(D::Unknown {
                reason: "local-head-unreadable",
            }));
        }
    };
    if local != head {
        return Ok(Some(D::refused("local-head-moved")));
    }
    for cached in [false, true] {
        let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--quiet"];
        if cached {
            args.push("--cached");
        }
        args.extend(["HEAD", "--"]);
        match probe(git, &args, &[])? {
            Some(0) => {}
            Some(1) => return Ok(Some(D::refused("local-tree-changed"))),
            _ => {
                return Ok(Some(D::Unknown {
                    reason: "local-tree-unreadable",
                }));
            }
        }
    }
    Ok(None)
}

/// Classify an open PR at the frozen head. No receipt proves a dispatch here,
/// so the remote and local heads and the full PR CI decide.
#[allow(clippy::too_many_arguments)]
fn open_at_head(
    c: &Context<'_>,
    git: &Git<'_>,
    destination: &str,
    repository: &str,
    number: &str,
    head: &str,
    head_branch: &str,
    target: &str,
    rollup: &V,
) -> Result<std::result::Result<V, Refusal>> {
    use DeliveryObservation as D;
    let tip = tri!(
        c,
        crate::review::remote_tip(git, destination, head_branch),
        "unverified",
        "head-branch-unreadable"
    );
    if tip.as_deref() != Some(head) {
        return typed(D::refused("remote-head-moved"));
    }
    if let Some(observation) = local_checkout(git, head)? {
        return typed(observation);
    }
    let ci = tri!(
        c,
        ci::reconciled_pr(c, repository, number, head, head_branch, target, rollup),
        "unverified",
        "pr-ci-unverified"
    );
    typed(match ci {
        ci::ReconciledCi::Full(evidence) => D::OpenAtReviewedHead {
            run_id: evidence.get("run_id").py(),
            attempt: evidence.get("attempt").py(),
        },
        ci::ReconciledCi::NotStarted | ci::ReconciledCi::Pending => D::refused("pr-ci-pending"),
        ci::ReconciledCi::NotFull => D::Unknown {
            reason: "ci-not-full",
        },
        ci::ReconciledCi::Unsuccessful => D::refused("pr-ci-not-successful"),
    })
}

/// Pre-dispatch observation: the frozen PR only, without a land receipt.
#[allow(clippy::too_many_arguments)]
fn observe_without_receipt(
    c: &Context<'_>,
    git: &Git<'_>,
    destination: &str,
    slug: &str,
    repository: &str,
    head: &str,
    target: &str,
    frozen: &Frozen<'_>,
) -> Result<std::result::Result<V, Refusal>> {
    const R: &str = "refused";
    let number = frozen.pr_number.to_string();
    let view = tri!(
        c,
        pr_view(c, &number, slug),
        "unverified",
        "github-unreadable"
    );
    need!(
        view.get("number").py() == number
            && string(&view, "url") == format!("https://github.com/{repository}/pull/{number}"),
        R,
        "pr-identity-mismatch"
    );
    need!(
        view.get("isCrossRepository") == &V::Bool(false),
        R,
        "pr-foreign-repository"
    );
    need!(string(&view, "headRefOid") == head, R, "pr-head-moved");
    need!(
        string(&view, "headRefName") == frozen.head_branch
            && string(&view, "baseRefName") == target,
        R,
        "pr-ref-mismatch"
    );
    match string(&view, "state").as_str() {
        "OPEN" => open_at_head(
            c,
            git,
            destination,
            repository,
            &number,
            head,
            frozen.head_branch,
            target,
            view.get("statusCheckRollup"),
        ),
        // A merge needs the dispatch receipt; GitHub state alone proves nothing.
        "MERGED" => typed(DeliveryObservation::Unknown {
            reason: "merge-not-recorded",
        }),
        _ => typed(DeliveryObservation::refused("pr-not-merged")),
    }
}

/// Physical ancestry, regardless of local replacement refs or grafts;
/// `None` when unreadable.
fn ancestor(git: &Git<'_>, ancestor: &str, descendant: &str) -> Result<Option<bool>> {
    Ok(
        match probe(
            git,
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                ancestor,
                descendant,
            ],
            &[("GIT_GRAFT_FILE".into(), "/dev/null".into())],
        )? {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        },
    )
}

fn pr_view(c: &Context<'_>, number: &str, slug: &str) -> Result<V> {
    ci::gh(
        c,
        &[
            "pr",
            "view",
            number,
            "--repo",
            slug,
            "--json",
            "number,state,url,headRefOid,headRefName,baseRefName,isCrossRepository,mergeCommit,statusCheckRollup",
        ],
        Duration::from_secs(30),
    )
}

#[allow(clippy::too_many_arguments)]
fn observe(
    c: &Context<'_>,
    git: &Git<'_>,
    repo: &Path,
    head: &str,
    remote: &str,
    target: &str,
    request: Option<&str>,
    frozen: Option<&Frozen<'_>>,
) -> Result<std::result::Result<V, Refusal>> {
    const R: &str = "refused";
    const U: &str = "unverified";
    tri!(c, git.transport_safe(), R, "repo-context-unsafe");
    let destination = tri!(
        c,
        git.text(&["remote", "get-url", "--push", "--all", remote]),
        R,
        "destination-unreadable"
    );
    need!(destination.lines().count() == 1, R, "destination-ambiguous");
    let slug = tri!(c, ci::query_repo(&destination), R, "destination-invalid");
    let Some(repository) = slug.strip_prefix("github.com/") else {
        return Ok(Err(Refusal {
            verdict: R,
            reason: "destination-not-github",
            typed: None,
        }));
    };
    let canonical = [
        "https://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
    ]
    .iter()
    .any(|prefix| {
        destination
            .strip_prefix(prefix)
            .is_some_and(|path| path == repository || path.strip_suffix(".git") == Some(repository))
    });
    need!(canonical, R, "destination-not-github");
    let mut frozen_base = None;
    if let Some(frozen) = frozen {
        need!(
            repository.eq_ignore_ascii_case(frozen.repository),
            R,
            "destination-changed"
        );
        match bind_local(
            git,
            head,
            remote,
            &destination,
            target,
            repository,
            frozen,
            request.is_none(),
        )? {
            Ok(base) => frozen_base = Some(base),
            Err(observation) => return typed(observation),
        }
    }
    if let (Some(frozen), None) = (frozen, request) {
        return observe_without_receipt(
            c,
            git,
            &destination,
            &slug,
            repository,
            head,
            target,
            frozen,
        );
    }
    let directory = tri!(c, delivery::state_directory(git), R, "state-unavailable");
    let root = tri!(
        c,
        oms_safe_fs::Root::open_private_workspace(&directory, |_| false),
        R,
        "receipt-store-untrusted"
    );
    let stamp = if let Some(stamp) = request {
        stamp.to_owned()
    } else {
        let mut found = None;
        let entries = tri!(c, std::fs::read_dir(&directory), R, "receipt-missing");
        for (index, entry) in entries.enumerate() {
            crate::check(c.interrupted)?;
            need!(index < 2048, U, "receipt-scan-limit-use-request");
            let entry = tri!(c, entry, U, "receipt-scan-unreadable");
            if let Some(stem) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                && matches_request(head, stem)
            {
                need!(found.is_none(), R, "receipt-ambiguous");
                found = Some(stem.to_owned());
            }
        }
        need!(found.is_some(), R, "receipt-missing");
        found.unwrap()
    };
    let name = format!("{stamp}.json");
    let raw = tri!(
        c,
        read_private(&root, &name).ok_or(()),
        R,
        "receipt-untrusted"
    );
    let row = tri!(c, V::parse(&raw), R, "receipt-invalid");
    let gate = row.get("gate").get("command").text().unwrap_or_default();
    let head_branch = string(&row, "head_branch");
    let superseded = row.get("state").text() == Some("superseded");
    // The target can move while a publish-only writer is observing CI. Its
    // immutable pre-CI checkpoint then remains running with no final outcome.
    // The same PR, recorded push/base, merged tree and full CI proofs below
    // still apply; a gate-only or contradictory terminal receipt cannot qualify.
    let published_running = row.get("state").text() == Some("running")
        && !row.has("finished_at")
        && !row.has("merge")
        && row.get("ci").get("conclusion").text() == Some("pending")
        && row.get("push").get("moved") == &1usize.into();
    // A pinned land records `merge.requested` before `gh pr merge`; a crash
    // can leave only that dispatch record. It is not evidence of a merge.
    let merge_requested = row.get("merge").get("state").text() == Some("requested")
        && row
            .get("merge")
            .get("method")
            .text()
            .is_some_and(|m| !m.is_empty());
    let dispatch_recorded =
        row.get("state").text() == Some("running") && !row.has("finished_at") && merge_requested;
    // A pinned land can finish `failed` after GitHub applied its merge: the
    // response was lost (still `requested`), or the merge was confirmed and
    // the target fetch failed before any update. Only a frozen owner adopts
    // these, and only through the full merged-PR proof below.
    let merge_recorded = row.get("merge").get("state").text() == Some("MERGED")
        && row
            .get("merge")
            .get("commit")
            .text()
            .is_some_and(|c| hex(c, 40) || hex(c, 64))
        && row.get("update").get("reason").text() == Some("not-reached");
    let lost_response = frozen.is_some()
        && row.get("state").text() == Some("failed")
        && row.has("finished_at")
        && (merge_requested || merge_recorded);
    // `--expected-head` skips the push when the remote branch already holds
    // the reviewed head. The base then comes from the successful gate.
    let push_skipped = matches!(row.get("push"), V::Obj(fields) if fields.len() == 1)
        && row.get("push").get("rc").text() == Some("pending")
        && row
            .get("expected_head")
            .text()
            .is_some_and(|expected| expected.eq_ignore_ascii_case(head))
        && row
            .get("gate")
            .get("base")
            .text()
            .is_some_and(|base| hex(base, 40) || hex(base, 64));
    let pushed = row.get("push").get("rc") == &0usize.into()
        && row.get("push").get("head_branch").text() == Some(head_branch.as_str())
        && crate::helpers::recorded_base(&row).ok().flatten().is_some();
    let full_gate = oms_command_plan::floor::split(gate, false)
        .is_ok_and(|words| words == ["bash", "scripts/check.sh", "--parallel"]);
    let identity_intact = matches_checkout(
        &row,
        head,
        &stamp,
        &crate::digest(repo.as_os_str().as_encoded_bytes()),
    ) && string(&row, "remote") == remote
        && string(&row, "target") == target
        && string(&row, "mode") == "pr"
        && !gate.trim().is_empty()
        && gate.len() <= 4096
        && crate::safe(gate.as_bytes()).is_ok();
    let shape_accepted = superseded
        || (row.get("gate").get("rc") == &0usize.into()
            && (published_running
                || dispatch_recorded
                || lost_response
                || matches!(row.get("state").text(), Some("awaiting-merge" | "passed")))
            && (pushed || push_skipped)
            && row.get("gate").get("scope").text()
                == Some(if full_gate { "full" } else { "unknown" }));
    // A recorded `--expected-head` names the reviewed head (land accepts any
    // case). The frozen check below requires it exactly.
    let expected_intact = !row.has("expected_head")
        || row
            .get("expected_head")
            .text()
            .is_some_and(|expected| expected.eq_ignore_ascii_case(head));
    // The CLI refuses an unaccepted shape here. A typed owner first learns
    // whether a frozen field changed, then reports the shape as unknown.
    need!(
        identity_intact && (frozen.is_some() || (shape_accepted && expected_intact)),
        R,
        "receipt-identity-mismatch"
    );
    // Before `land_pr` a real receipt records neither the head branch nor the
    // PR; for a typed owner the request stamp must then bind the frozen ones.
    let unbound = frozen.filter(|_| !shape_accepted);
    let head_branch = match unbound {
        Some(frozen) if !row.has("head_branch") => frozen.head_branch.to_owned(),
        _ => head_branch,
    };
    let unrecorded_pr = unbound
        .filter(|_| !row.has("pr_number"))
        .map(|frozen| frozen.pr_number.to_string());
    need!(
        head_branch.len() <= 255
            && !head_branch.is_empty()
            && probe(
                git,
                &["check-ref-format", &format!("refs/heads/{head_branch}")],
                &[]
            )? == Some(0),
        R,
        "receipt-head-branch-invalid"
    );
    let shape = tri!(
        c,
        verified_request_shape(
            &row,
            unrecorded_pr,
            head,
            &stamp,
            &destination,
            remote,
            target,
            gate,
            &head_branch,
        ),
        R,
        "receipt-identity-mismatch"
    );
    let Some(shape) = shape else {
        return Ok(Err(Refusal {
            verdict: R,
            reason: "request-identity-mismatch",
            typed: None,
        }));
    };
    // Only a request pinned to one existing PR may rely on a dispatch record
    // or a skipped push; unflagged requests keep the recorded-push rule.
    need!(
        superseded
            || matches!(shape, RequestShape::Pinned(_))
            || !(dispatch_recorded || push_skipped || lost_response),
        R,
        "receipt-identity-mismatch"
    );
    if let Some(frozen) = frozen {
        need!(
            head_branch == frozen.head_branch
                && shape == RequestShape::Pinned(frozen.pr_number.to_string())
                && row.get("expected_head").text() == Some(head),
            R,
            "frozen-identity-mismatch"
        );
    }
    if !shape_accepted {
        // Its own land still running before a merge request (for example a
        // crash during CI) differs from a failed or unconfirmed dispatch.
        let undispatched = row.get("state").text() == Some("running")
            && !row.has("finished_at")
            && (!row.has("merge") || row.get("merge").get("state").text() == Some("not-requested"));
        return typed(DeliveryObservation::Unknown {
            reason: if undispatched {
                "merge-not-requested"
            } else {
                "receipt-state-unaccepted"
            },
        });
    }
    if superseded {
        let successor = tri!(
            c,
            verified_successor_request(
                &row,
                &shape,
                &destination,
                remote,
                target,
                gate,
                &head_branch,
            ),
            R,
            "receipt-successor-invalid"
        );
        let Some(successor) = successor else {
            return Ok(Err(Refusal {
                verdict: R,
                reason: "receipt-successor-invalid",
                typed: None,
            }));
        };
        return Ok(Ok(obj([
            ("verdict", "superseded".into()),
            ("reason", "target-updated".into()),
            ("reviewed_head", head.into()),
            ("successor_request", successor.into()),
        ])));
    }
    // The stamp omits the base: a same-stamp receipt recorded from another
    // base is not the frozen dispatch.
    if let Some(base) = frozen_base.as_deref() {
        let recorded: Vec<&str> = [row.get("push").get("base"), row.get("gate").get("base")]
            .into_iter()
            .filter_map(|v| v.text())
            .collect();
        if recorded.is_empty() || recorded.iter().any(|b| *b != base) {
            return typed(DeliveryObservation::Unknown {
                reason: "receipt-base-differs",
            });
        }
    }
    let pr_url = string(&row, "pr_url");
    need!(
        row.get("pr_number").integer(true) && !pr_url.is_empty(),
        R,
        "receipt-pr-missing"
    );
    let number = row.get("pr_number").py();

    need!(
        number.parse::<u64>().is_ok_and(|n| n > 0)
            && pr_url == format!("https://github.com/{repository}/pull/{number}"),
        R,
        "pr-identity-mismatch"
    );
    let view = tri!(c, pr_view(c, &number, &slug), U, "github-unreadable");
    need!(
        view.get("number").py() == number && string(&view, "url") == pr_url,
        R,
        "pr-identity-mismatch"
    );
    need!(
        view.get("isCrossRepository") == &V::Bool(false),
        R,
        "pr-foreign-repository"
    );
    if let Some(frozen) = frozen
        && string(&view, "state") != "MERGED"
    {
        need!(string(&view, "headRefOid") == head, R, "pr-head-moved");
        need!(
            string(&view, "headRefName") == head_branch && string(&view, "baseRefName") == target,
            R,
            "pr-ref-mismatch"
        );
        if string(&view, "state") != "OPEN" {
            return typed(DeliveryObservation::refused("pr-not-merged"));
        }
        // A failed dispatch beside an open PR is not a merge still in flight.
        if lost_response {
            return typed(DeliveryObservation::Unknown {
                reason: "receipt-state-unaccepted",
            });
        }
        let passed = row.get("state").text() == Some("passed");
        // A sibling-busy rerun can finish `awaiting-merge` and keep the request.
        if !passed && (dispatch_recorded || merge_requested) {
            // The dispatch result is unconfirmed; only re-observation resolves it.
            return typed(DeliveryObservation::refused("merge-dispatched"));
        }
        if passed
            || (row.has("merge") && row.get("merge").get("state").text() != Some("not-requested"))
        {
            return typed(DeliveryObservation::Unknown {
                reason: "receipt-contradicts-pr",
            });
        }
        return open_at_head(
            c,
            git,
            &destination,
            repository,
            &number,
            head,
            frozen.head_branch,
            target,
            view.get("statusCheckRollup"),
        );
    }
    need!(string(&view, "state") == "MERGED", R, "pr-not-merged");
    need!(string(&view, "headRefOid") == head, R, "pr-head-moved");
    need!(
        string(&view, "headRefName") == head_branch && string(&view, "baseRefName") == target,
        R,
        "pr-ref-mismatch"
    );
    let merge = view
        .get("mergeCommit")
        .get("oid")
        .text()
        .unwrap_or_default()
        .to_owned();
    need!(
        hex(&merge, 40) || hex(&merge, 64),
        R,
        "merge-commit-missing"
    );
    if lost_response && merge_recorded && row.get("merge").get("commit").text() != Some(&merge) {
        return typed(DeliveryObservation::Unknown {
            reason: "receipt-contradicts-pr",
        });
    }

    let tip = tri!(
        c,
        crate::review::remote_tip(git, &destination, target),
        U,
        "target-unreadable"
    );
    let Some(tip) = tip else {
        return Ok(Err(Refusal {
            verdict: R,
            reason: "target-absent",
            typed: None,
        }));
    };
    let have = |sha: &str| -> Result<bool> {
        let object = format!("{sha}^{{commit}}");
        Ok(probe(
            git,
            &["--no-replace-objects", "cat-file", "-e", &object],
            &[],
        )? == Some(0))
    };
    need!(
        have(&merge)? && have(&tip)? && have(head)?,
        U,
        "objects-not-local"
    );
    if tip != merge {
        let ancestry = ancestor(git, &merge, &tip)?;
        need!(ancestry.is_some(), U, "reachability-unreadable");
        need!(ancestry == Some(true), R, "merge-not-on-target");
    }
    // GitHub's merge pins only the head, so the target can move between the
    // last check and the merge. Only a merge onto the frozen base delivers it.
    if let Some(base) = frozen_base.as_deref() {
        let object = format!("{merge}^1");
        let parent = tri!(
            c,
            git.text(&["--no-replace-objects", "rev-parse", "--verify", &object]),
            U,
            "merge-parent-unreadable"
        );
        if parent != base {
            return typed(DeliveryObservation::Unknown {
                reason: "merged-onto-other-base",
            });
        }
    }
    let tree = |sha: &str| {
        git.text(&[
            "--no-replace-objects",
            "rev-parse",
            "--verify",
            &format!("{sha}^{{tree}}"),
        ])
    };
    let merge_tree = tri!(c, tree(&merge), U, "tree-unreadable");
    let head_tree = tri!(c, tree(head), U, "tree-unreadable");

    need!(merge_tree == head_tree, U, "merged-tree-differs");
    let evidence = tri!(
        c,
        ci::reconciled_pr(
            c,
            repository,
            &number,
            head,
            &head_branch,
            target,
            view.get("statusCheckRollup")
        ),
        U,
        "pr-ci-unverified"
    );
    let evidence = match evidence {
        ci::ReconciledCi::Full(evidence) => evidence,
        // Without a run, a merged PR is not proven delivered.
        ci::ReconciledCi::NotStarted => {
            return Ok(Err(Refusal {
                verdict: U,
                reason: "pr-ci-unverified",
                typed: None,
            }));
        }
        ci::ReconciledCi::Pending => {
            return Ok(Err(Refusal {
                verdict: U,
                reason: "pr-ci-pending",
                typed: None,
            }));
        }
        // Completed and successful, but not full CI: not proof of delivery.
        ci::ReconciledCi::NotFull => {
            return Ok(Err(Refusal {
                verdict: U,
                reason: "pr-ci-unverified",
                typed: Some(DeliveryObservation::Unknown {
                    reason: "merged-ci-unverified",
                }),
            }));
        }
        ci::ReconciledCi::Unsuccessful => {
            return Ok(Err(Refusal {
                verdict: R,
                reason: "pr-ci-not-successful",
                typed: None,
            }));
        }
    };
    Ok(Ok(obj([
        ("verdict", "verified".into()),
        ("reason", "same-tree".into()),
        ("reviewed_head", head.into()),
        ("request", stamp.into()),
        ("repository", repository.into()),
        ("target", target.into()),
        ("reviewed_tree", head_tree.into()),
        (
            "pr",
            obj([
                ("number", row.get("pr_number").clone()),
                ("state", "MERGED".into()),
            ]),
        ),
        ("merge_commit", merge.into()),
        ("target_tip", tip.into()),
        ("tree_equal", true.into()),
        ("local_gate_scope", row.get("gate").get("scope").clone()),
        ("ci", evidence),
    ])))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEST: &str = "https://github.com/owner/repo.git";
    const REMOTE: &str = "origin";
    const TARGET: &str = "main";
    const GATE: &str = "bash scripts/check.sh";
    const BRANCH: &str = "oms/fix/pin";

    fn sha(ch: &str) -> String {
        ch.repeat(40)
    }

    #[test]
    fn canonical_pr_number_accepts_only_positive_canonical_integers() {
        assert_eq!(canonical_pr_number(&7usize.into()), Some("7".into()));
        assert_eq!(canonical_pr_number(&849usize.into()), Some("849".into()));
        assert_eq!(
            canonical_pr_number(&V::Num(u64::MAX.to_string())),
            Some(u64::MAX.to_string())
        );
        for bad in [
            V::Null,
            V::Bool(true),
            V::from("7"),
            V::Num("0".into()),
            V::Num("07".into()),
            V::Num("-7".into()),
            V::Num("7.0".into()),
            V::Num("18446744073709551616".into()),
        ] {
            assert_eq!(canonical_pr_number(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn verified_request_shape_distinguishes_unflagged_and_pinned_stamps() {
        let head = sha("a");
        let unflagged_parts = delivery::pr_request_parts(DEST, REMOTE, TARGET, GATE, BRANCH, None);
        let unflagged_stamp = delivery::request_stamp(&head, &unflagged_parts).unwrap();
        let pinned_parts =
            delivery::pr_request_parts(DEST, REMOTE, TARGET, GATE, BRANCH, Some("849"));
        let pinned_stamp = delivery::request_stamp(&head, &pinned_parts).unwrap();
        assert_ne!(unflagged_stamp, pinned_stamp);

        let no_pr = obj([]);
        assert_eq!(
            verified_request_shape(
                &no_pr,
                None,
                &head,
                &unflagged_stamp,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            Some(RequestShape::Unflagged)
        );
        let with_pr = obj([("pr_number", 849usize.into())]);
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &unflagged_stamp,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            Some(RequestShape::Unflagged)
        );
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &pinned_stamp,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            Some(RequestShape::Pinned("849".into()))
        );

        // Wrong, missing, or malformed pr_number must refuse pinned stamp.
        for bad in [
            obj([]),
            obj([("pr_number", 850usize.into())]),
            obj([("pr_number", "849".into())]),
            obj([("pr_number", 0usize.into())]),
            obj([("pr_number", V::Num("-849".into()))]),
            obj([("pr_number", V::Num("849.0".into()))]),
            obj([("pr_number", true.into())]),
        ] {
            assert_eq!(
                verified_request_shape(
                    &bad,
                    None,
                    &head,
                    &pinned_stamp,
                    DEST,
                    REMOTE,
                    TARGET,
                    GATE,
                    BRANCH
                )
                .unwrap(),
                None,
                "{bad:?}"
            );
        }

        // Mismatched request parts must refuse.
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &pinned_stamp,
                "https://github.com/owner/other.git",
                REMOTE,
                TARGET,
                GATE,
                BRANCH,
            )
            .unwrap(),
            None
        );
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &pinned_stamp,
                DEST,
                "upstream",
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            None
        );
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &pinned_stamp,
                DEST,
                REMOTE,
                "release",
                GATE,
                BRANCH
            )
            .unwrap(),
            None
        );
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &pinned_stamp,
                DEST,
                REMOTE,
                TARGET,
                "true",
                BRANCH
            )
            .unwrap(),
            None
        );
        assert_eq!(
            verified_request_shape(
                &with_pr,
                None,
                &head,
                &pinned_stamp,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                "other-branch"
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn verified_successor_request_enforces_same_variant_and_pin() {
        let head = sha("a");
        let tip = sha("b");
        let commit = sha("c");

        let unflagged_parts = delivery::pr_request_parts(DEST, REMOTE, TARGET, GATE, BRANCH, None);
        let unflagged_pred = delivery::request_stamp(&head, &unflagged_parts).unwrap();
        let unflagged_succ = delivery::request_stamp(&commit, &unflagged_parts).unwrap();

        let pinned_849 =
            delivery::pr_request_parts(DEST, REMOTE, TARGET, GATE, BRANCH, Some("849"));
        let pinned_pred = delivery::request_stamp(&head, &pinned_849).unwrap();
        let pinned_succ = delivery::request_stamp(&commit, &pinned_849).unwrap();

        let pinned_850 =
            delivery::pr_request_parts(DEST, REMOTE, TARGET, GATE, BRANCH, Some("850"));
        let other_pin_succ = delivery::request_stamp(&commit, &pinned_850).unwrap();

        let make_row = |pred: &str, succ: &str, pr: Option<usize>| {
            let mut row = obj([
                ("state", "superseded".into()),
                ("sha", head.clone().into()),
                ("request", pred.into()),
                ("successor_request", succ.into()),
                (
                    "superseding_update",
                    obj([
                        ("commit", commit.clone().into()),
                        (
                            "parents",
                            V::Arr(vec![head.clone().into(), tip.clone().into()]),
                        ),
                        ("predecessor_request", pred.into()),
                    ]),
                ),
            ]);
            if let Some(n) = pr {
                row.set("pr_number", n);
            }
            row
        };

        // Unflagged predecessor accepts only unflagged successor, even when pr_number is recorded.
        let unflagged_ok = make_row(&unflagged_pred, &unflagged_succ, Some(849));
        let shape = verified_request_shape(
            &unflagged_ok,
            None,
            &head,
            &unflagged_pred,
            DEST,
            REMOTE,
            TARGET,
            GATE,
            BRANCH,
        )
        .unwrap()
        .unwrap();
        assert_eq!(shape, RequestShape::Unflagged);
        assert_eq!(
            verified_successor_request(&unflagged_ok, &shape, DEST, REMOTE, TARGET, GATE, BRANCH)
                .unwrap(),
            Some(unflagged_succ.as_str())
        );

        let unflagged_to_pinned = make_row(&unflagged_pred, &pinned_succ, Some(849));
        assert_eq!(
            verified_successor_request(
                &unflagged_to_pinned,
                &shape,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            None
        );

        // Pinned predecessor accepts only same-pin successor.
        let pinned_ok = make_row(&pinned_pred, &pinned_succ, Some(849));
        let pinned_shape = verified_request_shape(
            &pinned_ok,
            None,
            &head,
            &pinned_pred,
            DEST,
            REMOTE,
            TARGET,
            GATE,
            BRANCH,
        )
        .unwrap()
        .unwrap();
        assert_eq!(pinned_shape, RequestShape::Pinned("849".into()));
        assert_eq!(
            verified_successor_request(
                &pinned_ok,
                &pinned_shape,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            Some(pinned_succ.as_str())
        );

        let pinned_to_unflagged = make_row(&pinned_pred, &unflagged_succ, Some(849));
        assert_eq!(
            verified_successor_request(
                &pinned_to_unflagged,
                &pinned_shape,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            None
        );

        let pinned_to_other_pin = make_row(&pinned_pred, &other_pin_succ, Some(849));
        assert_eq!(
            verified_successor_request(
                &pinned_to_other_pin,
                &pinned_shape,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            None
        );

        // Pre-open_pr superseded pinned receipt without pr_number fails request shape check.
        let pinned_no_pr = make_row(&pinned_pred, &pinned_succ, None);
        assert_eq!(
            verified_request_shape(
                &pinned_no_pr,
                None,
                &head,
                &pinned_pred,
                DEST,
                REMOTE,
                TARGET,
                GATE,
                BRANCH
            )
            .unwrap(),
            None
        );
    }
}
