//! Offline synthetic study. Emits JSON lines, one independent contract per task.
#![forbid(unsafe_code)]
mod fixtures;
use oms_runtime::{
    experiment,
    value::{canonical, from_serde, pick},
};
use serde_json::json;

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let mode = match args.as_slice() {
        [] => "report",
        [option] if matches!(option.as_str(), "--preview" | "--export") => option.as_str(),
        _ => {
            eprintln!("usage: native_study [--preview | --export]");
            std::process::exit(2)
        }
    };
    for task in fixtures::tasks() {
        let contract = fixtures::contract(&task);
        let results = if mode == "--preview" {
            json!({"observations":[],"preview":true})
        } else {
            json!({"observations":fixtures::replay(&task,&contract)})
        };
        let report = experiment::evaluate(
            &from_serde(&contract).unwrap(),
            &from_serde(&results).unwrap(),
        )
        .unwrap();
        if mode == "--export" {
            println!("{}", json!({"contract":contract, "results":results}));
        } else {
            let output = if mode == "report" {
                pick(
                    &report,
                    &["source", "task_category", "contract_digest", "comparisons"],
                )
            } else {
                report
            };
            println!(
                "{}",
                String::from_utf8(canonical(&output).unwrap()).unwrap()
            );
        }
    }
}
