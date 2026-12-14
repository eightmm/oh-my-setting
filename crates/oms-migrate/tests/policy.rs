use oms_migrate::policy::{dependency_violations, source_check, source_violations};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const RS: &str = "crates/x/src/y.rs";

#[test]
fn real_repository_passes_policy() {
    let output = Command::new(env!("CARGO_BIN_EXE_oms-migrate"))
        .args(["policy", "--repo", env!("CARGO_MANIFEST_DIR")])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "repository policy: PASS\n"
    );
}

#[test]
fn reverse_edges_unclassified_crates_and_incomplete_graphs_are_rejected() {
    let tree = concat!(
        "0oms v0.1.0 (/repo/crates/oms)\n",
        "1oms-panel-core v0.1.0 (/repo/crates/oms-panel-core)\n",
        "1serde_json v1.0.0\n",
        "0oms-json v0.1.0 (/repo/crates/oms-json)\n",
        "1oms-command-task v0.1.0 (/repo/crates/oms-command-task)\n",
        "0oms-command-task v0.1.0 (/repo/crates/oms-command-task)\n",
        "1oms-panel-core v0.1.0 (/repo/crates/oms-panel-core)\n",
        "1oms-json v0.1.0 (/repo/crates/oms-json)\n",
        "0oms-panel-core v0.1.0 (/repo/crates/oms-panel-core)\n",
        "1oms-command-task v0.1.0 (/repo/crates/oms-command-task)\n",
        "0oms-unlisted v0.1.0 (/repo/crates/oms-unlisted)\n",
        "1oms v0.1.0 (/repo/crates/oms)\n",
    );
    let members = [
        "oms",
        "oms-json",
        "oms-command-task",
        "oms-panel-core",
        "oms-unlisted",
    ];
    assert_eq!(
        dependency_violations(tree, &members).unwrap(),
        [
            "oms-command-task (command) depends on oms-panel-core (ui): command crates may depend only on foundation, service and command crates; move the shared code below the ui and entry layers",
            "oms-json (foundation) depends on oms-command-task (command): foundation crates may depend only on foundation crates; move the shared type into a foundation crate or drop the edge",
            "classify oms-unlisted in crates/oms-migrate/src/policy.rs LAYERS",
        ]
    );
    let entry = "0oms-lock v0.1.0 (/repo/crates/oms-lock)\n1oms v0.1.0 (/repo/crates/oms)\n0oms v0.1.0 (/repo/crates/oms)\n";
    let found = dependency_violations(entry, &["oms", "oms-lock"]).unwrap();
    assert!(found[0].contains("depends on oms (entry)"), "{found:?}");
    let tools = concat!(
        "0oms v0.1.0 (/repo/crates/oms)\n",
        "1oms-mcp-server v0.1.0 (/repo/crates/oms-mcp-server)\n",
        "0oms-mcp-server v0.1.0 (/repo/crates/oms-mcp-server)\n",
        "1oms v0.1.0 (/repo/crates/oms)\n",
        "0oms-migrate v0.1.0 (/repo/crates/oms-migrate)\n",
        "1oms-mcp-server v0.1.0 (/repo/crates/oms-mcp-server)\n",
    );
    let found = dependency_violations(tools, &["oms", "oms-mcp-server", "oms-migrate"]).unwrap();
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found[0].starts_with("oms-mcp-server (tool) depends on oms (entry)"));
    assert!(found[1].starts_with("oms-migrate (tool) depends on oms-mcp-server (tool)"));
    assert!(dependency_violations("1oms v0.1.0 (/repo/crates/oms)\n", &["oms"]).is_err());
    let incomplete = |tree, members: &[&str]| dependency_violations(tree, members).unwrap_err();
    assert_eq!(
        incomplete("", &["oms"]),
        "dependency graph incomplete: 0 of 1 workspace members resolved; run cargo +1.99.1 tree --workspace --offline --locked to see the error"
    );
    assert!(
        incomplete(entry, &["oms", "oms-lock", "oms-json"])
            .starts_with("dependency graph incomplete: 2 of 3 ")
    );
    assert!(incomplete("", &[]).contains("0 of 0"));
}

#[test]
fn rust_suppressions_must_be_typed_outside_literals_and_fixture_directories() {
    let rust = concat!(
        "#![allow(dead_code)]\n",
        "#[allow(clippy::all)]\n",
        "#[cfg_attr(test, expect(unused_mut))]\n",
        "#[cfg_attr(test, allow(unused_variables))]\n",
        "#[allow(clippy::needless_return)]\n",
        "#[expect(clippy::needless_return, reason = \"kept for the wire format\")]\n",
        "#[allow(clippy::too_many_arguments)] #[allow(dead_code, unused_mut)]\n",
        "const S: &str = \"#![allow(warnings)]\";\n",
        "const R: &str = r#\"#[allow(warnings)] \" #[allow(unused)]\"#;\n",
        "// #[allow(warnings)]\n",
        "/* /* #![allow(unused)] */ #[allow(warnings)] */\n",
    );
    let found = source_violations(RS, rust);
    assert_eq!(
        found,
        [
            "crates/x/src/y.rs:1: #![allow(dead_code)] suppresses lints for the whole module; move dead_code gating to the item, or add the path to MODULE_ALLOW_PATHS with review",
            "crates/x/src/y.rs:2: #[allow(clippy::all)] silences the clippy::all lint group; name the specific lint in #[expect(lint, reason = \"...\")]",
            "crates/x/src/y.rs:3: #[cfg_attr(test,expect(unused_mut))] without a reason; add reason = \"...\"",
            "crates/x/src/y.rs:4: #[cfg_attr(test,allow(unused_variables))] allows unused_variables; add a reason-bearing #[expect(unused_variables, reason = \"...\")] or fix the code; extending the allowlist in policy.rs needs review",
            "crates/x/src/y.rs:5: #[allow(clippy::needless_return)] allows clippy::needless_return; add a reason-bearing #[expect(clippy::needless_return, reason = \"...\")] or fix the code; extending the allowlist in policy.rs needs review",
        ]
    );
    for reason in [
        r#""""#,
        "\" \u{2003} \t\"",
        r#"" \t\r\n ""#,
        r#""\x20\x09""#,
        r#""\u{20_03}\u{2029}""#,
        "\"\\\n    \t\"",
        r#"r"""#,
        concat!("r##\"", " \t\u{2003}\n", "\"##"),
    ] {
        let input = format!("#[cfg_attr(test, expect(unused_mut, reason = {reason}))]");
        assert_eq!(
            source_violations(RS, &input),
            [format!(
                "{RS}:1: #[cfg_attr(test,expect(unused_mut,reason={reason}))] without a reason; add reason = \"...\""
            )]
        );
        assert!(source_violations("crates/x/tests/fixtures/y.rs", &input).is_empty());
    }
    for reason in [
        r#""from the wire format""#,
        r#""\\n""#,
        r#"" \x41 ""#,
        r#""\u{0041}""#,
        r##"r#" \t "#"##,
    ] {
        let input = format!("#[expect(unused_mut, reason = {reason})]");
        assert!(source_violations(RS, &input).is_empty(), "{input}");
    }
    assert!(
        source_violations("crates/x/tests/support/mod.rs", "#![allow(dead_code)]\n").is_empty()
    );
    assert!(source_violations("crates/x/tests/fixtures/y.rs", "#![allow(warnings)]\n").is_empty());
    assert_eq!(
        source_violations("crates/x/src/fixture_util.rs", "#[allow(warnings)]\n").len(),
        1
    );

    let listed = "crates/oms-command-panel/src/agy_child_chat.rs";
    let module = "#![cfg_attr(not(test), allow(dead_code))]\n";
    assert!(source_violations(listed, module).is_empty());
    let twice = source_violations(listed, &format!("{module}{module}"));
    assert_eq!(twice.len(), 1);
    assert!(twice[0].starts_with(&format!(
        "{listed}:2: #![cfg_attr(not(test),allow(dead_code))] suppresses"
    )));
    let other = source_violations(listed, "#![allow(dead_code)]\n");
    assert_eq!(other.len(), 2, "{other:#?}");
    assert!(other[0].contains("suppresses lints for the whole module"));
    assert!(other[1].starts_with(&format!("remove {listed} from MODULE_ALLOW_PATHS")));
}

#[test]
fn bash_shellcheck_disables_must_name_codes_outside_strings() {
    let bash = concat!(
        "#!/usr/bin/env bash\n",
        "# shellcheck disable=all\n",
        "  # shellcheck source=lib.sh disable=SC1091\n",
        "# shellcheck source=lib.sh disable=SC1091,all\n",
        "echo '# shellcheck disable=all' \"# shellcheck disable=all\"\n",
        "#\tshellcheck\tdisable=all\n",
        "echo \"x <<EOF y\"\n",
        "printf '%s' '<<X'\n",
        "# shellcheck disable=all\n",
        "X\n",
    );
    let reason = "name the specific SCxxxx codes and the reason";
    assert_eq!(
        source_violations("scripts/lib/z.sh", bash),
        [
            format!("scripts/lib/z.sh:2: # shellcheck disable=all; {reason}"),
            format!("scripts/lib/z.sh:4: # shellcheck disable=SC1091,all; {reason}"),
            format!("scripts/lib/z.sh:6: # shellcheck disable=all; {reason}"),
            format!("scripts/lib/z.sh:9: # shellcheck disable=all; {reason}"),
        ]
    );
    let disable = "# shellcheck disable=all\n";
    let shell = |shebang: &str| source_violations("scripts/oms", &format!("{shebang}\n{disable}"));
    assert_eq!(shell("#!/usr/bin/env bash").len(), 1);
    assert!(shell("#!/usr/bin/env node").is_empty());
}

#[test]
fn native_command_launchers_preserve_route_and_refusal_boundaries() {
    let strict = include_str!("../../../scripts/run.sh");
    let recover = include_str!("../../../scripts/doctor.sh");
    let uninstall = include_str!("../../../scripts/uninstall.sh");
    let hook = include_str!("../../../scripts/command-guard-hook.sh");
    for (path, source) in [
        ("scripts/run.sh", strict),
        ("scripts/doctor.sh", recover),
        ("scripts/uninstall.sh", uninstall),
        ("scripts/command-guard-hook.sh", hook),
    ] {
        assert!(source_violations(path, source).is_empty(), "{path}");
    }
    let rejects = |path: &str, source: &str| {
        let found = source_violations(path, source);
        assert!(
            found
                .iter()
                .any(|message| message.starts_with(&format!("{path}:1: native command launcher"))),
            "{path}: {found:?}"
        );
    };
    for changed in [
        format!("{strict}printf 'extra runtime logic\\n'\n"),
        strict.replace(
            "set -euo pipefail\n",
            "set -euo pipefail\nnode -e 'process.exit(0)'\n",
        ),
        strict.replace("\"run\" \"$@\"", "\"room\" \"$@\""),
        strict.replace("\"$@\"", "\"$1\""),
        strict.replace("\"strict\"", "\"recover\""),
        strict.replace("exit 2", "exit 0"),
        strict.replace("oms_native_launch", "oms_native_route"),
        strict.replace("pwd -P", "pwd"),
        strict.replace("#!/usr/bin/env bash", "#!/usr/bin/env node"),
        "#!/usr/bin/env bash\n# Native OMS entrypoint for run.\nnode runtime.js\n".into(),
    ] {
        rejects("scripts/run.sh", &changed);
    }
    rejects(
        "scripts/doctor.sh",
        &recover.replace("\"recover\"", "\"strict\""),
    );
    rejects(
        "scripts/command-guard-hook.sh",
        &hook.replace("exit 0", "exit 2"),
    );
    rejects("scripts/run.sh", &hook.replace("command-guard-hook", "run"));
    for path in [
        "scripts/new.sh",
        "scripts/new.bash",
        "scripts/new.js",
        "scripts/new.JS",
        "scripts/new.mjs",
        "scripts/new.cjs",
        "scripts/new.py",
        "scripts/new.ts",
        "scripts/new.custom",
        "scripts/new",
    ] {
        rejects(path, "#!/usr/bin/env node\nprocess.exit(0);\n");
    }
    // A new native-only launcher does not need a second public command registry.
    let new = strict
        .replace("for run", "for new-command")
        .replace("\"run\"", "\"new-command\"");
    assert!(source_violations("scripts/new-command.sh", &new).is_empty());
    for path in [
        "scripts/oms",
        "scripts/check.sh",
        "scripts/package-native-release.sh",
        "scripts/lib/helper.sh",
        "tests/helper.sh",
        "templates/helper.sh",
        "plugins/host/extension.js",
    ] {
        assert!(
            source_violations(
                path,
                "#!/usr/bin/env bash\nprintf 'bootstrap or host glue\\n'\n"
            )
            .is_empty(),
            "{path}"
        );
    }
    assert!(source_violations("scripts/README", "Script documentation.\n").is_empty());
    assert!(source_violations("scripts/settings.json", "{}\n").is_empty());
}

#[test]
fn workaround_and_commented_out_code_comments_are_rejected_outside_docs() {
    let rust = concat!(
        "// FIXME: retry\n",
        "const A: &str = \"FIXME\";\n",
        "/// Keeps the todo list sorted; a HACK here is documentation.\n",
        "/// ```\n",
        "/// // FIXME in an example\n",
        "/// let x = 1;\n",
        "/// ```\n",
        "/* line\n",
        "   HACK */\n",
        "fn f() {} // for now\n",
        "// let value = compute();\n",
        "// use original names separately for collision identity.\n",
        "//! Crate HACK docs. /*! XXX */\n",
    );
    let found = source_violations(RS, rust);
    let marker = "comment; fix it now or track it as an issue/plan task and remove the marker";
    assert_eq!(
        found,
        [
            "crates/x/src/y.rs:11: commented-out code; delete it (Git keeps the history) or restore it".to_string(),
            format!("crates/x/src/y.rs:1: FIXME {marker}"),
            format!("crates/x/src/y.rs:9: HACK {marker}"),
            format!("crates/x/src/y.rs:10: \"for now\" {marker}"),
        ]
    );
    let bash = concat!(
        "#!/bin/sh XXX\n",
        "echo \"FIXME\" # HACK trailing notes are not prose\n",
        "   # Remove after the migration\n",
        "# temporary files live under TMPDIR\n",
        "# shellcheck disable=SC2086 # workaround in a directive\n",
        "cat <<-'EOF'\n",
        "# FIXME in heredoc\n",
        "\tEOF\n",
        "echo $(( 1 << n ))\n",
        "# FIXME after the terminator\n",
    );
    assert_eq!(
        source_violations("scripts/lib/z.sh", bash),
        [
            format!("scripts/lib/z.sh:3: \"remove after\" {marker}"),
            format!("scripts/lib/z.sh:10: FIXME {marker}"),
        ]
    );
}

#[test]
fn source_check_scans_untracked_sources_and_the_root_verify_script() {
    let root = std::env::temp_dir().join(format!("oms-migrate-policy-{}", std::process::id()));
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let git = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "--quiet"])
        .status();
    assert!(git.unwrap().success());
    write(".gitignore", "ignored.rs\n");
    write("src/new.rs", "#[allow(clippy::all)]\nfn f() {}\n");
    write("src/fixture_util.rs", "// FIXME\n");
    write("tests/fixtures/sample.rs", "// FIXME\n");
    write("ignored.rs", "// FIXME\n");
    write("scripts/new.js", "#!/usr/bin/env node\nprocess.exit(0);\n");
    write(
        "scripts/new.sh",
        "#!/usr/bin/env bash\nprintf 'new runtime'\n",
    );
    write("scripts/.sh", "echo hidden\n");
    std::os::unix::fs::symlink("missing", root.join("scripts/dangling.sh")).unwrap();
    std::os::unix::fs::symlink("README", root.join("scripts/linked.sh")).unwrap();
    write("scripts/README", "Script documentation.\n");
    write("scripts/settings.json", "{}\n");
    fs::write(root.join("scripts/icon.bin"), [0xff]).unwrap();
    write("scripts/run.sh", include_str!("../../../scripts/run.sh"));
    for path in ["scripts/no-shebang", "scripts/no-shebang.custom"] {
        write(path, "printf 'new runtime'\n");
        fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o700)).unwrap();
    }
    write("verify", "#!/usr/bin/env bash\n# shellcheck disable=all\n");
    write(
        "tools/verify",
        "#!/usr/bin/env bash\n# shellcheck disable=all\n",
    );
    let found = source_check(&root).unwrap();
    let _ = fs::remove_dir_all(&root);
    let found = found
        .into_iter()
        .filter(|line| !line.contains("MODULE_ALLOW_PATHS"))
        .collect::<Vec<_>>();
    assert!(
        found
            .iter()
            .any(|line| line.starts_with("scripts/.sh:1: native command launcher")),
        "{found:#?}"
    );
    for path in ["scripts/dangling.sh", "scripts/linked.sh"] {
        assert!(
            found
                .iter()
                .any(|line| line.starts_with(path) && line.contains("symlink")),
            "{found:#?}"
        );
    }
    let found: Vec<_> = found
        .into_iter()
        .filter(|line| {
            !line.starts_with("scripts/.sh:")
                && !line.starts_with("scripts/dangling.sh:")
                && !line.starts_with("scripts/linked.sh:")
        })
        .collect();
    assert_eq!(found.len(), 7, "{found:#?}");
    assert!(found[0].starts_with("scripts/new.js:1: native command launcher"));
    assert!(found[1].starts_with("scripts/new.sh:1: native command launcher"));
    assert!(found[2].starts_with("scripts/no-shebang:1: native command launcher"));
    assert!(found[3].starts_with("scripts/no-shebang.custom:1: native command launcher"));
    assert!(found[4].starts_with("src/fixture_util.rs:1: FIXME comment"));
    assert!(found[5].starts_with("src/new.rs:1: #[allow(clippy::all)] silences"));
    assert!(found[6].starts_with("verify:2: # shellcheck disable=all;"));
}
