use serde_json::{json, Value};

use super::*;

/// A gate whose registry holds one tool of every kind.
fn gate_with(deny: &[&str], file_source: Option<&str>) -> Gate {
    let denied = deny.iter().map(|name| (*name).to_owned()).collect();
    let mut gate = Gate::new(Calls::new(denied, file_source.map(str::to_owned)));
    for (source, tools) in [
        ("files", json!([tool("write_file"), tool("read_file")])),
        ("lead-workflow", json!([tool("mag-apply")])),
        (
            "steps",
            json!([with(tool("run_step"), "workflow_only", json!(true))]),
        ),
        (
            "chatgpt",
            json!([with(
                tool("web_search"),
                "execution",
                json!({ "kind": "provider_native", "provider": "chatgpt" })
            )]),
        ),
    ] {
        assert_eq!(advertise(&mut gate, source, tools)["kind"], "tool.register");
    }
    gate
}

fn gate() -> Gate {
    gate_with(&[], None)
}

fn tool(name: &str) -> Value {
    json!({ "name": name, "description": "", "parameters": {}, "display": { "compact": {} } })
}

fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

fn advertise(gate: &mut Gate, source: &str, tools: Value) -> Value {
    let body = json!({ "kind": "tool-gate.tools.advertise", "source": source, "tools": tools });
    one(gate.receive(source, &body))
}

fn set_mode(gate: &mut Gate, mode: &str) -> Vec<Value> {
    gate.receive(
        "nefor-tui",
        &json!({ "kind": "tool-gate.set_mode", "mode": mode }),
    )
}

fn invoke(id: &str, name: &str, policy: &str) -> Value {
    json!({
        "kind": "tool-gate.tool.invoke", "id": id, "from": "worker", "name": name,
        "args": { "path": "x" }, "approval_policy": policy,
    })
}

fn cancel(gate: &mut Gate, id: &str) -> Vec<Value> {
    gate.receive("mag", &json!({ "kind": "tool-gate.tool.cancel", "id": id }))
}

/// The source's answer to the prepare request with this id.
fn prepared(id: &Value, answer: Value) -> Value {
    with(
        with(answer, "kind", json!("tool.prepared")),
        "id",
        id.clone(),
    )
}

fn unsure(id: &Value) -> Value {
    prepared(id, json!({ "decision": "unsure", "reason": "it writes" }))
}

fn answer(id: &str, decision: &str) -> Value {
    json!({ "kind": "tool.permission_response", "id": id, "decision": decision })
}

fn one(mut lines: Vec<Value>) -> Value {
    assert_eq!(lines.len(), 1, "{lines:?}");
    lines.remove(0)
}

fn kinds(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["kind"].as_str().unwrap())
        .collect()
}

/// A `write_file` call by a Default caller, brought up to `phase`; returns
/// the id its source knows it by.
fn call_at(gate: &mut Gate, id: &str, phase: &str) -> Value {
    let request = one(gate.receive("mag", &invoke(id, "write_file", "Default")));
    let inner = request["id"].clone();
    if phase != "preparing" {
        assert_eq!(
            one(gate.receive("files", &unsure(&inner)))["kind"],
            "chat.tool.permission_request"
        );
    }
    if phase == "running" {
        let started = one(gate.receive("nefor-tui", &answer(id, "approve")));
        assert_eq!(started["kind"], "files.tool.invoke");
    }
    inner
}

#[test]
fn a_process_reads_lines_until_its_input_closes_and_then_drops_what_still_runs() {
    let gate = Gate::new(Calls::new(Default::default(), None));
    let lines = [
        json!({ "from": "files", "body": {
            "kind": "tool-gate.tools.advertise", "source": "files", "tools": [tool("write_file")] } })
        .to_string(),
        "not a message".into(),
        json!({ "from": "mag", "body": invoke("a", "write_file", "Default") }).to_string(),
    ];
    let mut out = Vec::new();
    run(gate, lines.join("\n").as_bytes(), &mut out).unwrap();
    let out: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(out[0], json!({ "ready": true }));
    assert_eq!(
        out[1],
        json!({ "kind": "tool-gate.mode_changed", "mode": "safe" })
    );
    assert_eq!(
        kinds(&out[2..]),
        ["tool.register", "files.tool.prepare", "files.tool.cancel"]
    );
    assert_eq!(out[4]["id"], out[3]["id"]);
}

#[test]
fn the_registry_says_who_owns_a_tool_and_keeps_workflow_steps_apart() {
    let mut gate = Gate::new(Calls::new(Default::default(), None));
    let described = with(
        tool("write_file"),
        "policy_descriptions",
        json!({ "ReadOnly": "No." }),
    );
    let undescribed = with(tool("read_file"), "policy_descriptions", json!({}));
    let step = with(tool("run_step"), "workflow_only", json!(true));
    let private = with(undescribed, "context", json!({ "folders": ["path"] }));
    let registered = advertise(&mut gate, "files", json!([described, step, private]));
    let published = |name| {
        let tool = with(tool(name), "owner", json!("files"));
        with(tool, "execution", json!({ "kind": "routed" }))
    };
    assert_eq!(
        registered,
        json!({
            "kind": "tool.register",
            "tools": [
                published("read_file"),
                with(published("write_file"), "policy_descriptions", json!({ "ReadOnly": "No." })),
            ],
            "workflow_actions": ["run_step"],
        })
    );

    let native = json!({ "kind": "provider_native", "provider": "chatgpt" });
    let search = with(tool("web_search"), "execution", native.clone());
    assert_eq!(
        advertise(&mut gate, "chatgpt", json!([search]))["tools"][1]["execution"],
        native
    );

    let names = |registered: Value| -> Vec<String> {
        let tools = registered["tools"].as_array().unwrap().clone();
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let replaced = advertise(&mut gate, "files", json!([tool("search_text")]));
    assert!(replaced.get("workflow_actions").is_none());
    assert_eq!(names(replaced), ["search_text", "web_search"]);
    assert_eq!(
        names(advertise(&mut gate, "files", json!([]))),
        ["web_search"]
    );
}

#[test]
fn an_advertisement_with_a_mistake_is_reported_and_changes_nothing() {
    let execution = |value| json!([tool("fine"), with(tool("x"), "execution", value)]);
    let descriptions = |value| json!([with(tool("x"), "policy_descriptions", value)]);
    let native = json!({ "kind": "provider_native", "provider": "files" });
    for (source, tools, expected) in [
        ("", json!([tool("x")]), "source must be a non-empty string"),
        (" ", json!([tool("x")]), "source must be a non-empty string"),
        ("files", json!([tool("fine"), tool("")]), "tool name must be a non-empty string"),
        ("files", json!([tool(" ")]), "tool name must be a non-empty string"),
        ("files", json!([{ "name": "x" }]), "tool missing display contract: x"),
        (
            "files",
            json!([tool("x"), tool("x")]),
            "duplicate tool name `x` advertised more than once by source `files`",
        ),
        (
            "other",
            json!([tool("write_file")]),
            "duplicate tool name `write_file` advertised by sources `files` and `other`",
        ),
        (
            "files",
            json!([tool("web_search")]),
            "duplicate tool name `web_search` advertised by sources `chatgpt` and `files`",
        ),
        ("files", execution(json!("n")), "invalid execution for x: execution must be an object"),
        (
            "files",
            execution(json!({ "kind": "future" })),
            "invalid execution for x: execution.kind must be routed or provider_native",
        ),
        (
            "files",
            execution(json!({ "kind": "routed", "provider": "files" })),
            "invalid execution for x: routed execution must not declare provider",
        ),
        (
            "files",
            execution(json!({ "kind": "provider_native" })),
            "invalid execution for x: provider_native execution requires a non-empty provider",
        ),
        (
            "files",
            execution(json!({ "kind": "provider_native", "provider": "other" })),
            "invalid execution for x: provider_native execution provider `other` must match advertising source `files`",
        ),
        (
            "files",
            execution(json!({ "kind": "routed", "extra": true })),
            "invalid execution for x: execution has unknown field",
        ),
        (
            "files",
            json!([with(tool("x"), "workflow_only", json!(false))]),
            "workflow_only for `x` must be true when present",
        ),
        (
            "files",
            json!([with(with(tool("x"), "workflow_only", json!(true)), "execution", native)]),
            "workflow_only tool `x` must use routed execution",
        ),
        (
            "files",
            descriptions(json!("text")),
            "invalid policy_descriptions for x: must be an object",
        ),
        (
            "files",
            descriptions(json!({ "Rules": "x" })),
            "invalid policy_descriptions for x: unknown approval policy `Rules`",
        ),
        (
            "files",
            descriptions(json!({ "ReadOnly": "" })),
            "invalid policy_descriptions for x: text for `ReadOnly` must be a non-empty string",
        ),
    ] {
        let mut gate = gate();
        let error = advertise(&mut gate, source, tools);
        assert_eq!(error["kind"], "tool-gate.advertise_error", "{expected}");
        assert_eq!(error["source"], source.trim(), "{expected}");
        assert_eq!(error["message"], expected);
        let before = advertise(&mut self::gate(), "nobody", json!([]));
        assert_eq!(advertise(&mut gate, "nobody", json!([])), before, "{expected}");
    }
}

/// The caller learns which tools it can call, in the order its model was
/// offered them, and never whether another tool exists. No mode changes that.
#[test]
fn a_tool_the_caller_cannot_use_is_refused_before_anyone_hears_of_the_call() {
    let list = "must be an array containing only tool-name strings";
    let malformed = |field: &str| format!("tool.invoke field `{field}` {list}");
    let unknown = |name: &str, rest: &str| format!("unknown tool `{name}`; {rest}");
    for (name, allowlist, local, expected) in [
        (
            "bash",
            Value::Null,
            Value::Null,
            unknown("bash", "available tools: mag-apply, read_file, web_search, write_file"),
        ),
        // `bash` is allowlisted but nobody advertises it, so the model was never offered it.
        (
            "bash",
            json!(["write_file", "bash", "read_file", "write_file"]),
            Value::Null,
            unknown("bash", "available tools: write_file, read_file"),
        ),
        (
            "mag-apply",
            json!(["write_file"]),
            json!(["write_output", "submit_output"]),
            unknown("mag-apply", "available tools: write_file, write_output, submit_output"),
        ),
        ("read_file", json!([]), Value::Null, unknown("read_file", "no tools are available")),
        ("run_step", json!(["run_step"]), Value::Null, unknown("run_step", "no tools are available")),
        ("read_file", json!(["read_file", 7]), Value::Null, malformed("allowlist")),
        ("read_file", json!(["read_file"]), json!("write_output"), malformed("request_local_tools")),
        (
            "web_search",
            json!(["web_search"]),
            Value::Null,
            "tool `web_search` is provider-native to `chatgpt` and cannot be invoked through tool-gate"
                .into(),
        ),
    ] {
        for mode in ["safe", "auto", "yolo"] {
            let mut gate = gate();
            set_mode(&mut gate, mode);
            let mut call = invoke("a", name, "Default");
            for (field, value) in [("allowlist", &allowlist), ("request_local_tools", &local)] {
                if !value.is_null() {
                    call[field] = value.clone();
                }
            }
            assert_eq!(
                one(gate.receive("mag", &call)),
                json!({ "kind": "tool.result", "id": "a", "error": expected }),
                "{mode}"
            );
        }
    }
}

#[test]
fn nothing_is_assumed_for_a_call_that_does_not_say() {
    let policy = "tool.invoke requires `approval_policy`, the calling agent's policy: `ReadOnly` or `Default`";
    for (field, value, expected) in [
        (
            "name",
            json!(3),
            "tool-gate.tool.invoke missing required string field `name`",
        ),
        ("approval_policy", Value::Null, policy),
        ("approval_policy", json!("Rules"), policy),
        ("approval_policy", json!("readonly"), policy),
        ("approval_policy", json!(true), policy),
    ] {
        let mut gate = gate();
        set_mode(&mut gate, "yolo");
        let call = with(invoke("a", "read_file", "Default"), field, value);
        assert_eq!(one(gate.receive("mag", &call))["error"], expected);
    }
}

/// Every cell of the table in `policy`, as the source, the person and the
/// caller see it.
#[test]
fn the_policy_the_mode_and_the_tools_assessment_decide_every_call() {
    const READ_ONLY: &str = "your approval policy is ReadOnly and it writes";
    for (policy, mode, assessment, expected) in [
        ("ReadOnly", "safe", "safe", "run"),
        ("ReadOnly", "auto", "safe", "run"),
        ("ReadOnly", "yolo", "safe", "run"),
        ("ReadOnly", "safe", "unsure", READ_ONLY),
        ("ReadOnly", "auto", "unsure", READ_ONLY),
        ("ReadOnly", "yolo", "unsure", READ_ONLY),
        ("ReadOnly", "safe", "denied", READ_ONLY),
        ("ReadOnly", "auto", "denied", READ_ONLY),
        ("ReadOnly", "yolo", "denied", READ_ONLY),
        ("Default", "safe", "safe", "run"),
        ("Default", "auto", "safe", "run"),
        ("Default", "yolo", "safe", "run"),
        ("Default", "safe", "unsure", "ask"),
        (
            "Default",
            "auto",
            "unsure",
            "auto mode refuses uncertain calls: it writes",
        ),
        ("Default", "yolo", "unsure", "run"),
        ("Default", "safe", "denied", "it writes"),
        ("Default", "auto", "denied", "it writes"),
        ("Default", "yolo", "denied", "run"),
    ] {
        let case = format!("{policy} / {mode} / {assessment}");
        let mut gate = gate();
        set_mode(&mut gate, mode);
        let request = one(gate.receive("mag", &invoke("a", "write_file", policy)));
        assert_eq!(request["kind"], "files.tool.prepare", "{case}");
        let verdict = json!({ "decision": assessment, "reason": "it writes" });
        let lines = gate.receive("files", &prepared(&request["id"], verdict));
        match expected {
            "run" => {
                let run = with(request, "kind", json!("files.tool.invoke"));
                assert_eq!(one(lines), run, "{case}");
            }
            "ask" => assert_eq!(
                one(lines),
                json!({
                    "kind": "chat.tool.permission_request", "id": "a", "tool": "write_file",
                    "args": { "path": "x" }, "approval_policy": policy, "reason": "it writes",
                }),
                "{case}"
            ),
            reason => assert_eq!(
                lines,
                [
                    json!({ "kind": "tool.result", "id": "a",
                        "error": format!("tool `write_file` was not run: {reason}") }),
                    json!({ "kind": "files.tool.cancel", "id": request["id"] }),
                ],
                "{case}"
            ),
        }
    }
}

/// The gate never stands in for a tool that did not decide.
#[test]
fn an_answer_without_a_decision_ends_the_call_in_every_mode() {
    let no_reason = "its source gave no reason for a decision that is not `safe`";
    for (answer, problem) in [
        (json!({}), "its source answered without a decision"),
        (
            json!({ "decision": null }),
            "its source answered without a decision",
        ),
        (
            json!({ "decision": "approve" }),
            "its source answered with the unknown decision `approve`",
        ),
        (json!({ "decision": "unsure" }), no_reason),
        (json!({ "decision": "denied", "reason": "" }), no_reason),
    ] {
        for (policy, mode) in [
            ("ReadOnly", "safe"),
            ("Default", "auto"),
            ("Default", "yolo"),
        ] {
            let mut gate = gate();
            set_mode(&mut gate, mode);
            let request = one(gate.receive("mag", &invoke("a", "write_file", policy)));
            let lines = gate.receive("files", &prepared(&request["id"], answer.clone()));
            assert_eq!(kinds(&lines), ["tool.result", "files.tool.cancel"]);
            assert_eq!(
                lines[0]["error"],
                format!("tool `write_file` could not be decided: {problem}")
            );
        }
    }
}

#[test]
fn a_tool_denied_on_the_command_line_runs_only_where_a_denied_call_does() {
    let setting = "the gate is configured to deny this tool";
    for (policy, mode, expected) in [
        ("Default", "safe", setting.to_owned()),
        ("Default", "auto", setting.to_owned()),
        (
            "ReadOnly",
            "yolo",
            format!("your approval policy is ReadOnly and {setting}"),
        ),
    ] {
        let mut gate = gate_with(&["write_file"], None);
        set_mode(&mut gate, mode);
        assert_eq!(
            one(gate.receive("mag", &invoke("a", "write_file", policy)))["error"],
            format!("tool `write_file` was not run: {expected}")
        );
        let other = one(gate.receive("mag", &invoke("b", "read_file", policy)));
        assert_eq!(other["kind"], "files.tool.prepare");
    }
    let mut gate = gate_with(&["write_file"], None);
    set_mode(&mut gate, "yolo");
    let id = one(gate.receive("mag", &invoke("a", "write_file", "Default")))["id"].clone();
    // The mode that would run it ended before the tool said it is safe.
    set_mode(&mut gate, "safe");
    let lines = gate.receive("files", &prepared(&id, json!({ "decision": "safe" })));
    assert_eq!(kinds(&lines), ["tool.result", "files.tool.cancel"]);
}

#[test]
fn a_mode_is_announced_each_time_it_is_set_and_an_unknown_one_is_ignored() {
    let mut gate = gate();
    for (mode, announced) in [
        ("yolo", "yolo"),
        ("auto", "auto"),
        ("auto", "auto"),
        ("safe", "safe"),
        ("yolo", "yolo"),
        ("normal", "safe"),
    ] {
        assert_eq!(one(set_mode(&mut gate, mode))["mode"], announced);
    }
    assert!(set_mode(&mut gate, "wat").is_empty());
}

/// The source runs the call it prepared, with all the caller said about it. A
/// field the gate does not know stays behind: a source could take it for the
/// gate's own word.
#[test]
fn what_the_caller_sent_reaches_the_source_and_an_approval_may_replace_the_arguments() {
    let mut gate = gate();
    let invocation = json!({
        "session_id": "s", "run_id": "run", "run_scope": "r1", "actor_id": "worker",
        "capability_id": "r1/a", "principal": "lead", "creator_policy": "Default",
    });
    let call = with(
        invoke("r1/a", "mag-apply", "Default"),
        "allowlist",
        json!(["mag-apply"]),
    );
    let call = with(call, "operator_ingress", json!(true));
    let request = one(gate.receive("mag", &with(call, "invocation", invocation.clone())));
    assert_eq!(
        request,
        json!({
            "kind": "lead-workflow.tool.prepare", "id": request["id"], "caller_id": "r1/a",
            "from": "worker", "invocation": invocation, "allowlist": ["mag-apply"],
            "approval_policy": "Default", "name": "mag-apply", "args": { "path": "x" },
        })
    );
    assert_ne!(request["id"], "r1/a");
    let question = one(gate.receive("lead-workflow", &unsure(&request["id"])));
    assert_eq!(question["allowlist"], json!(["mag-apply"]));
    let approval = with(answer("r1/a", "approve"), "args", json!({ "path": "y" }));
    let run = with(request, "kind", json!("lead-workflow.tool.invoke"));
    assert_eq!(
        one(gate.receive("nefor-tui", &approval)),
        with(run, "args", json!({ "path": "y" }))
    );
    assert!(
        gate.receive("nefor-tui", &approval).is_empty(),
        "one answer runs one call"
    );
}

#[test]
fn a_refusal_says_why_and_every_call_is_asked_about_anew() {
    let mut gate = gate();
    for (reason, error) in [
        (Value::Null, "tool `write_file` denied by user"),
        (json!(""), "tool `write_file` denied by user"),
        (
            json!("outside the folder"),
            "tool `write_file` denied: outside the folder",
        ),
    ] {
        call_at(&mut gate, "earlier", "running");
        let id = call_at(&mut gate, "a", "asked");
        assert_eq!(
            gate.receive("nefor-tui", &with(answer("a", "deny"), "reason", reason)),
            [
                json!({ "kind": "tool.result", "id": "a", "error": error }),
                json!({ "kind": "files.tool.cancel", "id": id }),
            ]
        );
    }
}

/// Only `approve` approves.
#[test]
fn an_answer_that_is_not_an_approval_refuses_the_call() {
    for decision in [json!("yes"), json!(true), Value::Null] {
        let mut gate = gate();
        call_at(&mut gate, "a", "asked");
        let unclear = with(answer("a", ""), "decision", decision.clone());
        assert_eq!(
            kinds(&gate.receive("nefor-tui", &unclear)),
            ["tool.result", "files.tool.cancel"],
            "{decision}"
        );
    }
}

/// A source answers a prepare request once. What it says later cannot run a
/// call the person is still asked about, or run one twice.
#[test]
fn a_second_answer_of_the_source_moves_nothing() {
    for phase in ["asked", "running"] {
        let mut gate = gate();
        let id = call_at(&mut gate, "a", phase);
        let safe = prepared(&id, json!({ "decision": "safe" }));
        assert!(gate.receive("files", &safe).is_empty(), "{phase}");
        assert_eq!(cancel(&mut gate, "a")[0]["id"], id, "{phase}: still open");
    }
}

#[test]
fn an_answer_belongs_to_the_question_shown_last_when_a_caller_repeats_its_id() {
    let mut gate = gate();
    let replaced = call_at(&mut gate, "a", "asked");
    let shown = call_at(&mut gate, "a", "asked");
    assert_eq!(
        one(gate.receive("nefor-tui", &answer("a", "approve")))["id"],
        shown
    );
    assert!(gate
        .receive("nefor-tui", &answer("a", "approve"))
        .is_empty());
    let result = json!({ "kind": "tool.result", "id": replaced, "output": "o" });
    assert_eq!(
        one(gate.receive("files", &result))["id"],
        "a",
        "it can still end"
    );
}

/// A source may end a call at any time; what is said about it later finds
/// nothing.
#[test]
fn a_result_reaches_the_caller_once_under_its_own_id() {
    for phase in ["preparing", "asked", "running"] {
        let mut gate = gate();
        let id = call_at(&mut gate, "a", phase);
        let other = call_at(&mut gate, "b", phase);
        let stream = json!({ "kind": "tool.stream", "id": id, "stream": "stdout", "text": "t" });
        assert_eq!(
            one(gate.receive("files", &stream)),
            with(stream, "id", json!("a"))
        );
        let result = json!({ "kind": "tool.result", "id": id, "error": "e", "status": "failed" });
        assert_eq!(
            one(gate.receive("files", &result)),
            json!({ "kind": "tool.result", "id": "a", "error": "e", "status": "failed",
                "name": "write_file" }),
            "{phase}"
        );
        for late in [result, unsure(&id), answer("a", "approve")] {
            assert!(gate.receive("files", &late).is_empty(), "{phase}: {late}");
        }
        assert!(cancel(&mut gate, "a").is_empty(), "{phase}");
        assert_eq!(cancel(&mut gate, "b")[0]["id"], other, "{phase}");
    }
}

#[test]
fn a_canceled_call_ends_at_its_source_for_the_person_and_for_its_caller() {
    for phase in ["preparing", "asked", "running"] {
        let mut gate = gate();
        let id = call_at(&mut gate, "a", phase);
        let mut expected = vec![json!({ "kind": "files.tool.cancel", "id": id })];
        if phase == "asked" {
            expected.push(json!({ "kind": "chat.tool.permission_closed", "id": "a" }));
        }
        expected
            .push(json!({ "kind": "tool.result", "id": "a", "error": "tool invocation canceled" }));
        assert_eq!(cancel(&mut gate, "a"), expected, "{phase}");
        let result = json!({ "kind": "tool.result", "id": id, "output": "late" });
        for late in [result, unsure(&id), answer("a", "approve")] {
            assert!(gate.receive("files", &late).is_empty(), "{phase}: {late}");
        }
        assert!(cancel(&mut gate, "a").is_empty(), "{phase}");
    }
}

/// MAG starts an approved file call itself, and tells the source when to
/// drop one.
#[test]
fn a_file_call_is_decided_but_not_started() {
    let file_call = |id: &str, sequence: u64| {
        with(
            invoke(id, "write_file", "Default"),
            "file_approval",
            json!(sequence),
        )
    };
    let mut gate = gate_with(&[], Some("files"));
    let ask = |gate: &mut Gate, id: &str, sequence| {
        let request = one(gate.receive("mag", &file_call(id, sequence)));
        assert_eq!(request["kind"], "files.tool.prepare");
        assert_eq!(request["file_approval_id"], id);
        gate.receive("files", &unsure(&request["id"]))
    };
    assert_eq!(
        kinds(&ask(&mut gate, "a", 1)),
        ["chat.tool.permission_request"]
    );
    assert_eq!(
        one(gate.receive("nefor-tui", &answer("a", "approve"))),
        json!({ "kind": "tool.file_allowed", "id": "a", "args": { "path": "x" } })
    );
    set_mode(&mut gate, "auto");
    assert_eq!(kinds(&ask(&mut gate, "b", 2)), ["tool.result"]);
    set_mode(&mut gate, "safe");
    ask(&mut gate, "c", 3);
    assert_eq!(
        kinds(&cancel(&mut gate, "c")),
        ["chat.tool.permission_closed", "tool.result"]
    );

    // Only the file source's tools have such calls.
    let elsewhere = with(file_call("w", 4), "name", json!("mag-apply"));
    let request = one(gate.receive("mag", &elsewhere));
    assert!(request.get("file_approval_id").is_none());
    let safe = prepared(&request["id"], json!({ "decision": "safe" }));
    assert_eq!(
        one(gate.receive("lead-workflow", &safe))["kind"],
        "lead-workflow.tool.invoke"
    );

    // The file process stops while one file call and one other call are asked about.
    ask(&mut gate, "d", 5);
    call_at(&mut gate, "other", "asked");
    let lost = |peer: &str| json!({ "kind": "tool.file_source_lost", "dependency": peer });
    assert!(gate.receive("nefor-agent", &lost("other")).is_empty());
    assert_eq!(
        one(gate.receive("nefor-agent", &lost("files"))),
        json!({ "kind": "chat.tool.permission_closed", "id": "d" })
    );
    assert!(gate
        .receive("nefor-tui", &answer("d", "approve"))
        .is_empty());
    assert_eq!(
        one(gate.receive("mag", &file_call("e", 6)))["error"],
        "File service unavailable before approval"
    );
    assert_eq!(
        one(gate.receive("nefor-tui", &answer("other", "approve")))["kind"],
        "files.tool.invoke"
    );
}

#[test]
fn a_call_or_an_approval_from_elsewhere_is_refused() {
    let invocation = json!({
        "session_id": "s", "run_id": "run", "run_scope": "r1", "actor_id": "worker",
        "capability_id": "r1/a", "principal": "subagent", "creator_policy": "ReadOnly",
    });
    let call = with(
        invoke("r1/a", "mag-apply", "ReadOnly"),
        "invocation",
        invocation,
    );
    let mut gate = gate_with(&[], Some("files"));
    assert!(gate.receive("other", &call).is_empty());
    for (field, value) in [
        ("capability_id", "r1/b"),
        ("run_scope", "different"),
        ("actor_id", "other"),
        ("session_id", ""),
        ("run_id", ""),
        ("principal", "root"),
        ("creator_policy", "Default"),
    ] {
        let mut forged = call.clone();
        forged["invocation"][field] = value.into();
        let refusal = one(gate.receive("mag", &forged));
        assert_eq!(
            refusal["error"], "Invalid MAG invocation provenance",
            "{field}"
        );
    }
    assert_eq!(
        one(gate.receive("mag", &with(call, "workflow_node", json!(false))))["error"],
        "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint"
    );

    // Of file calls only MAG's next one counts.
    let file = with(
        invoke("f", "write_file", "Default"),
        "file_approval",
        json!(7),
    );
    assert!(gate.receive("other", &file).is_empty());
    let id = one(gate.receive("mag", &file))["id"].clone();
    assert!(gate.receive("mag", &file).is_empty());
    assert!(gate.receive("other", &unsure(&id)).is_empty());
    assert_eq!(
        kinds(&gate.receive("files", &unsure(&id))),
        ["chat.tool.permission_request"]
    );

    // Only the source and the person decide about a workflow, whoever asks for
    // one. Here it is a config's own actor, which lead-workflow then refuses.
    let own = one(gate.receive("my-actor", &invoke("w", "mag-apply", "Default")));
    assert!(gate.receive("other", &unsure(&own["id"])).is_empty());
    assert_eq!(gate.receive("lead-workflow", &unsure(&own["id"])).len(), 1);
    for from in ["other", "mag", "cli"] {
        assert!(
            gate.receive(from, &answer("w", "approve")).is_empty(),
            "{from}"
        );
    }
    assert_eq!(
        one(gate.receive("nefor-tui", &answer("w", "approve")))["kind"],
        "lead-workflow.tool.invoke"
    );
}
