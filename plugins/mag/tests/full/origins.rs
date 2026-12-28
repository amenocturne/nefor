//! References share the same work with or without compiler memoization.
use mag::{CompilerLimits, CompilerOptions, FileCompileRequest};
use serde_json::{json, Value};

use crate::commands::run_command;
use crate::program::{inputs, module_roots, repository};
use crate::stage::{Stage, ASKED, SHELL};

fn compile(file: &str) -> Value {
    let fixtures = repository().join("plugins/mag/tests/fixtures/origins");
    let [core, nefor, example] = module_roots();
    let roots = [core, fixtures.join("lib"), nefor, example];
    let artifact = |options| {
        let request = FileCompileRequest {
            source_dir: &fixtures,
            entry: file,
            inputs: inputs(),
            module_roots: &roots,
            options,
        };
        mag::compile_file(request, None).unwrap_or_else(|error| panic!("{file}: {error}"))
    };
    let normal = artifact(CompilerOptions::default());
    let uncached = artifact(CompilerOptions {
        limits: CompilerLimits {
            memoized_calls: 0,
            ..CompilerLimits::default()
        },
    });
    assert!(
        serde_json::to_vec(&normal).unwrap() == serde_json::to_vec(&uncached).unwrap(),
        "memoization changed {file}"
    );
    normal
}

fn start(program: &Value) -> Stage {
    let stage = Stage::new();
    stage.execute("test", "compare", program, json!({
        "model_snapshot": {"profiles": {"current":{"provider":"mock-provider", "model":"mock-model"}}}
    })).unwrap();
    stage
}

#[test]
fn two_comparisons_share_one_command() {
    let program = compile("shared-b.mag");
    let stage = start(&program);
    let mut calls = Vec::new();
    let mut comparisons = Vec::new();
    loop {
        let events = stage.drain();
        if events.is_empty() {
            break;
        }
        for event in events {
            if event["kind"] == SHELL {
                calls.push(event["node_id"].as_str().unwrap().to_owned());
                run_command(&stage, &event);
            } else if event["kind"] == ASKED {
                let prompt = event["messages"][0]["content"].as_str().unwrap();
                let pair = serde_json::from_str::<Value>(prompt).unwrap()["value"].clone();
                let text = format!(
                    "{}{}",
                    pair[0]["stdout"].as_str().unwrap(),
                    pair[1]["stdout"].as_str().unwrap()
                );
                assert!(event["conversation_id"]
                    .as_str()
                    .unwrap()
                    .contains(&text.to_lowercase()));
                stage.say(&event, &text);
                comparisons.push(text);
            }
        }
    }
    calls.sort();
    comparisons.sort();
    assert_eq!(calls, ["ab/a", "b", "bc/c"]);
    assert_eq!(comparisons, ["AB", "BC"]);
    let result = stage.result("compare");
    assert_eq!(
        result["value"],
        json!([
            {"constructor":"Ok","value":"AB"},
            {"constructor":"Ok","value":"BC"}
        ])
    );
}

fn run_uuids(file: &str, expected: &[&str]) -> Value {
    let stage = start(&compile(file));
    let mut calls = Vec::new();
    for event in stage.drain().iter().filter(|e| e["kind"] == SHELL) {
        calls.push(event["node_id"].as_str().unwrap().to_owned());
        run_command(&stage, event);
    }
    calls.sort();
    assert_eq!(calls, expected);
    assert!(!stage.drain().iter().any(|e| e["kind"] == SHELL));
    stage.result("compare")["value"].clone()
}

fn check_outputs(a: &Value, b: &Value, c: &Value, d: &Value) {
    let [a, b, c, d] = [a, b, c, d].map(|result| result["stdout"].as_str().unwrap().trim());
    println!("fresh: [{a}, {b}], shared: [{c}, {d}]");
    assert_eq!(c, d);
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_ne!(b, c);
}

#[test]
fn map_distinguishes_fresh_values_from_a_capture() {
    let result = run_uuids("mapped.mag", &["a/scan", "b", "c/scan"]);
    check_outputs(&result[0][0], &result[0][1], &result[1][0], &result[1][1]);
}

#[test]
fn only_the_no_op_edit_shares_the_original_command() {
    let result = run_uuids("replace.mag", &["inspect-0", "inspect-2", "inspect-3"]);
    check_outputs(&result[2], &result[3], &result[0], &result[1]);
}

#[test]
fn nested_edits_preserve_the_untouched_values() {
    let result = compile("edits.mag");
    assert_eq!(result["mode"], json!({"constructor":"Fast", "value":null}));
    for field in [
        "changed_path",
        "untouched",
        "same_mode",
        "same_model",
        "undo",
        "split",
        "returned",
        "fresh_calls",
        "shared_calls",
    ] {
        assert_eq!(result[field], true, "{field}");
    }
}
