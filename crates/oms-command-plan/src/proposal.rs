use crate::engine::{
    assignment, clean_paths, ensure_lineage, lint, new_task, plain, project_snapshot, receipt_id,
    scheduling_metadata, screen, split_list, valid_id, validate_graph,
};
use crate::json::{self, Value, empty, list, number, object, string};
use crate::{Plan, Request, Response, Result, Snapshot, error, require};
use std::collections::BTreeSet;

/// Process-local result of a bounded issue read by the trusted autonomy adapter.
pub struct IssueObservation {
    proposal: String,
    execution: std::path::PathBuf,
    state: std::path::PathBuf,
    observed: std::time::Instant,
    github_id: Value,
    revision: String,
}

fn valid_revision(s: &str) -> bool {
    s.len() == 20
        && s.bytes()
            .zip(b"0000-00-00T00:00:00Z")
            .all(|(actual, expected)| {
                if expected.is_ascii_digit() {
                    actual.is_ascii_digit()
                } else {
                    actual == *expected
                }
            })
        && chrono::DateTime::parse_from_rfc3339(s).is_ok()
}

/// The exact canonical GitHub fields pinned by intent, planning and first admission.
/// Parsing these bytes grants no evidence of a live fetch.
pub fn issue_document(
    raw: &[u8],
    url: &str,
    number: u64,
    require_open: bool,
) -> Result<(Value, String)> {
    let row = json::parse_bounded(raw, 512 * 1024)?;
    let observed_url = row.text("html_url");
    require(
        (!require_open || (row.opt("body").is_some() && row.text("state") == "open"))
            && row.opt("pull_request").is_none()
            && row.get("number").int()? == i128::from(number)
            && u64::try_from(row.get("id").int()?).is_ok_and(|id| id > 0)
            && observed_url.eq_ignore_ascii_case(url)
            && (!require_open
                || observed_url.starts_with("https://github.com/")
                    && observed_url.ends_with(&format!("/issues/{number}")))
            && valid_revision(row.text("updated_at"))
            && !row.text("title").is_empty()
            && row.text("title").chars().count() <= 1024,
        "reviewed GitHub issue closed or identity/revision changed",
    )?;
    let body = if row.get("body") == &Value::Null {
        ""
    } else {
        row.get("body").str()?
    };
    let frozen = object([
        ("id", row.get("id").clone()),
        ("number", row.get("number").clone()),
        ("url", string(url.to_ascii_lowercase())),
        ("updated_at", row.get("updated_at").clone()),
        ("title", row.get("title").clone()),
        ("body", string(body)),
    ]);
    Ok((frozen, observed_url.to_owned()))
}

impl Plan<'_> {
    pub fn observe_issue(
        &self,
        proposal: &[u8],
        fetch: impl FnOnce(&str) -> Result<Vec<u8>>,
    ) -> Result<IssueObservation> {
        self.context.parent()?;
        let p = json::parse_bounded(proposal, 1024 * 1024)?;
        let source = p.get("issue_source");
        self.validate_issue_source(&p, source)?;
        let (slug, n) = p
            .text("issue")
            .split_once('#')
            .ok_or_else(|| error("invalid issue identity"))?;
        let number: u64 = n.parse().map_err(|_| error("invalid issue number"))?;
        let url = format!("https://github.com/{slug}/issues/{number}");
        let raw = fetch(&format!("repos/{slug}/issues/{number}"))?;
        let (frozen, _) = issue_document(&raw, &url, number, true)?;
        require(
            json::hash(&frozen)? == source.text("sha256"),
            "reviewed GitHub issue source changed",
        )?;
        Ok(IssueObservation {
            proposal: json::sha(proposal),
            execution: self.context.execution_repo.clone(),
            state: self.context.state_repo.clone(),
            observed: std::time::Instant::now(),
            github_id: frozen.get("id").clone(),
            revision: frozen.text("updated_at").to_owned(),
        })
    }

    pub fn with_candidate_review_requirement(
        mut self,
        requirement: Option<crate::candidate_review::CandidateReviewRequirement>,
    ) -> Self {
        self.candidate_review_requirement = requirement;
        self
    }

    /// Typed mixed-execution admission from the exact frozen autopilot owner.
    /// A stamped proposal is refused without it, and the reverse.
    pub fn with_mixed_admission(mut self, admission: Option<Value>) -> Self {
        self.mixed_admission = admission;
        self
    }

    pub fn with_issue_observation(mut self, proof: Option<IssueObservation>) -> Self {
        self.observed_issue = proof;
        self
    }

    fn validate_issue_source(&self, proposal: &Value, source: &Value) -> Result<()> {
        json::keys(source, &["issue", "sha256"], &["with_requirements"])?;
        let issues = crate::engine::Issues::load(self);
        require(
            self.context.canonical()
                && source
                    .opt("with_requirements")
                    .is_none_or(|v| v == &Value::Bool(true))
                && (self.source.repo() == self.store.repo()
                    || self.git().namespace_path()? == self.state_git().namespace_path()?)
                && proposal.get("schema").is_int(2)
                && proposal.text("issue") == source.text("issue")
                && json::hex(source.text("sha256"), 64)
                && issues.required()?
                && issues.canonical(self, source.text("issue"))? == source.text("issue"),
            "invalid reviewed Project issue or repository binding",
        )
    }

    pub(crate) fn proposal(&self, req: &Request, s: &mut Snapshot) -> Result<Response> {
        let path = req
            .path("proposal")
            .ok_or_else(|| error("apply-proposal requires --proposal"))?;
        let absolute = crate::cli::physical_leaf(&self.context.cwd, path.as_os_str());
        let root = crate::storage::Store::open(
            absolute
                .parent()
                .ok_or_else(|| error("proposal parent unavailable"))?,
        )?
        .with_group_resolver(self.services.group_membership_resolver());
        let raw = root.read(
            absolute
                .file_name()
                .ok_or_else(|| error("proposal file name unavailable"))?,
            1024 * 1024,
        )?;
        screen(&raw)?;
        require(
            json::hex(req.value("expected-proposal-sha256")?, 64)
                && json::sha(&raw) == req.value("expected-proposal-sha256")?,
            "proposal bytes changed after review",
        )?;
        let p = json::parse_legacy(&raw, 1024 * 1024)?;
        if p.opt("discussion").is_some()
            || p.opt("council").is_some()
            || p.opt("issue_source").is_some()
            || p.get("schema").is_int(2)
        {
            // Typed native lineage has one unambiguous interpretation at both
            // entry points; retain legacy parsing only for legacy proposals.
            json::parse_bounded(&raw, 1024 * 1024)?;
        }
        json::keys(
            &p,
            &[
                "schema",
                "kind",
                "spec_sha256",
                "plan_sha256",
                "base_sha",
                "id_prefix",
                "allowed_envelope",
                "acceptance_files",
                "tasks",
            ],
            &[
                "issue",
                "discussion",
                "issue_source",
                "council",
                "mixed_execution",
            ],
        )?;
        require(
            p.get("schema").is_int(if p.opt("issue_source").is_some() {
                2
            } else {
                1
            }) && p.text("kind") == "agent-plan-proposal",
            "proposal has an unsupported schema/kind",
        )?;
        crate::discussion::validate_proposal(&self.store, &p)?;
        let spec = json::digest(p.get("spec_sha256"))?;
        require(
            crate::repository::commit(p.text("base_sha")),
            "proposal base_sha is invalid",
        )?;
        require(
            p.text("plan_sha256") == req.value("expected-plan-sha256")?,
            "proposal plan digest does not match apply CAS",
        )?;
        let strict = p.opt("issue_source");
        if let Some(source) = strict {
            self.validate_issue_source(&p, source)?;
        }
        let proposal_sha = req.value("expected-proposal-sha256")?;
        let mixed = mixed_tasks(self, &p, proposal_sha)?;
        let prefix = p.get("id_prefix").str()?;
        require(
            prefix.is_empty() || valid_id(prefix),
            "proposal id prefix is invalid",
        )?;
        let envelope = clean_paths(&split_list(req.value("allowed-envelope")?))?;
        require(!envelope.is_empty(), "allowed envelope is empty")?;
        let mut reviewed = clean_paths(
            &p.get("allowed_envelope")
                .strings()?
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        )?;
        reviewed.sort();
        reviewed.dedup();
        if reviewed.is_empty() {
            reviewed.push(".".into());
        }
        let mut supplied = envelope.clone();
        supplied.sort();
        supplied.dedup();
        require(
            reviewed == supplied,
            "proposal allowed envelope does not match apply boundary",
        )?;
        let files = p.get("acceptance_files").strings()?;
        require(
            files.len() <= 64 && files.iter().all(|s| s.len() <= 240),
            "proposal acceptance_files must contain at most 64 paths of 240 UTF-8 bytes",
        )?;
        let mut reviewed_files =
            clean_paths(&files.iter().map(|s| s.to_string()).collect::<Vec<_>>())?;
        reviewed_files.sort();
        reviewed_files.dedup();
        require(
            files
                .iter()
                .copied()
                .eq(reviewed_files.iter().map(String::as_str)),
            "proposal acceptance_files must be sorted and unique",
        )?;
        let mut supplied_files = clean_paths(
            &req.text("accept-files")?
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )?;
        supplied_files.sort();
        supplied_files.dedup();
        require(
            supplied_files == reviewed_files,
            "proposal acceptance_files do not match --accept-files",
        )?;
        let mut manifest = Vec::new();
        for name in &reviewed_files {
            require(name != ".", "acceptance file must name a regular file")?;
            manifest.push(object([
                ("path", string(name)),
                (
                    "sha256",
                    string(json::sha(self.source.read(name, 8 * 1024 * 1024)?)),
                ),
            ]));
        }
        let project = project_snapshot(&self.source)?;
        require(
            matches!(project.text("state"), "confirmed" | "legacy-active")
                && project.text("sha256") == spec,
            "PROJECT.md changed or is not confirmed after proposal review",
        )?;
        let entries = p.get("tasks").array()?;
        let max = req.text("max-tasks")?.parse::<usize>().unwrap_or(12);
        require(
            (1..=12).contains(&max) && !entries.is_empty() && entries.len() <= max,
            format!("proposal tasks must contain 1..{max} entries"),
        )?;
        let mut seen = Vec::new();
        let mut prepared = Vec::new();
        let issues = crate::engine::Issues::load(self);
        let mut bare = false;
        for row in entries {
            // Match the actual exact reviewed schema, including the legacy
            // parser's rejection of unreviewed forbidden/role additions.
            json::keys(
                row,
                &["id", "title", "allowed", "verify", "depends"],
                &[
                    "assignment",
                    "brief",
                    "allow_verifier_change",
                    "covers",
                    "resources",
                    "contracts",
                    "priority",
                    "issue",
                ],
            )?;
            let route = row.opt("assignment").cloned().unwrap_or_else(empty);
            assignment(&route)?;
            let id = row.get("id").str()?;
            require(
                valid_id(id) && !seen.contains(&id.to_owned()),
                "proposal task ids must be unique valid ids",
            )?;
            require(
                prefix.is_empty() || id.starts_with(prefix),
                "proposal task does not match id prefix",
            )?;
            let title = row.get("title").str()?;
            require(!title.trim().is_empty(), "proposal task has no title")?;
            plain(title, "proposal task title")?;
            let verify = row.get("verify").str()?;
            require(
                !verify.trim().is_empty(),
                "proposal task has no verify command",
            )?;
            plain(verify, "proposal task verify")?;
            let allowed = clean_paths(
                &row.get("allowed")
                    .strings()?
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>(),
            )?;
            require(!allowed.is_empty(), "proposal task has no allowed paths")?;
            for candidate in &allowed {
                require(
                    oms_contract_markdown::scope::within_envelope(
                        candidate,
                        &envelope.iter().map(String::as_str).collect::<Vec<_>>(),
                    )
                    .map_err(|e| error(e.to_string()))?,
                    "proposal task widens allowed path envelope",
                )?;
            }
            lint(verify, &allowed)?;
            let depends = row.get("depends").strings()?;
            let unique = depends.iter().copied().collect::<BTreeSet<_>>();
            require(
                unique.len() == depends.len() && depends.iter().all(|s| valid_id(s)),
                "proposal dependencies must be unique ids",
            )?;
            let covers = row.opt("covers").cloned().unwrap_or(Value::Array(vec![]));
            let cover_ids = covers.strings()?;
            require(
                (row.opt("covers").is_none() || !cover_ids.is_empty())
                    && cover_ids.len() <= 15
                    && cover_ids.iter().all(|s| receipt_id(s, 160))
                    && cover_ids.iter().copied().collect::<BTreeSet<_>>().len() == cover_ids.len(),
                "proposal covers must be 1..15 unique criterion ids",
            )?;
            let mut t = new_task(
                id,
                title.trim(),
                depends.iter().map(|s| s.to_string()).collect(),
                allowed,
                vec![],
                verify,
                "",
                route,
                &self.context.ts,
            )?;
            if let Some(consent) = row.opt("allow_verifier_change") {
                crate::candidate_review::verifier_consent(&mut t, consent)?;
            }
            if let Some(requirement) = &self.candidate_review_requirement {
                require(
                    self.context.canonical(),
                    "candidate review admission requires the canonical Plan",
                )?;
                t.set(crate::candidate_review::REQUIREMENT, requirement.value())?;
            }
            let mut mixed_bound = None;
            if let Some(admission) = self.mixed_admission.as_ref() {
                let bound = mixed.iter().find(|entry| entry.text("id") == id);
                require(
                    bound.is_some_and(|entry| {
                        ["provider", "model", "reasoning_effort"]
                            .iter()
                            .all(|field| t.get("assignment").get(field) == entry.get(field))
                            && t.get("assignment").object().is_ok_and(|o| o.len() == 3)
                    }),
                    "mixed proposal task route differs from its admitted tuple",
                )?;
                mixed_bound = bound.map(|entry| (admission, entry));
            }
            if let Some(brief) = row.opt("brief") {
                let brief = brief.str()?;
                require(
                    !brief.trim().is_empty() && brief.len() <= 65536,
                    "proposal task brief must be nonempty and at most 65536 bytes",
                )?;
                screen(brief.as_bytes())?;
                t.set("brief", string(brief))?;
            }
            if let Some(reference) = p.opt("discussion") {
                t.set("discussion", reference.clone())?;
            }
            if row.opt("resources").is_some()
                || row.opt("contracts").is_some()
                || row.opt("priority").is_some()
            {
                let resources = row
                    .opt("resources")
                    .map(Value::strings)
                    .transpose()?
                    .unwrap_or_default()
                    .into_iter()
                    .map(|v| v.trim().to_owned())
                    .collect::<Vec<_>>();
                let contracts = row
                    .opt("contracts")
                    .map(Value::strings)
                    .transpose()?
                    .unwrap_or_default()
                    .into_iter()
                    .map(|v| v.trim().to_owned())
                    .collect::<Vec<_>>();
                let priority = row
                    .opt("priority")
                    .map(Value::int)
                    .transpose()?
                    .unwrap_or(0);
                let priority = i32::try_from(priority)
                    .map_err(|_| error("proposal priority must be an i32"))?;
                scheduling_metadata(&mut t, &resources, &contracts, priority)?;
            }
            if !cover_ids.is_empty() {
                t.set("covers", covers)?;
            }
            match row.opt("issue") {
                Some(issue) => t.set("issue", string(issues.canonical(self, issue.str()?)?))?,
                None => bare = true,
            }
            if let Some((admission, entry)) = mixed_bound {
                // Last: the marker digests the complete reviewed definition.
                let definition = definition_sha256(&t)?;
                t.set(MIXED, mixed_record(admission, entry, &definition)?)?;
            }
            seen.push(id.to_owned());
            prepared.push(t);
        }
        if let Some(issue) = p.opt("issue") {
            let issue = issues.canonical(self, issue.str()?)?;
            require(
                prepared.iter().all(|t| t.text("issue") == issue),
                "proposal issue must match every task issue",
            )?;
        }
        require(
            self.mixed_admission.is_none()
                || mixed
                    .iter()
                    .map(|e| e.text("id"))
                    .eq(seen.iter().map(String::as_str)),
            "mixed proposal tasks differ from their admitted tuples",
        )?;
        let mixed_admission = self.mixed_admission.as_ref().map(|admission| {
            object([
                ("admission", admission.clone()),
                ("tasks", list(seen.iter().map(String::as_str))),
            ])
        });
        let mut mixed_admissions = s.plan.opt(MIXED_ADMISSIONS).cloned().unwrap_or_else(empty);
        let recorded_mixed = mixed_admissions.opt(proposal_sha).cloned();
        let mut graph = s.ordered()?;
        for task in &prepared {
            if let Some(existing) = graph.iter_mut().find(|t| t.text("id") == task.text("id")) {
                *existing = task.clone();
            } else {
                graph.push(task.clone());
            }
        }
        validate_graph(&graph)?;
        let contract = object([
            ("schema", number(1)),
            ("spec_sha256", string(spec)),
            (
                "allowed_envelope",
                list(reviewed.iter().map(String::as_str)),
            ),
            (
                "acceptance_files",
                list(reviewed_files.iter().map(String::as_str)),
            ),
            ("acceptance_manifest", Value::Array(manifest)),
        ]);
        let requirement = self
            .candidate_review_requirement
            .as_ref()
            .map(|r| r.value());
        let mut admissions = s
            .plan
            .opt("candidate_review_admissions")
            .cloned()
            .unwrap_or_else(empty);
        let admission = requirement.as_ref().map(|r| {
            object([
                ("requirement", r.clone()),
                ("tasks", list(seen.iter().map(String::as_str))),
            ])
        });
        let recorded_admission = admissions.opt(proposal_sha);
        let existing = s.plan.get("project_contract");
        let bound = !matches!(existing, Value::Null);
        if bound {
            for field in [
                "schema",
                "spec_sha256",
                "allowed_envelope",
                "acceptance_files",
                "acceptance_manifest",
            ] {
                let default = Value::Array(vec![]);
                require(
                    existing.opt(field).unwrap_or(&default) == contract.get(field),
                    "existing plan project contract does not match reviewed proposal",
                )?;
            }
        }
        let present = prepared
            .iter()
            .filter(|t| s.task(t.text("id")).is_ok())
            .count();
        if present > 0 {
            require(
                present == prepared.len(),
                "proposal is partially present; refusing non-atomic recovery",
            )?;
            require(
                recorded_admission == admission.as_ref(),
                "candidate review proposal admission differs from canonical Plan",
            )?;
            require(
                recorded_mixed == mixed_admission,
                "mixed proposal admission differs from canonical Plan",
            )?;
            let intake = s.task(prepared[0].text("id"))?.opt("issue_intake");
            if let Some(source) = strict {
                let record = intake.ok_or_else(|| error("missing accepted issue intake"))?;
                json::keys(
                    record,
                    &["source", "proposal_sha256", "github_id", "revision"],
                    &[],
                )?;
                require(
                    record.get("source") == source
                        && record.text("proposal_sha256") == proposal_sha
                        && record.get("github_id").int()? > 0
                        && valid_revision(record.text("revision")),
                    "existing task differs from exact reviewed issue intake",
                )?;
            } else {
                require(
                    intake.is_none(),
                    "existing task was accepted from a pinned issue",
                )?;
            }
            for row in &prepared {
                let current = s.task(row.text("id"))?;
                require(
                    current.opt("issue_intake") == intake,
                    "existing task has different issue intake",
                )?;
                require(
                    current.get("discussion") == row.get("discussion"),
                    "existing task discussion differs from reviewed proposal",
                )?;
                for field in DEFINITION.iter().chain(&[MIXED]) {
                    require(
                        definition_field(current, field) == definition_field(row, field),
                        "existing task does not match reviewed proposal",
                    )?;
                }
            }
            for name in ["goal", "accept"] {
                require(
                    req.text(name)?.is_empty() || s.plan.text(name) == req.text(name)?,
                    "existing plan goal/acceptance does not match proposal replay",
                )?;
            }
            if bound {
                if strict.is_some() {
                    self.git().ancestor(p.text("base_sha"), "HEAD")?;
                }
                return Ok(Response::text(format!(
                    "plan: proposal already applied ({})",
                    seen.join(",")
                )));
            }
        }
        require(
            strict.is_none() || present == 0,
            "existing issue intake lacks its reviewed project contract",
        )?;
        require(
            !bare || !issues.required()?,
            "GitHub project mode: every proposal task requires an issue",
        )?;
        require(
            self.git().text(&["rev-parse", "HEAD"])? == p.text("base_sha"),
            "repository HEAD changed after proposal review",
        )?;
        let expected = req.value("expected-plan-sha256")?;
        if let Some(raw) = &s.raw {
            require(
                json::hex(expected, 64) && json::sha(raw) == expected,
                "plan changed after proposal review",
            )?;
            for name in ["goal", "accept"] {
                require(
                    req.text(name)?.is_empty() || s.plan.text(name) == req.text(name)?,
                    "existing plan goal/acceptance changed after proposal review",
                )?;
            }
        } else {
            require(expected == "absent", "proposal expected an existing plan")?;
            let goal = req.value("goal")?;
            let accept = req.value("accept")?;
            s.plan = object([
                ("schema", number(3)),
                (
                    "plan_id",
                    string(format!("plan_{}", crate::storage::random_hex(16)?)),
                ),
                ("goal", string(goal)),
                ("accept", string(accept)),
                ("project_contract", contract.clone()),
                ("tasks", empty()),
            ]);
        }
        if !bound {
            for (_, task) in s.tasks()? {
                require(
                    seen.iter().any(|s| s == task.text("id")),
                    "legacy plan has tasks absent from reviewed proposal",
                )?;
                let allowed = task.get("allowed_paths").strings()?;
                require(
                    !allowed.is_empty(),
                    "existing task is outside reviewed project contract",
                )?;
                for candidate in allowed {
                    require(
                        oms_contract_markdown::scope::within_envelope(
                            candidate,
                            &envelope.iter().map(String::as_str).collect::<Vec<_>>(),
                        )
                        .map_err(|e| error(e.to_string()))?,
                        "existing task is outside reviewed project contract",
                    )?;
                }
            }
            s.plan.set("project_contract", contract)?;
            ensure_lineage(&mut s.plan)?;
            if present == prepared.len() {
                self.save(s)?;
                return Ok(Response::text(format!(
                    "plan: proposal already applied ({})",
                    seen.join(",")
                )));
            }
        }
        if let Some(source) = strict {
            let proof = self.observed_issue.as_ref().ok_or_else(|| {
                error(
                    "first issue intake requires a fresh open-source check through plan-from-spec",
                )
            })?;
            require(
                proof.proposal == proposal_sha
                    && proof.execution == self.context.execution_repo
                    && proof.state == self.context.state_repo
                    && proof.observed.elapsed().as_secs() < 30,
                "issue observation expired or bound to another proposal or repository",
            )?;
            let record = object([
                ("source", source.clone()),
                ("proposal_sha256", string(proposal_sha)),
                ("github_id", proof.github_id.clone()),
                ("revision", string(&proof.revision)),
            ]);
            for task in &mut prepared {
                task.set("issue_intake", record.clone())?;
            }
        }
        require(
            recorded_admission.is_none(),
            "candidate review admission exists without its tasks",
        )?;
        if let Some(admission) = admission {
            admissions.set(proposal_sha, admission)?;
            s.plan.set("candidate_review_admissions", admissions)?;
        }
        if let Some(admission) = mixed_admission {
            require(
                recorded_mixed.is_none() && s.tasks()?.is_empty(),
                "mixed execution requires an initially empty execution Plan",
            )?;
            mixed_admissions.set(proposal_sha, admission)?;
            s.plan.set(MIXED_ADMISSIONS, mixed_admissions)?;
        }
        for task in prepared {
            let id = task.text("id").to_owned();
            s.put(&id, task)?;
        }
        self.save(s)?;
        Ok(Response::text(format!(
            "plan: proposal applied {}",
            seen.join(",")
        )))
    }
}

/// Per-task mixed admission marker; absent on every unmarked task.
pub(crate) const MIXED: &str = "mixed_admission";
pub(crate) const MIXED_ADMISSIONS: &str = "mixed_admissions";
/// Reserved operation that issued the current mixed lease.
pub(crate) const MIXED_OPERATION: &str = "mixed_operation_id";
const BINDING: [&str; 4] = [
    "owner_id",
    "contract_sha256",
    "policy_sha256",
    "proposal_sha256",
];

fn check_admission(admission: &Value) -> Result<()> {
    json::keys(
        admission,
        &[
            "version",
            "owner_id",
            "contract_sha256",
            "policy_sha256",
            "proposal_sha256",
            "tasks",
        ],
        &[],
    )?;
    let tasks = admission.get("tasks").array()?;
    require(
        admission.get("version").is_int(1)
            && crate::engine::lineage(admission.text("owner_id"), "owner_")
            && ["contract_sha256", "policy_sha256", "proposal_sha256"]
                .iter()
                .all(|field| json::hex(admission.text(field), 64))
            && !tasks.is_empty()
            && tasks.len() <= 12,
        "malformed mixed execution admission",
    )?;
    for task in tasks {
        json::keys(
            task,
            &["id", "tuple_id", "provider", "model", "reasoning_effort"],
            &[],
        )?;
        require(
            valid_id(task.text("id"))
                && receipt_id(task.text("tuple_id"), 80)
                && !task.text("provider").is_empty()
                && !task.text("model").is_empty(),
            "malformed mixed execution admission task",
        )?;
    }
    Ok(())
}

/// The admitted tuples in proposal order, or empty for an unmarked apply.
fn mixed_tasks(plan: &Plan<'_>, p: &Value, proposal_sha: &str) -> Result<Vec<Value>> {
    let (admission, stamp) = match (plan.mixed_admission.as_ref(), p.opt("mixed_execution")) {
        (None, None) => return Ok(vec![]),
        (Some(admission), Some(stamp)) => (admission, stamp),
        _ => {
            return Err(error(
                "mixed execution proposal requires its exact frozen owner apply; ordinary apply is refused",
            ));
        }
    };
    check_admission(admission)?;
    json::keys(
        stamp,
        &["version", "owner_id", "policy_sha256", "tasks"],
        &[],
    )?;
    let stamped = stamp
        .get("tasks")
        .array()?
        .iter()
        .map(|task| {
            json::keys(task, &["id", "tuple_id", "task_sha256"], &[])?;
            Ok((task.text("id"), task.text("tuple_id")))
        })
        .collect::<Result<Vec<_>>>()?;
    let admitted = admission.get("tasks").array()?;
    require(
        plan.context.canonical()
            && plan.candidate_review_requirement.is_some()
            && stamp.get("version").is_int(1)
            && admission.text("proposal_sha256") == proposal_sha
            && stamp.text("owner_id") == admission.text("owner_id")
            && stamp.text("policy_sha256") == admission.text("policy_sha256")
            && stamped
                .iter()
                .copied()
                .eq(admitted.iter().map(|t| (t.text("id"), t.text("tuple_id")))),
        "mixed proposal stamp differs from its frozen owner admission",
    )?;
    Ok(admitted.to_vec())
}

/// Reviewed task definition: proposal replay compares these fields, and a
/// mixed claim requires their digest recorded at apply.
const DEFINITION: [&str; 16] = [
    "id",
    "title",
    "depends",
    "allowed_paths",
    "forbidden_paths",
    "verify",
    "role",
    "assignment",
    "covers",
    "resources",
    "contracts",
    "priority",
    "issue",
    "brief",
    "allow_verifier_change",
    crate::candidate_review::REQUIREMENT,
];

fn definition_field(task: &Value, field: &str) -> Value {
    let default = if field == "priority" {
        number(0)
    } else if field == crate::candidate_review::REQUIREMENT || field == MIXED {
        Value::Null
    } else if field == "allow_verifier_change" {
        Value::Bool(false)
    } else if field == "assignment" {
        empty()
    } else if ["verify", "role", "issue", "brief"].contains(&field) {
        string("")
    } else {
        Value::Array(vec![])
    };
    task.opt(field).cloned().unwrap_or(default)
}

fn definition_sha256(task: &Value) -> Result<String> {
    let mut definition = empty();
    for field in DEFINITION {
        definition.set(field, definition_field(task, field))?;
    }
    json::hash(&definition)
}

fn mixed_record(admission: &Value, task: &Value, definition: &str) -> Result<Value> {
    let mut record = object([
        ("version", number(1)),
        ("tuple_id", string(task.text("tuple_id"))),
        ("provider", string(task.text("provider"))),
        ("definition_sha256", string(definition)),
    ]);
    for field in BINDING {
        record.set(field, string(admission.text(field)))?;
    }
    Ok(record)
}

/// A marked task's definition still equals the one recorded at apply.
fn definition_intact(task: &Value) -> Result<bool> {
    Ok(task
        .opt(MIXED)
        .is_some_and(|marker| json::hex(marker.text("definition_sha256"), 64))
        && definition_sha256(task)? == task.get(MIXED).text("definition_sha256"))
}

impl Snapshot {
    /// True when task `id` carries a mixed marker whose recorded reviewed
    /// definition digest still matches; the claim enforces the same check.
    pub fn mixed_definition_intact(&self, id: &str) -> Result<bool> {
        definition_intact(self.task(id)?)
    }
}

/// Load-time check: every admitted task keeps its exact marker and every
/// marker belongs to one recorded admission.
pub(crate) fn check_mixed_admissions(plan: &Value) -> Result<()> {
    let admissions = plan.opt(MIXED_ADMISSIONS);
    if let Some(all) = admissions {
        for (sha, entry) in all.object()? {
            json::keys(entry, &["admission", "tasks"], &[])?;
            let admission = entry.get("admission");
            check_admission(admission)?;
            let ids = entry.get("tasks").strings()?;
            require(
                admission.text("proposal_sha256").as_bytes() == sha.as_slice()
                    && admission
                        .get("tasks")
                        .array()?
                        .iter()
                        .map(|t| t.text("id"))
                        .eq(ids.iter().copied()),
                "canonical mixed admission is malformed",
            )?;
            for task in admission.get("tasks").array()? {
                let marker = plan.get("tasks").get(task.text("id")).opt(MIXED);
                let definition = marker.map_or("", |m| m.text("definition_sha256"));
                require(
                    json::hex(definition, 64)
                        && marker == Some(&mixed_record(admission, task, definition)?),
                    "canonical mixed admission is missing or changed",
                )?;
            }
        }
    }
    for (_, task) in plan.get("tasks").object()? {
        if let Some(marker) = task.opt(MIXED) {
            require(
                admissions
                    .and_then(|all| all.opt(marker.text("proposal_sha256")))
                    .is_some_and(|entry| {
                        entry
                            .get("tasks")
                            .strings()
                            .is_ok_and(|ids| ids.contains(&task.text("id")))
                    }),
                "mixed task marker lacks its canonical admission",
            )?;
        }
    }
    Ok(())
}

/// Every claim of a marked task needs the exact reserved operation; an
/// operation never authorizes an unmarked task. Returns the operation id.
pub(crate) fn check_mixed_claim(plan: &Plan<'_>, task: &Value) -> Result<Option<String>> {
    let (marker, claim) = match (task.opt(MIXED), plan.mixed_claim.as_ref()) {
        (None, None) => return Ok(None),
        (None, Some(_)) => return Err(error("mixed claim authority names an unmarked task")),
        (Some(_), None) => {
            return Err(error(
                "mixed task requires its exact reserved owner claim; ordinary claim is refused",
            ));
        }
        (Some(marker), Some(claim)) => (marker, claim),
    };
    json::keys(
        claim,
        &[
            "version",
            "owner_id",
            "contract_sha256",
            "policy_sha256",
            "proposal_sha256",
            "tuple_id",
            "task_id",
            "task_sha256",
            "operation_id",
        ],
        &[],
    )?;
    require(
        claim.get("version").is_int(1)
            && BINDING
                .iter()
                .chain(&["tuple_id"])
                .all(|field| claim.get(field) == marker.get(field))
            && claim.text("task_id") == task.text("id")
            && claim.text("task_sha256") == json::hash(task)?
            && receipt_id(claim.text("operation_id"), 80)
            && plan.context.canonical(),
        "mixed claim differs from its reserved owner, policy, proposal, tuple or task",
    )?;
    require(
        definition_intact(task)?,
        "mixed task definition differs from its reviewed proposal",
    )?;
    Ok(Some(claim.text("operation_id").to_owned()))
}
