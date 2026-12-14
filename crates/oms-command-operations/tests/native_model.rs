#[test]
fn route_family_and_native_effort_validation() {
    use oms_command_operations::native_model::{valid_role_model, validate_effort};
    for (provider, model, effort) in [
        ("codex", "gpt-6.2-sol", "xhigh"),
        ("codex", "gpt-6.2-astra", "ultra"),
        ("claude", "claude-opus-5-6", "max"),
        ("claude", "claude-sonnet-5-6", "xhigh"),
    ] {
        assert!(valid_role_model(provider, model));
        assert!(validate_effort(provider, model, effort).is_ok());
    }
    for model in ["gemini-pro-orchestrator", "gemini-pro-orchestrator-argon"] {
        assert!(validate_effort("antigravity", model, "").is_ok());
        assert!(validate_effort("antigravity", model, "high").is_err());
    }
    for (model, effort, ok) in [
        ("gemini-4-carbon", "high", true),
        ("gemini-4-neon", "xhigh", true),
        ("gemini-4-neon", "max", false),
        ("gemini-4-neon", "ultra", false),
        ("gemini-4-neon-high", "max", false),
        ("gemini-4-neon-high", "ultra", false),
        ("gemini-4-hydrogen", "xhigh", true),
        ("gemini-4-hydrogen", "max", false),
        ("gemini-4-hydrogen", "ultra", false),
        ("gemini-4-high", "high", false),
    ] {
        assert_eq!(
            valid_role_model("antigravity", model)
                && validate_effort("antigravity", model, effort).is_ok(),
            ok,
            "{model} {effort}"
        );
    }
    for alias in ["opus", "sonnet", "fable", "haiku"] {
        assert_eq!(
            oms_command_operations::native_model::route_family("claude", alias),
            Some((alias.to_owned(), vec![u64::MAX]))
        );
        assert!(oms_command_operations::native_model::valid_role_model(
            "claude", alias
        ));
    }
    assert_eq!(
        oms_command_operations::native_model::route_family("antigravity", "gemini-4-carbon"),
        Some(("carbon".to_owned(), vec![4]))
    );
    assert_eq!(
        oms_command_operations::native_model::route_family("antigravity", "gemini-4-carbon-high"),
        Some(("carbon-high".to_owned(), vec![4]))
    );
    assert_eq!(
        oms_command_operations::native_model::route_family("antigravity", "gemini-4-high"),
        None
    );
}

#[test]
fn agy_catalog_row_parses_selector_base_effort_and_label() {
    use oms_command_operations::native_model::{
        AgyCatalogRow, agy_catalog_row, agy_catalog_selector,
    };

    assert_eq!(
        agy_catalog_row("gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)"),
        Some(AgyCatalogRow {
            selector: "gemini-4-neon-xhigh",
            base_model: "gemini-4-neon",
            effort: Some("xhigh"),
            label: Some("Gemini 4 Neon (XHigh)"),
        })
    );
    assert_eq!(
        agy_catalog_row("gpt-oss-120b-medium\tGPT-OSS 120B (Medium)"),
        Some(AgyCatalogRow {
            selector: "gpt-oss-120b-medium",
            base_model: "gpt-oss-120b",
            effort: Some("medium"),
            label: Some("GPT-OSS 120B (Medium)"),
        })
    );
    assert_eq!(
        agy_catalog_row("gemini-pro-orchestrator-neon\tOrchestrator (Neon)"),
        Some(AgyCatalogRow {
            selector: "gemini-pro-orchestrator-neon",
            base_model: "gemini-pro-orchestrator-neon",
            effort: None,
            label: Some("Orchestrator (Neon)"),
        })
    );
    assert_eq!(
        agy_catalog_row("gemini-pro-orchestrator\tOrchestrator (Carbon)"),
        Some(AgyCatalogRow {
            selector: "gemini-pro-orchestrator",
            base_model: "gemini-pro-orchestrator",
            effort: None,
            label: Some("Orchestrator (Carbon)"),
        })
    );
    // Label must agree in parenthesised form; bare selectors and non-matching labels keep effort None.
    assert_eq!(
        agy_catalog_row("qwen-3-max\tQwen 3 Max"),
        Some(AgyCatalogRow {
            selector: "qwen-3-max",
            base_model: "qwen-3-max",
            effort: None,
            label: Some("Qwen 3 Max"),
        })
    );
    assert_eq!(
        agy_catalog_row("gemini-4-carbon-high\tGemini 4 Carbon (Medium)"),
        Some(AgyCatalogRow {
            selector: "gemini-4-carbon-high",
            base_model: "gemini-4-carbon-high",
            effort: None,
            label: Some("Gemini 4 Carbon (Medium)"),
        })
    );
    assert_eq!(
        agy_catalog_row("gemini-4-oxygen-low"),
        Some(AgyCatalogRow {
            selector: "gemini-4-oxygen-low",
            base_model: "gemini-4-oxygen-low",
            effort: None,
            label: None,
        })
    );
    assert_eq!(
        agy_catalog_selector("gemini-4-carbon-high\tGemini 4 Carbon (High)"),
        Some("gemini-4-carbon-high")
    );
    for invalid in [
        "",
        "Fetching available models...",
        "gemini-4-bogus-high\twrong\tlabel",
        "gemini-4-malformed-high\t",
        "gemini-4-malformed-high\t   ",
    ] {
        assert_eq!(agy_catalog_row(invalid), None, "{invalid}");
        assert_eq!(agy_catalog_selector(invalid), None, "{invalid}");
    }
}

#[test]
fn agy_selector_derives_base_plus_effort_and_preserves_fixed_and_suffixed() {
    use oms_command_operations::native_model::{
        agy_base_model, agy_selector, is_agy_suffixed_selector,
    };

    assert_eq!(
        agy_selector("gemini-4-carbon", "high"),
        "gemini-4-carbon-high"
    );
    assert_eq!(
        agy_selector("gemini-4-neon", "xhigh"),
        "gemini-4-neon-xhigh"
    );
    assert_eq!(
        agy_selector("gemini-4-carbon-high", "high"),
        "gemini-4-carbon-high"
    );
    assert_eq!(
        agy_selector("gemini-4-carbon-high", "low"),
        "gemini-4-carbon-high"
    );
    assert_eq!(
        agy_selector("gemini-pro-orchestrator", ""),
        "gemini-pro-orchestrator"
    );
    assert_eq!(
        agy_selector("gemini-pro-orchestrator", "high"),
        "gemini-pro-orchestrator"
    );
    assert_eq!(
        agy_selector("gemini-pro-orchestrator-argon", "high"),
        "gemini-pro-orchestrator-argon"
    );
    assert_eq!(agy_selector("gemini-4-carbon", ""), "gemini-4-carbon");
    assert_eq!(agy_selector("gemini-4-carbon", "auto"), "gemini-4-carbon");
    assert_eq!(agy_selector("provider-default", "high"), "provider-default");
    assert!(is_agy_suffixed_selector("gemini-4-carbon-high"));
    assert!(!is_agy_suffixed_selector("gemini-4-carbon"));
    assert!(!is_agy_suffixed_selector("-high"));
    assert_eq!(agy_base_model("gemini-4-carbon-high"), "gemini-4-carbon");
    assert_eq!(agy_base_model("gemini-4-carbon"), "gemini-4-carbon");
}
