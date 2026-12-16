//! Public synthetic observations exercise the evaluator without launching a provider.
use oms_runtime::{
    experiment,
    value::{from_serde, sha},
};
use serde_json::{Value, json};

pub fn tasks() -> Vec<Value> {
    serde_json::from_str(include_str!("../../../../docs/examples/native-smoke.json")).unwrap()
}

pub fn contract(task: &Value) -> Value {
    let mut smoke: Value = serde_json::from_str(include_str!(
        "../../../../docs/examples/native-collaboration.json"
    ))
    .unwrap();
    smoke["seeds"] = json!([0]);
    smoke["metrics"]["primary"]["name"] = json!("verified_task_success");
    smoke["controlled_variables"]["prompt"] = task["prompt"].clone();
    let controls = &mut smoke["matched_fixture"]["controls"];
    controls["task_digest"] = json!(sha(task["prompt"].as_str().unwrap()));
    controls["task_category"] = task["category"].clone();
    controls["budget_mode"] = json!("equal_total");
    controls["verifier_digest"] = json!(sha(task["check"].as_str().unwrap()));
    controls["require_clean_baseline"] = json!(true);
    controls["phase"] = json!("smoke");
    controls["opportunity_criteria_sha256"] = json!(sha("shared observed events"));
    controls["budgets"]["physical_ms"] = json!(15_000_000);
    smoke
}

pub fn replay(task: &Value, smoke: &Value) -> Vec<Value> {
    let raw = from_serde(smoke).unwrap();
    let validated = experiment::validate(&raw).unwrap();
    assert_eq!(validated.get("matched_fixture").text("source"), "mock");
    let elapsed = task["seconds"].as_u64().unwrap();
    let compacted = task["compacted"].as_bool().unwrap_or(false);
    let mut observations = Vec::new();
    for arm in ["A", "B", "C", "D"] {
        let mut record = json!({
            "contract_digest":validated.text("contract_digest"),"source":"mock","seed":0,"arm":arm,
            "run_id":format!("mock-{}-{arm}",task["check"].as_str().unwrap()),
            "features":{"session":arm!="A","peer":matches!(arm,"C"|"D"),"observer":arm=="D"},
            "controls":smoke["matched_fixture"]["controls"], "outcome":"verified",
            "metrics":{
                "elapsed_seconds":elapsed, "first_compaction_second":compacted.then_some(3600),
                "recovery_attempts":u8::from(compacted), "recovered":u8::from(compacted),
                "human_interventions":0, "collaboration_reinstructions":0, "duplicate_executions":0,
                "runtime_overhead_ms":u8::from(arm!="A") * 3, "first_response_ms":100,
                "verification":true,"regression":false,"primary_provider":"mock-primary",
                "peer_calls":[], "opportunities":[], "providers":{"mock-primary":{
                    "calls":4,"tokens":1200,"cost_usd":0,"physical_ms":elapsed*1000,
                    "input_tokens":1100,"output_tokens":100,"reasoning_tokens":8,
                    "cache_read_tokens":90,"cache_write_tokens":5,"quota_used_percent":7.5
                }}
            }
        });
        if arm == "A" {
            record["oms_surfaces"] = json!({"rules":false,"skills":false,"mcp":false,"hooks":false,"injection":false,"wrapper":false});
        }
        let m = &mut record["metrics"];
        if elapsed > 1800 {
            m["opportunities"] =
                json!([{"second":elapsed-20,"state":if arm=="D" {"applied"} else {"local"}}]);
            if arm == "D" {
                m["peer_calls"] = json!([{"second":elapsed-10,"provider":"mock-peer","quality":"useful","resolved_blockers":1,
                    "basis":"blocker","evidence_sha256":sha("mock test receipt"),"result_used":true}]);
                m["peer_submit_ms"] = json!(2);
                m["peer_result_ms"] = json!(1);
                m["providers"]["mock-peer"] =
                    json!({"calls":1,"tokens":200,"cost_usd":0,"physical_ms":2500});
            }
        }
        let entry = from_serde(&json!({"capture":record,"observations":observations})).unwrap();
        let captured = experiment::evaluate(&raw, &entry).unwrap();
        observations.push(json!({"record":record,"sha256":captured.text("sha256")}));
    }
    observations
}
