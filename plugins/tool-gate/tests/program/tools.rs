//! Which tools there are, and who may call them.

use serde_json::{json, Value};

use crate::gate::{error, invoke, native, tool, with, Gate};

fn names(registered: &Value) -> Vec<&str> {
    let tools = registered["tools"].as_array().unwrap().iter();
    tools.map(|tool| tool["name"].as_str().unwrap()).collect()
}

#[test]
fn a_list_says_who_has_a_tool_and_keeps_workflow_steps_apart() {
    let mut gate = Gate::new(&[]);
    let descriptions = |value| with(tool("write_file"), "policy_descriptions", value);
    let step = with(tool("run_step"), "workflow_only", json!(true));
    // What the gate doesn't know isn't published.
    let private = with(tool("read_file"), "context", json!({"folders": ["path"]}));
    let described = descriptions(json!({"ReadOnly": "No."}));
    let published = |name| {
        let tool = with(tool(name), "owner", json!("files"));
        with(tool, "execution", json!({"kind": "routed"}))
    };
    let described_published = with(
        published("write_file"),
        "policy_descriptions",
        json!({"ReadOnly": "No."}),
    );
    assert_eq!(
        gate.advertise("files", json!([described, step, private])),
        json!({
            "kind": "tool.register",
            "tools": [published("read_file"), described_published],
            "workflow_actions": ["run_step"],
        })
    );

    let search = with(tool("web_search"), "execution", native("chatgpt"));
    let registered = gate.advertise("chatgpt", json!([search]));
    assert_eq!(registered["tools"][1]["execution"], native("chatgpt"));

    // A new list of a source replaces its old one, and no other.
    let least = json!([{"name": "least", "display": {}}, descriptions(json!({}))]);
    let replaced = gate.advertise("files", least);
    assert_eq!(names(&replaced), ["least", "web_search", "write_file"]);
    assert!(replaced.get("workflow_actions").is_none());
    assert_eq!(
        replaced["tools"][0],
        json!({"name": "least", "owner": "files", "description": "", "parameters": {},
            "display": {}, "execution": {"kind": "routed"}})
    );
    assert!(replaced["tools"][2].get("policy_descriptions").is_none());
    assert_eq!(names(&gate.advertise("files", json!([]))), ["web_search"]);
    let no_list = json!({"kind": "tool-gate.tools.advertise", "source": "chatgpt"});
    assert!(gate.tell("chatgpt", &no_list).is_empty());
    assert_eq!(names(&gate.advertise("new", json!([]))), ["web_search"]);
}

#[test]
fn a_list_with_a_mistake_is_reported_and_changes_nothing() {
    let mut gate = Gate::with_tools(&[]);
    let before = gate.advertise("nobody", json!([]));
    let mut refused = |source: &str, tools: Value, message: &str| {
        let error = gate.advertise(source, tools);
        assert_eq!(error["kind"], "tool-gate.advertise_error");
        assert_eq!(error["source"], source.trim());
        assert_eq!(error["message"], message);
        assert_eq!(gate.advertise("nobody", json!([])), before, "{message}");
    };
    refused(" ", json!([tool("x")]), "source must be a non-empty string");
    for (owner, name) in [("files", "write_file"), ("steps", "run_step")] {
        let message =
            format!("duplicate tool name `{name}` advertised by sources `{owner}` and `other`");
        refused("other", json!([tool(name)]), &message);
    }
    let twice = "duplicate tool name `x` advertised more than once by source `files`";
    refused("files", json!([tool("x"), tool("x")]), twice);
    for name in ["", " "] {
        let tools = json!([tool("fine"), tool(name)]);
        refused("files", tools, "tool name must be a non-empty string");
    }
    let no_display = json!([{"name": "x"}]);
    refused("files", no_display, "tool missing display contract: x");

    let mut refused = |field: &str, value: Value, message: &str| {
        let tools = json!([tool("fine"), with(tool("x"), field, value)]);
        refused("files", tools, message);
    };
    for execution in [
        json!("routed"),
        json!({"kind": "future"}),
        json!({"kind": "routed", "provider": "files"}),
        json!({"kind": "provider_native"}),
        native("other"),
    ] {
        let message = r#"invalid execution for x: it must be {"kind":"routed"} or {"kind":"provider_native","provider":"files"}"#;
        refused("execution", execution, message);
    }
    for descriptions in [
        json!("text"),
        json!({"Rules": "x"}),
        json!({"ReadOnly": ""}),
    ] {
        let message = "invalid policy_descriptions for x: it must have texts by approval policy, `ReadOnly` or `Default`";
        refused("policy_descriptions", descriptions, message);
    }
    for value in [json!(false), Value::Null] {
        let message = "workflow_only for `x` must be true when present";
        refused("workflow_only", value, message);
    }
    let step = with(tool("x"), "workflow_only", json!(true));
    let native_step = with(step, "execution", native("files"));
    assert_eq!(
        gate.advertise("files", json!([native_step]))["message"],
        "workflow_only tool `x` must use routed execution"
    );
}

/// The caller learns which tools it can call, in the order its model was offered them, and
/// never whether another tool exists. No mode changes that.
#[test]
fn a_tool_the_caller_cannot_use_is_refused_before_anyone_hears_of_the_call() {
    for mode in ["safe", "auto", "yolo"] {
        let mut gate = Gate::in_mode(mode);
        let mut refused = |name: &str, says: Value, message: &str| {
            let mut call = invoke("a", name, "Default");
            let says = says.as_object().unwrap().clone();
            call.as_object_mut().unwrap().extend(says);
            assert_eq!(gate.call(&call), error("a", message), "{mode}");
        };
        let mut unknown = |name: &str, says: Value, rest: &str| {
            refused(name, says, &format!("unknown tool `{name}`; {rest}"));
        };
        let all = "available tools: mag-apply, read_file, web_search, write_file";
        unknown("bash", json!({}), all);
        unknown("run_step", json!({}), all);
        // Nobody advertises `bash`, so the model was never offered it.
        let allowlist = ["write_file", "bash", "read_file", "write_file"];
        let offered = "available tools: write_file, read_file";
        unknown("bash", json!({"allowlist": allowlist}), offered);
        let own = ["write_output", "submit_output"];
        let says = json!({"allowlist": ["write_file"], "request_local_tools": own});
        let offered = "available tools: write_file, write_output, submit_output";
        unknown("mag-apply", says, offered);
        for (name, allowlist) in [("read_file", json!([])), ("run_step", json!(["run_step"]))] {
            unknown(
                name,
                json!({"allowlist": allowlist}),
                "no tools are available",
            );
        }

        for says in [json!({}), json!({"allowlist": ["web_search"]})] {
            let message = "tool `web_search` is provider-native to `chatgpt` and cannot be invoked through tool-gate";
            refused("web_search", says, message);
        }
        for (field, value) in [
            ("allowlist", json!(["read_file", 7])),
            ("allowlist", json!("read_file")),
            ("request_local_tools", json!("x")),
        ] {
            let message = format!(
                "tool.invoke field `{field}` must be an array containing only tool-name strings"
            );
            refused("read_file", with(json!({}), field, value), &message);
        }
    }
}
