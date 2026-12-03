use super::*;

#[test]
fn redaction_preserves_python_codepoints_and_exact_numbers() {
    let raw =
        crate::json::from_str(r#"{"hide\ud800":{"n":18446744073709551616,"s":"hide\udcff"}}"#)
            .unwrap();
    assert!(contains_text(&raw, "hide"));
    assert!(!contains_text(&raw, "missing"));
    assert!(contains_text(&raw, ""));
    let unchanged = redact_json(&raw, "");
    assert!(oms_json::ordered_values_equal(&raw, &unchanged));
    let clean = redact_json(&raw, "hide");
    let entries = clean.as_object().unwrap().as_slice();
    assert_eq!(entries[0].0.codepoints().last(), Some(&0xd800));
    assert!(!contains_text(&clean, "hide"));
    assert!(contains_text(&clean, "[REDACTED]"));
    assert_eq!(
        entries[0]
            .1
            .get("n")
            .unwrap()
            .as_integer()
            .unwrap()
            .as_decimal(),
        "18446744073709551616"
    );
    assert_eq!(
        entries[0]
            .1
            .get("s")
            .unwrap()
            .as_string()
            .unwrap()
            .codepoints()
            .last(),
        Some(&0xdcff)
    );
}

#[test]
fn deep_redaction_uses_bounded_cloning_and_iterative_walks() {
    let source = format!("{}\"hide\"{}", "[".repeat(1024), "]".repeat(1024));
    let raw = crate::json::from_str(&source).unwrap();
    assert!(contains_text(&raw, "hide"));
    let clean = redact_json(&raw, "hide");
    assert!(!contains_text(&clean, "hide"));
    assert!(contains_text(&clean, "[REDACTED]"));
}

#[test]
fn retry_counter_stays_exact_while_scheduling_is_capped() {
    let (first, schedule) = increment_retry_attempts(None).unwrap();
    assert_eq!(first.as_integer().unwrap().as_decimal(), "1");
    assert_eq!(schedule, 1);
    for (before, after, schedule) in [
        ("0", "1", 1),
        ("-1", "1", 1),
        ("1", "2", 2),
        ("18446744073709551615", "18446744073709551616", u64::MAX),
        ("999999999999999999999", "1000000000000000000000", u64::MAX),
    ] {
        let previous = Value::integer(before).unwrap();
        let (exact, actual) = increment_retry_attempts(previous.as_integer()).unwrap();
        assert_eq!(exact.as_integer().unwrap().as_decimal(), after);
        assert_eq!(actual, schedule);
    }
    let previous = Value::integer(&format!("1{}", "0".repeat(4299))).unwrap();
    let (next, _) = increment_retry_attempts(previous.as_integer()).unwrap();
    assert_eq!(next.as_integer().unwrap().digit_len(), 4300);
    let previous = Value::integer(&"9".repeat(4300)).unwrap();
    assert!(increment_retry_attempts(previous.as_integer()).is_err());
    assert!(crate::json::from_str("01").is_err());
}

#[test]
fn request_property_numbers_do_not_pass_through_serde() {
    let schema = TargetSchema {
        is_data_source: true,
        target_id: "target".into(),
        key_prop: "key".into(),
        hash_prop: "hash".into(),
        title_prop: "title".into(),
        project_prop: None,
        kind_prop: None,
        period_prop: None,
        blocker_prop: None,
        sessions_prop: None,
        commits_prop: Some(("commits".into(), "number".into())),
        verified_prop: None,
    };
    for number in ["18446744073709551616", "-9223372036854775809", "1.0"] {
        let aggregates = crate::json::from_str(&format!(r#"{{"commits":{number}}}"#)).unwrap();
        let properties = build_page_properties(
            &schema,
            "key",
            "title",
            None,
            "daily",
            "2026-07-31",
            "project",
            false,
            &aggregates,
        );
        let encoded = crate::sanitize::canonical_json_bytes(&properties).unwrap();
        let replay = crate::json::from_slice(&encoded).unwrap();
        let actual = replay.at("commits").at("number");
        assert!(oms_json::ordered_values_equal(
            actual,
            aggregates.at("commits")
        ));
    }
}

fn planner_inputs(hashes: &[&str]) -> (Vec<RecordedBlock>, Vec<ListedChild>) {
    let recorded: Vec<_> = hashes
        .iter()
        .enumerate()
        .map(|(i, hash)| RecordedBlock {
            id: format!("id{i}"),
            hash: (*hash).into(),
            edited: format!("edit{i}"),
        })
        .collect();
    let listed = recorded
        .iter()
        .map(|block| ListedChild {
            id: block.id.clone(),
            edited: block.edited.clone(),
        })
        .collect();
    (recorded, listed)
}

#[test]
fn planner_covers_changes_and_duplicates() {
    let (old, listed) = planner_inputs(&["a", "b", "c"]);
    let plan = |hashes: &[&str]| {
        plan_block_sync(
            &old,
            &listed,
            &hashes.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(),
        )
        .unwrap()
    };
    assert_eq!(plan(&["a", "b", "c"]).inserts.len(), 0);
    assert!(plan(&["a", "b", "c"]).deletes.is_empty());
    let middle = plan(&["a", "x", "c"]);
    assert_eq!(middle.deletes, ["id1"]);
    assert_eq!(
        middle.inserts,
        [InsertionRun {
            range: 1..2,
            anchor: Some("id0".into())
        }]
    );
    assert_eq!(
        plan(&["x", "a", "b", "c"]).inserts,
        [InsertionRun {
            range: 0..1,
            anchor: None
        }]
    );
    assert_eq!(
        plan(&["a", "b", "c", "x"]).inserts,
        [InsertionRun {
            range: 3..4,
            anchor: Some("id2".into())
        }]
    );
    let mut long = vec!["a"];
    long.extend(std::iter::repeat_n("x", 101));
    long.extend(["b", "c"]);
    assert_eq!(
        plan(&long).inserts,
        [InsertionRun {
            range: 1..102,
            anchor: Some("id0".into())
        }]
    );
    let (old, listed) = planner_inputs(&["a", "d", "a", "d"]);
    let hashes: Vec<String> = ["d", "a", "d", "a"].iter().map(|s| (*s).into()).collect();
    let result = plan_block_sync(&old, &listed, &hashes).unwrap();
    let mut reconstructed: Vec<Option<String>> = vec![None; hashes.len()];
    for (i, j) in result.kept {
        reconstructed[j] = Some(old[i].hash.clone());
    }
    for run in result.inserts {
        for j in run.range {
            reconstructed[j] = Some(hashes[j].clone());
        }
    }
    assert_eq!(
        reconstructed,
        hashes.into_iter().map(Some).collect::<Vec<_>>()
    );
}

#[test]
fn planner_rejects_remote_changes() {
    let (old, mut listed) = planner_inputs(&["a", "b"]);
    let hashes = vec!["a".into(), "b".into()];
    listed[0].id = "other".into();
    assert!(plan_block_sync(&old, &listed, &hashes).is_none());
    listed[0].id = old[0].id.clone();
    listed[1].edited = "other".into();
    assert!(plan_block_sync(&old, &listed, &hashes).is_none());
}

#[test]
fn executor_positions_chunks_and_deletes_after_inserts() {
    let mut lines = vec!["- first".to_string()];
    lines.extend((0..101).map(|i| format!("- added {i}")));
    lines.push("- last".into());
    let markdown = lines.join("\n");
    let children = markdown_to_notion_blocks(&markdown);
    assert_eq!(children.len(), 103);
    let hash = |value: &Value| {
        crate::sanitize::sha256_hex(&crate::sanitize::canonical_json_bytes(value).unwrap())[..16]
            .to_string()
    };
    let old = vec![
        RecordedBlock {
            id: "first".into(),
            hash: hash(&children[0]),
            edited: "old".into(),
        },
        RecordedBlock {
            id: "stale".into(),
            hash: "stale".into(),
            edited: "old".into(),
        },
        RecordedBlock {
            id: "last".into(),
            hash: hash(&children[102]),
            edited: "old".into(),
        },
    ];
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let listed = crate::json::json!({"results":[{"id":"first","last_edited_time":"old"},{"id":"stale","last_edited_time":"old"},{"id":"last","last_edited_time":"old"}]});
    let settings = NotionSettings {
        timeout_seconds: 1.0,
        ..Default::default()
    };
    let exporter = NotionExporter {
        transport: LiveTransport::Test {
            api_version: NOTION_API_VERSION.into(),
            state: TestTransport {
                calls: calls.clone(),
                listed: std::rc::Rc::new(listed),
                interrupt_after_create: false,
            },
        },
        settings,
        timeout: 1.0,
        max_attempts: 1,
        budget_seconds: 30.0,
        started: Instant::now(),
        schema_cache: std::cell::RefCell::new(None),
    };
    let schema = TargetSchema {
        is_data_source: true,
        target_id: "target".into(),
        key_prop: "key".into(),
        hash_prop: "hash".into(),
        title_prop: "title".into(),
        project_prop: None,
        kind_prop: None,
        period_prop: None,
        blocker_prop: None,
        sessions_prop: None,
        commits_prop: None,
        verified_prop: None,
    };
    let (_, result) = exporter
        .upsert(
            &schema,
            "key",
            "title",
            "hash",
            &markdown,
            "daily",
            "period",
            "project",
            false,
            &crate::json::json!({}),
            Some("page"),
            Some(&old),
            true,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result.len(), 103);
    let calls = calls.borrow();
    assert_eq!(
        calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
        ["GET", "PATCH", "PATCH", "DELETE", "PATCH"]
    );
    let first = calls[1].2.as_ref().unwrap();
    let second = calls[2].2.as_ref().unwrap();
    assert_eq!(first.at("children").as_array().unwrap().len(), 100);
    assert_eq!(second.at("children").as_array().unwrap().len(), 1);
    assert_eq!(
        first
            .pointer("/position/after_block/id")
            .and_then(Value::as_str)
            .as_deref(),
        Some("first")
    );
    assert_eq!(
        second
            .pointer("/position/after_block/id")
            .and_then(Value::as_str)
            .as_deref(),
        Some("new2_99")
    );
    assert_eq!(calls[3].1, "/v1/blocks/stale");
}

#[test]
fn prune_closed_blocks_only_when_present() {
    let mut state = crate::json::json!({"summaries": {
        "closed": {"kind":"daily", "period":"2026-01-01", "blocks": []},
        "open": {"kind":"daily", "period":"2026-01-02", "blocks": []},
        "weekly": {"kind":"weekly", "period":"2026-W01", "blocks": []}
    }});
    assert!(prune_closed_blocks(&mut state, "2026-01-02", "2026-W01"));
    assert!(state.at("summaries").at("closed").get("blocks").is_none());
    assert!(state.at("summaries").at("open").get("blocks").is_some());
    assert!(state.at("summaries").at("weekly").get("blocks").is_some());
    assert!(!prune_closed_blocks(&mut state, "2026-01-02", "2026-W01"));
}

#[test]
fn create_records_only_when_requested_and_keeps_id_on_interruption() {
    for (record, markdown, interrupt) in [
        (false, "hello", false),
        (true, "", false),
        (true, "hello", true),
    ] {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let exporter = NotionExporter {
            transport: LiveTransport::Test {
                api_version: NOTION_API_VERSION.into(),
                state: TestTransport {
                    calls: calls.clone(),
                    listed: std::rc::Rc::new(crate::json::json!({"results":[]})),
                    interrupt_after_create: interrupt,
                },
            },
            settings: NotionSettings {
                timeout_seconds: 1.0,
                ..Default::default()
            },
            timeout: 1.0,
            max_attempts: 1,
            budget_seconds: 30.0,
            started: Instant::now(),
            schema_cache: std::cell::RefCell::new(None),
        };
        let schema = TargetSchema {
            is_data_source: true,
            target_id: "target".into(),
            key_prop: "key".into(),
            hash_prop: "hash".into(),
            title_prop: "title".into(),
            project_prop: None,
            kind_prop: None,
            period_prop: None,
            blocker_prop: None,
            sessions_prop: None,
            commits_prop: None,
            verified_prop: None,
        };
        let (page, blocks) = exporter
            .upsert(
                &schema,
                "key",
                "title",
                "hash",
                markdown,
                "daily",
                "period",
                "project",
                false,
                &crate::json::json!({}),
                None,
                None,
                record,
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(page, "created");
        assert!(blocks.is_empty());
        assert!(!calls.borrow().iter().any(|call| call.0 == "GET"));
    }
}

#[test]
fn append_results_take_leading_rows_and_check_types() {
    let children = [
        crate::json::json!({"type":"paragraph"}),
        crate::json::json!({"type":"heading_2"}),
    ];
    let hashes = vec!["a".to_string(), "b".to_string()];
    let row =
        |id: &str, kind: &str| crate::json::json!({"id":id,"type":kind,"last_edited_time":"t"});
    let response = crate::json::json!({"results":[row("x","paragraph"),row("y","heading_2"),row("z","toggle")]});
    let recorded = recorded_from_results(&response, &children, &hashes, true).unwrap();
    assert_eq!(
        recorded.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
        ["x", "y"]
    );
    let swapped = crate::json::json!({"results":[row("y","heading_2"),row("x","paragraph")]});
    assert!(recorded_from_results(&swapped, &children, &hashes, true).is_none());
    let short = crate::json::json!({"results":[row("x","paragraph")]});
    assert!(recorded_from_results(&short, &children, &hashes, true).is_none());
    assert!(recorded_from_results(&response, &children, &hashes, false).is_none());
    let exact = crate::json::json!({"results":[row("x","paragraph"),row("y","heading_2")]});
    assert_eq!(
        recorded_from_results(&exact, &children, &hashes, false).map(|r| r.len()),
        Some(2)
    );
}
