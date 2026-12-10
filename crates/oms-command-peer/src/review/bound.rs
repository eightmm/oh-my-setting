//! A bound read-only whole-change review call: the exact reviewer tuple is
//! compared with the physical argv immediately before spawn, and the call
//! records `requested_pinned` family evidence only for that checked call.
//! The Codex stream reports no served model, so served fields stay unknown.

use crate::{Result, fail, providers::Route};
use std::ffi::OsString;

/// The reserved reviewer tuple a durable review intent carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReviewBinding {
    pub operation_id: String,
    pub provider: String,
    pub selector: String,
    pub effort: String,
    pub account: String,
}

/// Values the producer checked at spawn, then the physical call they bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckedLaunch {
    pub operation_id: String,
    pub provider: String,
    pub selector: String,
    pub effort: String,
    pub account: String,
    pub access: &'static str,
}

pub(crate) struct BoundReviewCall {
    pub binding: ReviewBinding,
    pub checked: std::cell::RefCell<Option<CheckedLaunch>>,
    pub call_id: std::cell::RefCell<String>,
    /// `requested_pinned` only once a checked call completed without a
    /// contradicting served-model row; otherwise unknown.
    pub family_evidence: std::cell::Cell<Option<&'static str>>,
}

impl BoundReviewCall {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(binding: ReviewBinding) -> Self {
        Self {
            binding,
            checked: std::cell::RefCell::new(None),
            call_id: std::cell::RefCell::new(String::new()),
            family_evidence: std::cell::Cell::new(None),
        }
    }

    /// Forget the previous launch, so a reused binding never lends one
    /// call's evidence to the next.
    pub(crate) fn reset(&self) {
        self.checked.replace(None);
        self.call_id.replace(String::new());
        self.family_evidence.set(None);
    }

    /// The evidence record for this physical call; served fields stay null.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn evidence(&self) -> Option<oms_command_plan::json::Value> {
        use oms_command_plan::json::{Value, object, string};
        let checked = self.checked.borrow();
        let checked = checked.as_ref()?;
        let evidence = self.family_evidence.get()?;
        let call_id = self.call_id.borrow();
        if call_id.is_empty() {
            return None;
        }
        Some(object([
            ("family_evidence", string(evidence)),
            ("physical_call_id", string(call_id.as_str())),
            ("operation_id", string(&checked.operation_id)),
            ("provider", string(&checked.provider)),
            ("selector", string(&checked.selector)),
            ("effort", string(&checked.effort)),
            ("account", string(&checked.account)),
            ("access", string(checked.access)),
            ("served_provider", Value::Null),
            ("served_model", Value::Null),
        ]))
    }
}

/// Every model field a stream row reports names the pinned selector
/// exactly; a same-family alias is still a contradiction.
pub(crate) fn reports_only_selector(selector: &str, raw: &[u8]) -> bool {
    std::str::from_utf8(raw).is_ok_and(|raw| {
        raw.lines()
            .filter(|line| !line.trim().is_empty())
            .all(|line| {
                oms_json::parse_strict(line.as_bytes()).is_ok_and(|row| {
                    ["model", "modelVersion", "served_model"].iter().all(|key| {
                        row.get(key).is_none_or(|model| {
                            model.as_string().and_then(|name| name.to_str_checked())
                                == Some(selector.to_owned())
                        })
                    })
                })
            })
    })
}

fn option<'a>(argv: &'a [OsString], name: &str) -> Vec<&'a OsString> {
    argv.windows(2)
        .filter(|pair| pair[0] == name)
        .map(|pair| &pair[1])
        .collect()
}

/// Refuse unless the argv about to be spawned carries exactly the bound
/// model, effort and read-only sandbox, on the bound named account and
/// operation, with no resumed session. Nothing is started on refusal.
pub(crate) fn check_launch(
    call: &BoundReviewCall,
    route: &Route,
    account: Option<&str>,
    write: bool,
    operation: Option<&str>,
    argv: &[OsString],
) -> Result<()> {
    let binding = &call.binding;
    let effort = OsString::from(format!("model_reasoning_effort=\"{}\"", binding.effort));
    let efforts = option(argv, "-c")
        .into_iter()
        .filter(|value| {
            value
                .to_str()
                .is_none_or(|v| v.starts_with("model_reasoning_effort="))
        })
        .collect::<Vec<_>>();
    let named = !binding.account.is_empty() && binding.account != "default";
    if binding.provider != "codex"
        || route.provider != binding.provider
        || write
        || !route.account_pinned
        || !named
        || account != Some(binding.account.as_str())
        || operation != Some(binding.operation_id.as_str())
        || option(argv, "--model") != [&OsString::from(&binding.selector)]
        || efforts != [&effort]
        || option(argv, "--sandbox") != [&OsString::from("read-only")]
        || argv.iter().any(|arg| arg == "resume")
    {
        return fail(
            "bound reviewer launch differs from its reserved provider, selector, effort, account, operation or read-only access; no request was sent",
        );
    }
    call.checked.replace(Some(CheckedLaunch {
        operation_id: binding.operation_id.clone(),
        provider: binding.provider.clone(),
        selector: binding.selector.clone(),
        effort: binding.effort.clone(),
        account: binding.account.clone(),
        access: "read",
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Context, process::Native, providers};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path, sync::atomic::AtomicBool};

    const CHILD: &str = "OMS_BOUND_REVIEW_CHILD";

    fn binding() -> ReviewBinding {
        ReviewBinding {
            operation_id: "op_bound_fixture".into(),
            provider: "codex".into(),
            selector: "gpt-6-sol".into(),
            effort: "high".into(),
            account: "work".into(),
        }
    }

    fn route() -> Route {
        Route {
            provider: "codex".into(),
            model: "gpt-6-sol".into(),
            effort: "high".into(),
            explicit: true,
            account: "work".into(),
            account_pinned: true,
            public_research: false,
        }
    }

    fn launch(
        root: &Path,
        route: &mut Route,
        call: &BoundReviewCall,
        write: bool,
        fallback: &str,
        operation: &str,
    ) -> crate::Result<crate::process::Completed> {
        let stop = AtomicBool::new(false);
        let context = Context {
            cwd: &root.join("work"),
            source: &root.join("repo"),
            interrupted: &stop,
            executor: &Native,
            heartbeat: None,
        };
        providers::execute_with_fallback_output(
            route,
            fallback,
            b"review the frozen whole change".as_slice(),
            &root.join("work"),
            write,
            crate::peer::Timeouts {
                wall: 120,
                stall: None,
            },
            &root.join("repo"),
            &[("OMS_OPERATION_ID".into(), operation.into())],
            providers::OutputMode::BoundReview(call),
            &context,
        )
    }

    fn other_account_route() -> Route {
        Route {
            account: "other".into(),
            ..route()
        }
    }

    fn argv(sandbox: &str) -> Vec<OsString> {
        [
            "codex",
            "exec",
            "--model",
            "gpt-6-sol",
            "-c",
            "model_reasoning_effort=\"high\"",
            "--json",
            "--sandbox",
            sandbox,
            "-",
        ]
        .map(OsString::from)
        .to_vec()
    }

    /// Each field of the spawn check refuses on its own.
    #[test]
    fn bound_review_check_refuses_each_field() {
        let check = |binding: ReviewBinding, route: &Route, account, write, argv: &[OsString]| {
            let call = BoundReviewCall::new(binding);
            let result = check_launch(&call, route, account, write, Some("op_bound_fixture"), argv);
            assert_eq!(result.is_ok(), call.checked.borrow().is_some());
            result.is_ok()
        };
        let good = argv("read-only");
        assert!(check(binding(), &route(), Some("work"), false, &good));
        let mut resumed = good.clone();
        resumed.insert(9, "resume".into());
        let mut twice = good.clone();
        twice.extend(["--sandbox".into(), "read-only".into()]);
        let claude = Route {
            provider: "claude".into(),
            ..route()
        };
        let agy_route = Route {
            provider: "antigravity".into(),
            ..route()
        };
        let default = ReviewBinding {
            account: "default".into(),
            ..binding()
        };
        let agy = ReviewBinding {
            provider: "antigravity".into(),
            ..binding()
        };
        for (name, binding, route, account, write, argv) in [
            (
                "write sandbox",
                binding(),
                route(),
                Some("work"),
                false,
                argv("workspace-write"),
            ),
            (
                "write access",
                binding(),
                route(),
                Some("work"),
                true,
                good.clone(),
            ),
            ("resume", binding(), route(), Some("work"), false, resumed),
            (
                "duplicate sandbox",
                binding(),
                route(),
                Some("work"),
                false,
                twice,
            ),
            (
                "route provider",
                binding(),
                claude,
                Some("work"),
                false,
                good.clone(),
            ),
            (
                "bound provider",
                agy,
                agy_route,
                Some("work"),
                false,
                good.clone(),
            ),
            (
                "unnamed",
                default,
                route(),
                Some("default"),
                false,
                good.clone(),
            ),
            (
                "account",
                binding(),
                route(),
                Some("other"),
                false,
                good.clone(),
            ),
            ("no account", binding(), route(), None, false, good.clone()),
        ] {
            assert!(!check(binding, &route, account, write, &argv), "{name}");
        }
    }

    fn starts(root: &Path) -> usize {
        fs::read_to_string(root.join("starts")).map_or(0, |s| s.lines().count())
    }

    /// Runs in a child with a private HOME and PATH holding only the fake
    /// provider, through the real launcher and native executor.
    #[test]
    fn bound_codex_reviewer_checks_the_physical_call_before_spawn() {
        let Some(root) = std::env::var_os(CHILD).map(std::path::PathBuf::from) else {
            let root =
                std::env::temp_dir().join(format!("oms-bound-review-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for dir in ["repo", "work", "bin", ".config/oh-my-setting"] {
                fs::create_dir_all(root.join(dir)).unwrap();
            }
            for home in ["acc/codex-work", "acc/codex-other"] {
                fs::create_dir_all(root.join(home)).unwrap();
                fs::set_permissions(root.join(home), fs::Permissions::from_mode(0o700)).unwrap();
            }
            fs::write(
                root.join(".config/oh-my-setting/provider-accounts.json"),
                format!(
                    r#"{{"schema":1,"providers":{{"codex":{{"accounts":[{{"id":"work","home":"{}"}},{{"id":"other","home":"{}"}}]}}}}}}"#,
                    root.join("acc/codex-work").display(),
                    root.join("acc/codex-other").display()
                ),
            )
            .unwrap();
            let stream = concat!(
                r#"{"type":"thread.started","thread_id":"t1"}"#,
                "\n",
                r#"{"type":"turn.started"}"#,
                "\n",
                r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"GATE: pass"}}"#,
                "\n",
                r#"{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}"#,
            );
            let script = format!(
                "#!/bin/sh\necho start >> '{root}/starts'\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{root}/argv'\nprintf '%s\\n' \"$CODEX_HOME\" > '{root}/codex-home'\ncat > /dev/null\n[ -f '{root}/drift' ] && chmod 777 \"$CODEX_HOME\"\ncat '{root}/stream'\n",
                root = root.display(),
            );
            fs::write(root.join("stream"), format!("{stream}\n")).unwrap();
            fs::write(root.join("bin/codex"), script).unwrap();
            fs::set_permissions(root.join("bin/codex"), fs::Permissions::from_mode(0o755)).unwrap();
            for dir in ["repo", "work"] {
                let status = std::process::Command::new("git")
                    .args(["init", "-q"])
                    .current_dir(root.join(dir))
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .env_clear()
                .args([
                    "--exact",
                    "review::bound::tests::bound_codex_reviewer_checks_the_physical_call_before_spawn",
                    "--nocapture",
                ])
                .env(CHILD, &root)
                .env("HOME", &root)
                .env("TMPDIR", std::env::temp_dir())
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", root.join("bin").display()),
                )
                .output()
                .unwrap();
            let _ = fs::remove_dir_all(&root);
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let refuse = |mut route: Route, call: BoundReviewCall, write, fallback, op: &str| {
            let error = launch(&root, &mut route, &call, write, fallback, op).unwrap_err();
            assert_eq!(starts(&root), 0, "{}", error.message);
            assert!(call.evidence().is_none());
            error.message
        };
        let mut model = route();
        model.model = "gpt-6-mini".into();
        let mut effort = route();
        effort.effort = "low".into();
        let mut unpinned = route();
        unpinned.account_pinned = false;
        let mut other_account = route();
        other_account.account = "other".into();
        let mut provider = route();
        provider.provider = "claude".into();
        provider.model = "claude-opus-5-5".into();
        let mut unnamed = binding();
        unnamed.account = "default".into();
        let op = "op_bound_fixture";
        for (name, route, binding, write, fallback, operation) in [
            ("model", model, binding(), false, "", op),
            ("effort", effort, binding(), false, "", op),
            ("unpinned", unpinned, binding(), false, "", op),
            ("account", other_account, binding(), false, "", op),
            ("provider", provider, binding(), false, "", op),
            ("unnamed", route(), unnamed, false, "", op),
            ("write", route(), binding(), true, "", op),
            ("fallback", route(), binding(), false, "gpt-6-mini", op),
            ("operation", route(), binding(), false, "", "op_other"),
        ] {
            let message = refuse(
                route,
                BoundReviewCall::new(binding),
                write,
                fallback,
                operation,
            );
            assert!(!message.is_empty(), "{name}");
        }
        // A registered, pinned account other than the bound one is drift.
        let message = refuse(
            other_account_route(),
            BoundReviewCall::new(binding()),
            false,
            "",
            op,
        );
        assert!(
            message.contains("bound reviewer launch differs"),
            "{message}"
        );

        let call = BoundReviewCall::new(binding());
        let mut bound = route();
        let done = launch(&root, &mut bound, &call, false, "", op).unwrap();
        assert_eq!(starts(&root), 1);
        assert!(done.complete, "{}", String::from_utf8_lossy(&done.stderr));
        assert_eq!(String::from_utf8_lossy(&done.stdout).trim(), "GATE: pass");
        let argv = fs::read_to_string(root.join("argv")).unwrap();
        let argv = argv.lines().collect::<Vec<_>>();
        for pair in [
            ["--model", "gpt-6-sol"],
            ["-c", "model_reasoning_effort=\"high\""],
            ["--sandbox", "read-only"],
        ] {
            assert!(argv.windows(2).any(|w| w == pair), "{pair:?} in {argv:?}");
        }
        assert_eq!(
            Path::new(fs::read_to_string(root.join("codex-home")).unwrap().trim())
                .canonicalize()
                .unwrap(),
            root.join("acc/codex-work").canonicalize().unwrap()
        );
        let evidence = call.evidence().unwrap();
        for (key, value) in [
            ("family_evidence", "requested_pinned"),
            ("operation_id", op),
            ("provider", "codex"),
            ("selector", "gpt-6-sol"),
            ("effort", "high"),
            ("account", "work"),
            ("access", "read"),
        ] {
            assert_eq!(evidence.text(key), value, "{key}");
        }
        assert!(!evidence.text("physical_call_id").is_empty());
        assert_eq!(
            evidence.get("served_model"),
            &oms_command_plan::json::Value::Null
        );

        // A contradicting served-model row or an unfinished turn leaves the
        // physical call without family evidence.
        let good = fs::read_to_string(root.join("stream")).unwrap();
        let contradicted =
            format!("{{\"type\":\"thread.started\",\"model\":\"claude-opus-5-5\"}}\n{good}");
        let same_family =
            format!("{{\"type\":\"thread.started\",\"served_model\":\"gpt-6-mini\"}}\n{good}");
        let unfinished = good.replace("turn.completed", "turn.started");
        for (count, stream) in [(2, contradicted), (3, same_family), (4, unfinished)] {
            fs::write(root.join("stream"), &stream).unwrap();
            let call = BoundReviewCall::new(binding());
            let done = launch(&root, &mut route(), &call, false, "", op).unwrap();
            assert_eq!(starts(&root), count);
            assert!(!done.complete, "{stream}");
            assert!(call.checked.borrow().is_some() && !call.call_id.borrow().is_empty());
            assert!(call.evidence().is_none(), "{stream}");
        }
        // An account home that changes during the call proves no reviewer,
        // even on a binding whose previous call succeeded.
        fs::write(root.join("stream"), &good).unwrap();
        let call = BoundReviewCall::new(binding());
        launch(&root, &mut route(), &call, false, "", op).unwrap();
        assert_eq!(starts(&root), 5);
        let first = call.evidence().unwrap().text("physical_call_id").to_owned();
        fs::write(root.join("drift"), "").unwrap();
        let error = launch(&root, &mut route(), &call, false, "", op).unwrap_err();
        assert_eq!(starts(&root), 6);
        assert_eq!(error.code, 75, "{}", error.message);
        assert!(call.checked.borrow().is_some() && call.evidence().is_none());
        assert_ne!(*call.call_id.borrow(), first);
        // A refused relaunch also drops the previous call's evidence.
        fs::remove_file(root.join("drift")).unwrap();
        fs::set_permissions(
            root.join("acc/codex-work"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        launch(&root, &mut route(), &call, false, "", op).unwrap();
        assert!(call.evidence().is_some());
        let _ = launch(&root, &mut route(), &call, false, "gpt-6-mini", op).unwrap_err();
        assert_eq!(starts(&root), 7);
        assert!(call.evidence().is_none());
    }
}
