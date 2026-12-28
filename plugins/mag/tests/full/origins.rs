//! Compile with the experimental MAG CLI and execute on the ordinary plugin.
use std::{fs, path::PathBuf, process::Command};

use serde_json::{json, Value};

use crate::commands::run_command;
use crate::program::{inputs, repository};
use crate::stage::{Stage, ASKED, SHELL};

fn compile(file: &str) -> Value {
    let mag = PathBuf::from(std::env::var_os("MAG_EXPERIMENT").expect("path to the MAG checkout"));
    let fixtures = repository().join("plugins/mag/tests/fixtures/origins");
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(mag.join("target/debug/mag"));
    command.arg("compile").arg("--source-dir").arg(&fixtures);
    for root in [
        mag.join("lib"),
        fixtures.join("lib"),
        repository().join("mag/lib"),
        repository().join("examples/nefor-agent/mag/lib"),
    ] {
        command.arg("--module-root").arg(root);
    }
    for (name, value) in inputs().as_object().unwrap() {
        let path = dir.path().join(name);
        fs::write(&path, value.to_string()).unwrap();
        command
            .arg("--input")
            .arg(format!("{name}={}", path.display()));
    }
    let artifact = |cmd: &mut Command| {
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "{file}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let normal = artifact(command.arg(file));
    let uncached = artifact(command.args(["--memoized-call-limit", "0"]));
    assert!(normal == uncached, "memoization changed {file}");
    serde_json::from_slice(&normal).unwrap()
}

fn start(program: &Value) -> Stage {
    let stage = Stage::new();
    stage.execute("test", "compare", program, json!({
        "model_snapshot": {"profiles": {"current":{"provider":"mock-provider", "model":"mock-model"}}}
    })).unwrap();
    stage
}

#[test]
#[ignore = "requires MAG_EXPERIMENT with same_origin"]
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
    assert_eq!(calls, ["inspect-0", "inspect-1", "inspect-2"]);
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
#[ignore = "requires MAG_EXPERIMENT with same_origin"]
fn map_distinguishes_fresh_values_from_a_capture() {
    let result = run_uuids("mapped.mag", &["inspect-0", "inspect-1", "inspect-2"]);
    check_outputs(&result[0][0], &result[0][1], &result[1][0], &result[1][1]);
}

#[test]
#[ignore = "requires MAG_EXPERIMENT with same_origin"]
fn only_the_no_op_edit_shares_the_original_command() {
    let result = run_uuids("replace.mag", &["inspect-0", "inspect-2", "inspect-3"]);
    check_outputs(&result[2], &result[3], &result[0], &result[1]);
}

#[test]
#[ignore = "requires MAG_EXPERIMENT with same_origin"]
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
