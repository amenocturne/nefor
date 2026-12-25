//! Tool calls of nodes on their way to the gate, and to the files.

use serde_json::{json, Value};

use crate::graph::workers;
use crate::program::Mag;

fn mag(files: bool) -> Mag {
    let args = ["--tool-gate", "gate", "--file-tool-source", "files"];
    Mag::with(&workers(), if files { &args } else { &args[..2] })
}

fn call(name: &str) -> Value {
    json!({"kind": "tool.invoke", "id": "call", "from": "worker", "name": name,
        "invocation": {"run_id": "run", "actor_id": "worker", "capability_id": "call"},
        "args": {"name": name, "args": {"path": "a.txt"}, "allowlist": [name],
            "request_local_tools": ["submit_output"], "approval_policy": "ReadOnly"}})
}

/// The same call as the gate gets it.
fn gated(name: &str) -> Value {
    json!({"kind": "gate.tool.invoke", "id": "call", "from": "worker", "name": name,
        "invocation": {"run_id": "run", "actor_id": "worker", "capability_id": "call"},
        "args": {"path": "a.txt"}, "allowlist": [name],
        "request_local_tools": ["submit_output"], "approval_policy": "ReadOnly"})
}

fn unanswered(id: &str, error: &str) -> Value {
    json!({"kind": "tool.result", "id": id, "unanswered": true, "error": error})
}

fn says(mag: &Mag, from: &str, body: Value, expected: Value) {
    assert_eq!(json!(mag.tell(from, &body)), expected, "{body}");
}

#[test]
fn the_gate_gets_a_call_with_all_that_limits_it() {
    for files in [false, true] {
        let mag = mag(files);
        says(
            &mag,
            "worker",
            call("read_file"),
            json!([gated("read_file")]),
        );
        for kind in ["tool.cancel", "tool.kill"] {
            let expected = json!([{"kind": format!("gate.{kind}"), "id": "call"}]);
            says(
                &mag,
                "worker",
                json!({"kind": kind, "id": "call"}),
                expected,
            );
        }
        let bare =
            json!({"kind": "tool.invoke", "id": "call", "args": {"name": "lookup", "word": "x"}});
        says(
            &mag,
            "worker",
            bare,
            json!([{"kind": "gate.tool.invoke", "id": "call", "name": "lookup",
            "args": {"name": "lookup", "word": "x"}}]),
        );
    }
    let default = Mag::with(&workers(), &[]);
    assert_eq!(
        default.tell("worker", &call("lookup"))[0]["kind"],
        "tool-gate.tool.invoke"
    );
}

/// Such a call has its own endpoint, which checks more than the gate does.
#[test]
fn a_call_of_a_workflow_action_does_not_get_to_the_gate() {
    let mag = mag(false);
    let error = "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint";
    for marker in [json!(true), json!(false), json!(null)] {
        let mut outer = call("read_file");
        outer["workflow_node"] = marker.clone();
        let mut inner = call("read_file");
        inner["args"]["workflow_node"] = marker;
        for marked in [outer, inner] {
            says(&mag, "worker", marked, json!([unanswered("call", error)]));
        }
    }
}

fn file_call(name: &str) -> Value {
    let mut call = call(name);
    call["args"]["file_continuation"] = json!(true);
    call
}

fn prepare(id: &str) -> Value {
    json!({"kind": "files.tool.prepare", "file_approval_id": "call", "id": id})
}

fn allow() -> Value {
    json!({"kind": "tool.file_allowed", "id": "call", "args": {"path": "allowed.txt"}})
}

fn result() -> Value {
    json!({"kind": "tool.result", "id": "call", "result": {}})
}

fn asked(name: &str, number: u64) -> Value {
    let mut request = gated(name);
    request["file_approval"] = json!(number);
    request
}

fn executed(name: &str, number: u64) -> Value {
    json!({"kind": "files.file.execute", "id": "call", "name": name, "from": "worker",
        "invocation": gated(name)["invocation"], "args": {"path": "allowed.txt"},
        "sequence": number, "subscribed": true})
}

#[test]
fn a_call_for_files_goes_on_to_them_once_the_gate_allows_it() {
    let mag = mag(true);
    let nothing = json!([]);
    says(
        &mag,
        "worker",
        file_call("write_file"),
        json!([asked("write_file", 1)]),
    );
    says(
        &mag,
        "worker",
        file_call("write_file"),
        json!([unanswered("call", "invalid file continuation provenance")]),
    );

    says(&mag, "gate", allow(), nothing.clone());
    says(&mag, "someone", prepare("p"), nothing.clone());
    says(&mag, "gate", prepare("call"), nothing.clone());
    says(&mag, "gate", prepare(""), nothing.clone());
    let mut other = prepare("p");
    other["kind"] = json!("someone.tool.prepare");
    says(&mag, "gate", other, nothing.clone());
    says(&mag, "gate", allow(), nothing.clone());

    says(&mag, "gate", prepare("p"), nothing.clone());
    says(&mag, "gate", prepare("later"), nothing.clone());
    says(&mag, "someone", allow(), nothing.clone());
    let mut write = executed("write_file", 1);
    write["preparation_id"] = json!("p");
    says(&mag, "gate", allow(), json!([write]));
    says(&mag, "gate", allow(), nothing.clone());

    says(&mag, "gate", result(), nothing.clone());
    says(
        &mag,
        "worker",
        json!({"kind": "tool.kill", "id": "call"}),
        json!([{"kind": "files.file.detach", "id": "call"}]),
    );

    for number in 2..=3 {
        says(
            &mag,
            "worker",
            file_call("read_file"),
            json!([asked("read_file", number)]),
        );
        says(&mag, "gate", prepare("p"), nothing.clone());
        says(
            &mag,
            "gate",
            allow(),
            json!([executed("read_file", number)]),
        );
        says(&mag, "files", result(), nothing.clone());
    }
}

#[test]
fn a_call_for_files_says_who_makes_it() {
    let mag = mag(true);
    let invalid = json!([unanswered("call", "invalid file continuation provenance")]);
    let refused = |change: &dyn Fn(&mut Value)| {
        let mut call = file_call("read_file");
        change(&mut call);
        says(&mag, "worker", call, invalid.clone());
    };
    refused(&|call| call["invocation"]["capability_id"] = json!("other"));
    refused(&|call| call["invocation"]["actor_id"] = json!("other"));
    refused(&|call| call["from"] = json!("other"));
    refused(&|call| call["name"] = json!("process.exec"));
    refused(&|call| drop(call.as_object_mut().unwrap().remove("invocation")));
    says(
        &mag,
        "worker",
        file_call("read_image"),
        json!([asked("read_image", 1)]),
    );

    let mut plain = call("read_file");
    plain["id"] = json!("plain");
    plain["args"]["file_continuation"] = json!("true");
    let mut request = gated("read_file");
    request["id"] = json!("plain");
    says(&mag, "worker", plain, json!([request]));
}

/// The call may have been allowed already, and then it has a result.
#[test]
fn a_cancelled_call_for_files_goes_on_unless_the_gate_refuses_it() {
    let mag = mag(true);
    let cancel = json!({"kind": "tool.cancel", "id": "call"});
    let passed_on = json!([{"kind": "gate.tool.cancel", "id": "call"}]);
    mag.tell("worker", &file_call("read_file"));
    mag.tell("gate", &prepare("p"));
    says(&mag, "worker", cancel.clone(), passed_on.clone());
    says(&mag, "gate", allow(), json!([executed("read_file", 1)]));
    says(&mag, "worker", cancel, passed_on);
}

/// The gate still decides, so that whoever sees the question sees it closed.
#[test]
fn a_killed_call_for_files_is_run_for_nobody() {
    let mag = mag(true);
    mag.tell("worker", &file_call("read_file"));
    let kill = json!({"kind": "tool.kill", "id": "call"});
    says(
        &mag,
        "worker",
        kill.clone(),
        json!([{"kind": "gate.tool.kill", "id": "call"}]),
    );
    mag.tell("gate", &prepare("p"));
    let mut execute = executed("read_file", 1);
    execute["subscribed"] = json!(false);
    says(&mag, "gate", allow(), json!([execute]));
    says(
        &mag,
        "worker",
        kill,
        json!([{"kind": "gate.tool.kill", "id": "call"}]),
    );
}

const LOST: &str = "Tool service unavailable; outcome may be unknown";

fn lost(actor: &str) -> Value {
    json!({"kind": "mag.tool_dependency_lost", "dependency": actor})
}

fn closed(id: &str) -> Value {
    json!({"kind": "chat.tool.permission_closed", "id": id})
}

#[test]
fn a_lost_gate_ends_the_calls_it_had() {
    let mag = mag(true);
    let named = |mut call: Value, id: &str| {
        call["id"] = json!(id);
        call["invocation"]["capability_id"] = json!(id);
        call
    };
    mag.tell("worker", &named(call("lookup"), "b plain"));
    mag.tell("worker", &named(call("lookup"), "answered"));
    mag.tell(
        "gate",
        &json!({"kind": "tool.result", "id": "answered", "result": {}}),
    );
    mag.tell("worker", &named(call("lookup"), "refused"));
    mag.tell("worker", &json!({"kind": "tool.kill", "id": "refused"}));
    mag.tell("worker", &named(file_call("read_file"), "a file"));
    mag.tell("worker", &named(file_call("read_file"), "c killed"));
    mag.tell("worker", &json!({"kind": "tool.kill", "id": "c killed"}));
    mag.tell("worker", &file_call("read_file"));
    mag.tell("gate", &prepare("p"));
    mag.tell("gate", &allow());
    says(&mag, "engine", lost("someone"), json!([]));
    says(
        &mag,
        "engine",
        lost("gate"),
        json!([
            closed("a file"),
            unanswered("a file", LOST),
            closed("b plain"),
            unanswered("b plain", LOST),
            closed("c killed"),
        ]),
    );
    says(
        &mag,
        "worker",
        call("lookup"),
        json!([unanswered("call", "Tool gate unavailable")]),
    );
}

#[test]
fn lost_files_end_the_calls_that_were_prepared() {
    let mag = mag(true);
    let named = |mut call: Value, id: &str| {
        call["id"] = json!(id);
        call["invocation"]["capability_id"] = json!(id);
        call
    };
    mag.tell("worker", &file_call("read_file"));
    mag.tell("gate", &prepare("p"));
    mag.tell("worker", &named(file_call("read_file"), "asked"));
    mag.tell("worker", &named(call("lookup"), "plain"));
    says(
        &mag,
        "engine",
        lost("files"),
        json!([unanswered("call", LOST)]),
    );
    let mut late = prepare("p");
    late["file_approval_id"] = json!("asked");
    says(
        &mag,
        "gate",
        late.clone(),
        json!([unanswered(
            "asked",
            "File service unavailable before approval"
        )]),
    );
    says(&mag, "gate", late, json!([]));
    assert_eq!(mag.tell("worker", &call("lookup")).len(), 1);
}
