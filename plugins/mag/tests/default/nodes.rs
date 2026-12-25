//! What the program takes as the declaration of a node type.

use std::process::Command;

use serde_json::{json, Value};

use crate::graph::{int, string, IN, OUT};
use crate::program::{Mag, PROGRAM};

/// Why the program does not start with these node types.
fn refusal(nodes: &Value) -> String {
    let file = tempfile::NamedTempFile::new().unwrap();
    serde_json::to_writer(&file, nodes).unwrap();
    let ended = Command::new(PROGRAM)
        .arg("--nodes")
        .arg(file.path())
        .output();
    let ended = ended.unwrap();
    assert_eq!(ended.status.code(), Some(1));
    assert!(ended.stdout.is_empty(), "it is not ready");
    String::from_utf8(ended.stderr).unwrap()
}

fn good() -> Value {
    let string = string();
    json!({
        "name": "node", "run": {"send": "test.work"},
        "params": {"argv": "table", "cwd": "string", "policy": "string"},
        "inputs": {"input": IN}, "outputs": [OUT],
        "semantic": {"input": string, "output": string,
            "inputs": [{"wire": IN, "type": string}], "outputs": [{"wire": OUT, "type": string}]},
        "approval": approval(json!({"kind": "noop"}), json!({"kind": "noop"})),
    })
}

fn approval(permission: Value, judge: Value) -> Value {
    json!({"noun": "test node", "permission": permission, "judge": judge, "cancel": {"kind": "noop"}})
}

fn judge() -> Value {
    json!({"kind": "capability", "tool": "process.exec", "arguments": ["argv", "cwd"], "shown": "argv",
        "runtime_bound": {"argv": ["denied", "nobody can judge it"], "cwd": ["unsure", "it is elsewhere"],
            "policy": "ignored"}})
}

#[test]
fn a_contract_says_what_the_compiler_needs() {
    let mut declaration = good();
    let minimum = json!({"kind": "minimum", "policy": "Default", "reason": "it runs commands"});
    declaration["approval"] = approval(minimum, judge());
    declaration["inputs"] = json!({"b": ["w.B", IN], "a": {"product": ["w.A", "w.B"]}});
    declaration["semantic"]["inputs"] = json!([{"wire": IN, "type": string()},
        {"wire": "w.A", "type": string()}, {"wire": "w.B", "type": int()}]);
    declaration["template"] = json!({"relocations": [{"path": ["cwd"], "shape": "actor_id"}]});
    let mag = Mag::with(&[declaration.clone()], &[]);
    let contracts = mag.hello["factory_contracts"].as_array().unwrap();
    let contract = contracts
        .iter()
        .find(|contract| contract["implementation"] == "node")
        .unwrap();
    assert_eq!(
        *contract,
        json!({
            "identity": "nefor.factory.node", "implementation": "node", "params": declaration["params"],
            "signals": [], "template": declaration["template"],
            "type_scheme": {"variables": [], "inputs": declaration["inputs"],
                "input_tags": ["w.A", "w.B", IN], "outputs": [OUT], "semantic": declaration["semantic"]},
        })
    );
    assert_eq!(
        mag.hello["factory_approvals"]["nefor.factory.node"],
        declaration["approval"]
    );
}

#[test]
fn a_wrong_declaration_keeps_the_program_from_starting() {
    let refused = |change: &dyn Fn(&mut Value), reason: &str| {
        let mut declaration = good();
        change(&mut declaration);
        let error = refusal(&json!([declaration]));
        assert!(
            error.contains("'node'") && error.contains(reason),
            "{reason}: {error}"
        );
    };
    for field in ["inputs", "outputs", "approval"] {
        refused(&|it| drop(it.as_object_mut().unwrap().remove(field)), field);
    }
    for run in [
        json!(null),
        json!({}),
        json!({"send": 42}),
        json!({"send": ""}),
    ] {
        refused(&|it| it["run"] = run.clone(), "");
    }
    refused(&|it| it["identity"] = json!("unqualified"), "qualified");
    refused(
        &|it| it["identity"] = json!("nefor.factory.source"),
        "already registered",
    );
    refused(&|it| it["outputs"] = json!([OUT, "w.More"]), "output wires");
    refused(
        &|it| it["inputs"] = json!({"input": "w.Else"}),
        "input wires",
    );
    let generic = |it: &mut Value| it["type_variables"] = json!(["T"]);
    refused(
        &|it| {
            generic(it);
            it.as_object_mut().unwrap().remove("semantic");
        },
        "semantic",
    );
    refused(
        &|it| {
            generic(it);
            it["semantic"]["outputs"][0]["type"] = json!({"kind": "variable", "name": "R"});
        },
        "variable R",
    );
    refused(
        &|it| it["template"] = json!({"more": 1, "relocations": []}),
        "more",
    );
    let undeclared = json!({"relocations": [], "parameter_equals": {"nowhere": true}});
    refused(
        &|it| it["template"] = undeclared.clone(),
        "parameter_equals",
    );
}

#[test]
fn an_approval_has_to_say_what_a_node_may_do() {
    let noop = json!({"kind": "noop"});
    let refused = |approval: Value, reason: &str| {
        let mut declaration = good();
        declaration["approval"] = approval;
        let error = refusal(&json!([declaration]));
        assert!(error.contains(reason), "{reason}: {error}");
    };
    for field in ["noun", "permission", "judge", "cancel"] {
        let mut without = approval(noop.clone(), noop.clone());
        without.as_object_mut().unwrap().remove(field);
        refused(without, &format!("approval: missing field `{field}`"));
        let mut unknown = approval(noop.clone(), noop.clone());
        unknown[field] = json!({"kind": "whatever"});
        refused(unknown, &format!("approval.{field}"));
    }
    let mut unnamed = approval(noop.clone(), noop.clone());
    unnamed["noun"] = json!("");
    refused(unnamed, "noun");
    let permission = |permission: Value| approval(permission, noop.clone());
    refused(
        permission(json!({"kind": "minimum", "policy": "Default"})),
        "reason",
    );
    refused(
        permission(json!({"kind": "minimum", "policy": "Default", "reason": ""})),
        "reason",
    );
    refused(
        permission(json!({"kind": "minimum", "policy": "Any", "reason": "it may"})),
        "approval.permission",
    );
    refused(
        permission(json!({"kind": "agent", "parameter": "nowhere"})),
        "policy parameter",
    );
    let judged = |field: &str, value: Value| {
        let mut judge = judge();
        judge[field] = value;
        approval(noop.clone(), judge)
    };
    refused(judged("tool", json!("")), "judge");
    refused(judged("arguments", json!([])), "judge");
    refused(judged("arguments", json!(["argv", "argv"])), "arguments");
    refused(judged("arguments", json!(["nowhere"])), "arguments");
    refused(judged("shown", json!("nowhere")), "shown");
    refused(judged("more", json!(1)), "approval.judge");
    let bound = |name: &str, meaning: Value| {
        let mut meanings = judge()["runtime_bound"].clone();
        meanings[name] = meaning;
        judged("runtime_bound", meanings)
    };
    let mut undefined = judge();
    undefined["runtime_bound"]
        .as_object_mut()
        .unwrap()
        .remove("cwd");
    refused(approval(noop.clone(), undefined), "cwd");
    refused(bound("nowhere", json!("ignored")), "runtime_bound");
    for meaning in [
        json!("allowed"),
        json!(["maybe", "why"]),
        json!(["denied"]),
        json!(["unsure", ""]),
        json!(["safe", "a", "b"]),
        json!([]),
    ] {
        refused(bound("cwd", meaning), "runtime_bound");
    }
}

#[test]
fn no_two_node_types_have_one_name() {
    let mut other = good();
    other["name"] = json!("other");
    other["identity"] = json!("nefor.factory.node");
    assert!(refusal(&json!([good(), good()])).contains("\"node\" already registered"));
    assert!(refusal(&json!([good(), other])).contains("already registered"));
    assert!(refusal(&json!({"node": good()})).contains("list"));
}
