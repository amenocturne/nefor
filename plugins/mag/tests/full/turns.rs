//! The turns of agents: what a model is asked, and when.

use mlua::LuaSerdeExt;
use serde_json::{json, Value};

use crate::program::{compile, repository, Event};
use crate::stage::{
    dispatched, provider_request, shell_step, tool_invoke, turn_output, Stage, SHELL,
};

#[test]
fn compaction_policy_pure_contract() {
    let host = Stage::new();
    let test = repository().join("tests/lua/mag-kernel/compaction_policy_test.lua");
    host.nodes.lua.load(test).exec().unwrap();
}

#[test]
fn standalone_nudges_releases_only_at_turn_boundaries() {
    let host = Stage::new();
    let source = include_str!("../fixtures/nudges.mag");
    let graph = compile(&host, source).unwrap();
    let wrong = source.replace(
        "edge(prompt, \"out\", gate, \"in\")",
        "edge(prompt, \"out\", gate, \"nudge\")",
    );
    assert!(compile(&host, &wrong)
        .unwrap_err()
        .contains("incompatible type"));
    let inbox = graph["program"]["initial"]["actors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|actor| actor["id"] == "inbox")
        .unwrap();
    let violation = host
        .nodes
        .lua
        .create_function(|lua, (descriptor, value): (mlua::Value, mlua::Value)| {
            let ty = mag::json::concrete_type_from_json(&lua.from_value(descriptor)?).unwrap();
            let schema = mag::schema::TypeSchema::from_concrete(&ty).unwrap();
            let report = schema.validate_value(lua.from_value(value)?);
            Ok((!report.ok).then(|| format!("{report:?}")))
        })
        .unwrap();
    host.nodes
        .lua
        .load(include_str!("../../../../tests/lua/mag-kernel/nudges.lua"))
        .call::<()>((host.nodes.lua.to_value(inbox).unwrap(), violation))
        .unwrap();
}

#[test]
fn deferred_workflow_ingress_correlates_concurrent_starters() {
    let host = Stage::new();
    let graph = compile(&host, include_str!("../fixtures/deferred-workflow.mag")).unwrap();
    let start = |run: &str| {
        host.start(run, &graph);
        let emits = host.drain();
        let invoke = emits
            .iter()
            .find(|e| e["kind"] == "tool.invoke" && e["name"] == "mag-apply")
            .unwrap();
        assert!(invoke["invocation"]["deferred_input"].is_string());
        invoke.clone()
    };
    let a = start("starter-a");
    let b = start("starter-b");
    assert_ne!(a["id"], b["id"]);
    let notice = |call: &Event, text: &str| {
        let invocation = &call["invocation"];
        let reply = json!({"id":call["id"],"run_id":invocation["run_id"],
            "node_id":invocation["deferred_input"],"value":workflow_result(text)});
        host.deferred_reply(&reply)
    };
    let ack = |call: &Event| {
        let started = json!({"status":"executing"});
        host.tool_result(call["id"].as_str().unwrap(), &started, Some("async"))
    };
    let delivered = || -> Vec<(String, String)> {
        let emits = host.drain();
        emits
            .iter()
            .filter(|e| {
                e["kind"] == "mag.arrival"
                    && e["wire"] == "nefor.turn.WorkflowResult"
                    && e["from"] == "tools.workflow_results"
            })
            .map(|arrival| {
                let run = arrival["run_id"].as_str().unwrap();
                assert!(emits.iter().any(|e| e["kind"] == "mag.firing"
                    && e["run_id"] == run
                    && e["id"] == "inbox"
                    && e["arrivals"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|input| input["arrival_id"] == arrival["arrival_id"])));
                let text = arrival["value"]["value"]["text"].as_str().unwrap();
                (run.to_owned(), text.to_owned())
            })
            .collect()
    };
    // The workflow can end before its start is acknowledged.
    assert!(notice(&b, "B finished"));
    assert_eq!(delivered(), [("starter-b".into(), "B finished".into())]);
    ack(&a);
    ack(&b);
    assert_eq!(delivered(), []);
    assert!(notice(&a, "A finished"));
    assert_eq!(delivered(), [("starter-a".into(), "A finished".into())]);

    host.kill("starter-a");
    delivered();
    assert!(!notice(&a, "after the end"));
    let receipts = host.take_events();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["kind"], "mag.deferred_reply_received");
    assert_eq!(receipts[0]["id"], a["id"]);
    assert_eq!(receipts[0]["accepted"], false);
}

#[test]
fn authored_turn_cancel_settles_without_refiring() {
    let host = Stage::new();
    let run = "cancel-turn";
    let graph = compile(&host, include_str!("../fixtures/cancel-turn.mag")).unwrap();
    host.start(run, &graph);
    let drain = || host.drain();
    let reply = |id: &str, result: Value| {
        assert!(host.tool_result(id, &result, None));
    };
    let initial = drain();
    host.provide(
        provider_request(&initial),
        json!({
            "finish_reason":"tool_calls", "tool_calls":[
                {"id":"first","name":"echo","arguments":{"slot":1}},
                {"id":"second","name":"echo","arguments":{"slot":2}},
                {"id":"third","name":"echo","arguments":{"slot":3}}
            ]
        }),
    );
    let calls = drain();
    let invoke = |slot: u64| {
        calls
            .iter()
            .find(|e| e["kind"] == "tool.invoke" && e["args"]["args"]["slot"] == slot)
            .unwrap()["id"]
            .as_str()
            .unwrap()
    };
    reply(invoke(2), json!("settled before cancel"));
    assert!(!drain().iter().any(dispatched));
    let command_result = json!({"stdout":"", "stderr":"", "termination":{"kind":"code","code":0}});
    assert!(host.finish_shell(shell_step(&calls, None), &command_result));
    let reason = "user cancelled";
    let stopped = drain();
    assert!(
        stopped
            .iter()
            .all(|e| e["kind"] != "conversation.provider.invoke.request"
                && e.get("name").unwrap_or(&Value::Null) != "mock-provider"
                && e.get("wire").unwrap_or(&Value::Null) != "nefor.turn.Completed"
                && e.get("wire").unwrap_or(&Value::Null) != "nefor.agent.Result"
                && !turn_output(e, "Finished")),
        "{stopped:?}"
    );
    assert_eq!(
        stopped
            .iter()
            .filter(|e| turn_output(e, "Cancelled"))
            .count(),
        1
    );
    let cancelled: Vec<_> = stopped
        .iter()
        .filter(|e| e["kind"] == "tool.cancel")
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(cancelled, [invoke(1), invoke(3)]);
    let facts: Vec<_> = stopped.iter().filter_map(|e| e.get("fact")).collect();
    let slots: Vec<_> = facts
        .iter()
        .filter(|f| f["kind"] == "message_started" && f["role"] == "tool")
        .map(|f| f["tool_call_id"].as_str().unwrap())
        .collect();
    assert_eq!(slots, ["first", "second", "third"]);
    let settlements: Vec<_> = facts
        .iter()
        .filter(|f| {
            matches!(
                f["kind"].as_str(),
                Some("tool_result_recorded" | "tool_error_recorded")
            )
        })
        .map(|f| {
            (
                f["kind"].as_str().unwrap(),
                f["result"].as_str().or(f["error"].as_str()).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        settlements,
        [
            ("tool_error_recorded", reason),
            ("tool_result_recorded", "settled before cancel"),
            ("tool_error_recorded", reason)
        ]
    );
    assert_eq!(
        facts
            .iter()
            .filter(|f| f["kind"] == "turn_interrupted")
            .count(),
        1
    );
    assert!(!host.tool_result(invoke(1), &json!("late"), None));
    assert!(drain().is_empty());
    assert!(host.finish_shell(shell_step(&stopped, None), &command_result));
    let next = drain();
    assert_ne!(
        provider_request(&next)["request_id"],
        provider_request(&initial)["request_id"]
    );
    let text: Vec<_> = next
        .iter()
        .filter_map(|e| e.get("fact")?["chunk"]["data"].as_str())
        .collect();
    assert_eq!(text, ["Explicit new turn"]);
}

fn workflow_result(text: &str) -> Value {
    json!({"before":"", "text":text, "after":"", "output_path":{"present":false,"value":""}})
}

#[test]
fn workflow_results_share_the_tool_continuation_budget() {
    let host = Stage::new();
    let run = "workflow-result-budget";
    let source = include_str!("../fixtures/workflow-result-cause.mag")
        .replace("tools: [\"mag-apply\"]", "tools: [\"mag-apply\", \"echo\"]");
    let graph = compile(&host, &source).unwrap();
    host.start(run, &graph);
    let drain = || host.drain();
    let initial = drain();
    let children = ["first", "second", "third", "later"];
    let mut calls: Vec<_> = children
        .iter()
        .map(|id| json!({"id":id,"name":"mag-apply","args":{"label":id}}))
        .collect();
    calls.push(json!({"id":"ordinary","name":"echo","args":{}}));
    host.reply(
        provider_request(&initial),
        json!({"finish_reason":"tool_calls","tool_calls":calls}),
        None,
    );
    let dispatches = drain();
    let artifact = tempfile::tempdir().unwrap();
    let bodies: Vec<_> = children
        .iter()
        .map(|label| format!("{label}:{}:end-{label}", "⛰é🙂".repeat(5000)))
        .collect();
    let path = artifact.path().join("child.output");
    std::fs::write(&path, &bodies[0]).unwrap();
    let terminal = |index: usize, call: &Event| {
        let mut value = workflow_result(&bodies[index]);
        value["before"] = json!("--- output ---\n");
        value["after"] = json!("\n--- end ---");
        if index == 0 {
            value["output_path"] = json!({"present":true,"value":path});
        }
        let reply = json!({"run_id":call["invocation"]["run_id"],"node_id":call["invocation"]["deferred_input"],"id":call["id"],"value":value});
        assert!(host.deferred_reply(&reply));
    };
    let relay = |index: usize| {
        let call = dispatches
            .iter()
            .find(|e| {
                e.get("args")
                    .is_some_and(|args| args["args"]["label"] == children[index])
            })
            .unwrap();
        host.reply(call, json!({"status":"executing"}), Some("async"));
        terminal(index, call);
    };
    for i in [0, 1, 2] {
        relay(i);
    }
    // Acknowledge the last child now but delay its terminal reply.
    let later = dispatches
        .iter()
        .find(|e| {
            e.get("args")
                .is_some_and(|args| args["args"]["label"] == "later")
        })
        .unwrap();
    host.reply(later, json!({"status":"executing"}), Some("async"));
    assert!(!drain().iter().any(dispatched));
    let tool = "tool:".to_owned() + &"λ🙂".repeat(8000);
    host.reply(tool_invoke(&dispatches, "echo"), json!(tool), None);
    let round = drain();
    let request = provider_request(&round);
    let view = |events: &[Event]| {
        let conversation = provider_request(events)["conversation_id"].as_str();
        let lua = &host.nodes.lua;
        let read: mlua::Function = lua.globals().get("canonical_test_messages").unwrap();
        let messages = read.call(conversation).unwrap();
        lua.from_value::<Vec<Value>>(messages).unwrap()
    };
    let check_preview = |preview: &str, raw: &str, artifact: Option<&std::path::Path>| {
        let (head, rest) = preview
            .split_once("\n\n[output truncated: original ")
            .unwrap();
        let (original, rest) = rest.split_once(" bytes; omitted ").unwrap();
        let (count, rest) = rest
            .split_once(" bytes at zero-based half-open range [")
            .unwrap();
        let (start, rest) = rest.split_once(", ").unwrap();
        let (end, rest) = rest.split_once("). ").unwrap();
        let (location, tail) = rest.split_once("]\n\n").unwrap();
        let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
        assert_eq!(original.parse::<usize>().unwrap(), raw.len());
        assert_eq!(count.parse::<usize>().unwrap(), end - start);
        assert_eq!(head, &raw[..start]);
        assert_eq!(tail, &raw[end..]);
        if let Some(path) = artifact {
            assert_eq!(location, format!("Full output: {}", path.display()));
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(bytes, raw.as_bytes());
            assert_eq!(
                [head.as_bytes(), &bytes[start..end], tail.as_bytes()].concat(),
                bytes
            );
        } else {
            assert_eq!(
                location,
                "Full output is unavailable (no persisted output path)."
            );
        }
    };
    let messages = view(&round);
    let assistant = messages
        .iter()
        .rposition(|m| m["role"] == "assistant")
        .unwrap();
    let feedback = &messages[assistant + 1..];
    assert_eq!(feedback.len(), 9);
    for (message, id) in feedback[..5]
        .iter()
        .zip(children.into_iter().chain(["ordinary"]))
    {
        assert_eq!(message["role"], "tool");
        assert_eq!(message["tool_call_id"], id);
    }
    assert_eq!(feedback[5]["role"], "user");
    assert_eq!(feedback[5]["content"], "From a person");
    let tool_preview = feedback[4]["content"].as_str().unwrap();
    check_preview(tool_preview, &tool, None);
    let child_preview = |message: &Value| -> String {
        assert_eq!(message["role"], "user");
        message["content"]
            .as_str()
            .unwrap()
            .strip_prefix("--- output ---\n")
            .unwrap()
            .strip_suffix("\n--- end ---")
            .unwrap()
            .to_owned()
    };
    let mut used: usize = feedback[..5]
        .iter()
        .map(|m| m["content"].as_str().unwrap().len())
        .sum();
    for (i, message) in feedback[6..].iter().enumerate() {
        let body = child_preview(message);
        check_preview(&body, &bodies[i], (i == 0).then_some(path.as_path()));
        assert!(body.len() < 32 * 1024);
        used += body.len();
    }
    assert!((95 * 1024..=96 * 1024).contains(&used), "used {used} bytes");
    host.reply(
        request,
        json!({"finish_reason":"stop","text":"Turn done"}),
        None,
    );
    drain();
    terminal(3, later);
    let followup = drain();
    let messages = view(&followup);
    let body = child_preview(messages.last().unwrap());
    check_preview(&body, &bodies[3], None);
    assert!(
        (32 * 1024 - 10..=32 * 1024).contains(&body.len()),
        "later preview was {} bytes",
        body.len()
    );
}

#[test]
fn authored_nudges_preserve_projected_prompt_and_workflow_result_cause() {
    let host = Stage::new();
    let run = "workflow-result-cause";
    let graph = compile(&host, include_str!("../fixtures/workflow-result-cause.mag")).unwrap();
    let original = json!([{"role":"user", "content":{
        "mag_type":{"version":2,"root":{"kind":"product","components":[{"kind":"string"},{"kind":"int"}]}},
        "value":["Start", 42],
    }}]);
    host.start(run, &graph);
    let drain = || host.drain();
    let request = |events: &[Event]| provider_request(events).clone();
    let provider = |request: &Event, result| host.provide_to(run, request, result);
    let initial = drain();
    let messages: Vec<_> = initial
        .iter()
        .filter_map(|event| {
            let fact = event.get("fact")?;
            if fact["kind"] != "message_started" || fact["role"] != "user" {
                return None;
            }
            let chunk = initial
                .iter()
                .filter_map(|event| event.get("fact"))
                .find(|chunk| {
                    chunk["kind"] == "content_chunk_appended"
                        && chunk["message_id"] == fact["message_id"]
                })
                .expect("original prompt chunk");
            Some(json!({"role":fact["role"], "content":chunk["chunk"]["data"]}))
        })
        .collect();
    assert_eq!(json!(messages), original);
    let first = request(&initial);
    provider(
        &first,
        json!({"finish_reason":"tool_calls", "tool_calls":[
            {"id":"round","name":"mag-apply","arguments":{"marker":"round"}},
            {"id":"followup","name":"mag-apply","arguments":{"marker":"followup"}}
        ]}),
    );
    let calls = drain();
    let invoke = |id: &str| {
        let call = calls
            .iter()
            .find(|e| e["kind"] == "tool.invoke" && e["args"]["args"]["marker"] == id)
            .unwrap_or_else(|| panic!("missing invocation for {id}"));
        assert!(call["invocation"]["deferred_input"].is_string());
        call["id"].as_str().unwrap()
    };
    let ack = |id: &str| host.tool_result(id, &json!({"status":"executing"}), Some("async"));
    let completion = |id: &str, text: &str| {
        let reply = json!({"run_id":run,"node_id":calls.iter().find(|e|e.get("id").is_some_and(|v|v==id)).unwrap()["invocation"]["deferred_input"],"id":id,"value":workflow_result(text)});
        assert!(host.deferred_reply(&reply));
    };
    type ExpectedInput<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);
    let assert_inputs = |events: &[Event], expected: &[ExpectedInput]| {
        let messages: Vec<_> = events
            .iter()
            .filter_map(|e| {
                let fact = e.get("fact")?;
                let role = fact["role"].as_str()?;
                (fact["kind"] == "message_started" && matches!(role, "user" | "tool")).then_some((
                    role,
                    fact["tool_call_id"].as_str(),
                    fact["input_cause"].as_str(),
                    events
                        .iter()
                        .filter_map(|e| e.get("fact"))
                        .find(|chunk| {
                            chunk["kind"] == "content_chunk_appended"
                                && chunk["message_id"] == fact["message_id"]
                        })
                        .and_then(|chunk| chunk["chunk"]["data"].as_str()),
                ))
            })
            .collect();
        assert_eq!(messages, expected);
    };

    ack(invoke("round"));
    completion(invoke("round"), "Finished during the round");
    assert_inputs(&drain(), &[]);
    ack(invoke("followup"));
    let round = drain();
    assert_inputs(
        &round,
        &[
            ("tool", Some("round"), None, None),
            ("tool", Some("followup"), None, None),
            ("user", None, None, Some("From a person")),
            (
                "user",
                None,
                Some("internal_async_completion"),
                Some("Finished during the round"),
            ),
        ],
    );
    let round_request = request(&round);
    provider(
        &round_request,
        json!({"finish_reason":"stop","text":"Turn done"}),
    );
    assert_inputs(&drain(), &[]);
    completion(invoke("followup"), "Finished after the answer");
    let followup = drain();
    assert_inputs(
        &followup,
        &[(
            "user",
            None,
            Some("internal_async_completion"),
            Some("Finished after the answer"),
        )],
    );
    assert_ne!(
        request(&followup)["request_id"],
        round_request["request_id"]
    );
}

/// The answer is not the worker's result while a workflow it started
/// still runs, even when another one ended before the worker read that
/// it had started.
#[test]
fn worker_waits_for_every_workflow_it_started() {
    let host = Stage::new();
    let run = "job-wait";
    let graph = compile(&host, include_str!("../fixtures/worker-job-wait.mag")).unwrap();
    host.start(run, &graph);
    let drain = || host.drain();
    let end = |call: &Event, text: &str| {
        let reply = json!({"run_id":call["invocation"]["run_id"],"node_id":call["invocation"]["deferred_input"],"id":call["id"],"value":workflow_result(text)});
        assert!(host.deferred_reply(&reply));
    };
    let told = |events: &[Event], text: &str| {
        events
            .iter()
            .filter_map(|e| e.get("fact"))
            .filter(|f| f["chunk"]["data"] == text)
            .count()
    };
    let answer = |events: &[Event], text: &str| {
        host.reply(
            provider_request(events),
            json!({"finish_reason":"stop", "text":text}),
            None,
        );
    };
    host.reply(
        provider_request(&drain()),
        json!({"finish_reason":"tool_calls", "tool_calls":[
            {"id":"early","name":"mag-apply","args":{}},
            {"id":"late","name":"mag-apply","args":{}},
            {"id":"slow","name":"echo","args":{}}
        ]}),
        None,
    );
    let calls = drain();
    let applies: Vec<_> = calls
        .iter()
        .filter(|e| e["kind"] == "tool.invoke" && e["name"] == "mag-apply")
        .collect();
    let [early, late] = applies[..] else {
        panic!("two workflow starts: {calls:?}");
    };
    for apply in [early, late] {
        assert!(apply["invocation"]["deferred_input"].is_string());
        host.reply(apply, json!({"status":"executing"}), Some("async"));
    }
    end(early, "Early result");
    assert!(!drain().iter().any(dispatched));
    host.reply(tool_invoke(&calls, "echo"), json!("slow"), None);

    let batch = drain();
    assert_eq!(told(&batch, "Early result"), 1);
    answer(&batch, "Provisional");
    let waiting = drain();
    assert!(!waiting.iter().any(dispatched));
    assert!(!host.has_ended(run));

    end(late, "Late result");
    let woken = drain();
    assert_eq!(told(&woken, "Late result"), 1);
    assert_eq!(told(&woken, "Early result"), 0);
    answer(&woken, "Final");
    assert!(!drain().iter().any(dispatched));
    let result = host.result(run);
    assert_eq!(result["value"], json!({"constructor":"Ok","value":"Final"}));
}

#[test]
fn worker_nudges_publish_only_the_answer_after_child_and_person() {
    let host = Stage::new();
    let parent = "parent";
    let child = "child";
    let graph = compile(&host, include_str!("../fixtures/worker-nudges.mag")).unwrap();
    let child_graph = compile(&host, r#"
import nefor.{>>>, AgentConfig, AuthoredModel, ResolvedModel, TextAnswer, Toolset, ToolApprovalPolicy, agent, compile_graph, disabled_compaction, no_reasoning_effort, source}
let pick: fn(Unit) -> AuthoredModel = |_| => AuthoredModel.ResolvedModel(ResolvedModel {model: "mock-model", provider: "mock-provider", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction})
compile_graph(source("task", "Child task") >>> agent<_, String, TextAnswer>("child", pick, AgentConfig<Unit> {model: nil, system: "Child", toolset: Toolset {tools: [], policy: ToolApprovalPolicy.ReadOnly}}))
"#).unwrap();
    let start = |id, graph: &Value| {
        host.start(id, graph);
    };
    let drain = || host.drain();
    let reply = |id: &str, call: &Event, value: Value, delivery: Option<&str>| {
        if call["kind"] == "conversation.provider.invoke.request" {
            assert!(delivery.is_none());
            return host.provide_to(id, call, value);
        }
        if call["kind"] == SHELL {
            assert!(host.finish_shell(call, &value));
            return;
        }
        assert!(host.tool_result(call["id"].as_str().unwrap(), &value, delivery));
    };
    start(parent, &graph);
    let first = drain();
    let request = provider_request(&first);
    let note = first
        .iter()
        .find(|e| e["kind"] == SHELL)
        .expect("delayed person nudge");
    reply(
        parent,
        request,
        json!({"finish_reason":"tool_calls", "tool_calls":[{"id":"child-call","name":"mag-apply","args":{}}]}),
        None,
    );
    let calls = drain();
    let apply = tool_invoke(&calls, "mag-apply");
    let invocation = apply["id"].as_str().unwrap();
    assert!(apply["invocation"]["deferred_input"].is_string());
    assert_eq!(
        apply["invocation"]["conversation_id"],
        request["conversation_id"]
    );
    // Emulate the gate's async ack; the child itself executes as a real run.
    start(child, &child_graph);
    let child_events = drain();
    reply(parent, apply, json!({"status":"executing"}), Some("async"));
    let after_feedback = drain();
    let candidate_request = provider_request(&after_feedback);
    reply(
        child,
        provider_request(&child_events),
        json!({"finish_reason":"stop", "text":"Child after feedback"}),
        None,
    );
    drain();
    let child_result = host.result(child);
    let deferred = |id| json!({"run_id":apply["invocation"]["run_id"],"node_id":(id==invocation).then(||&apply["invocation"]["deferred_input"]),"id":id,"value":workflow_result(child_result["value"]["value"].as_str().unwrap())});
    assert!(!host.deferred_reply(&deferred("child-call")));
    assert!(host.deferred_reply(&deferred(invocation)));
    reply(
        parent,
        note,
        json!({"termination":{"kind":"code","code":0},"stdout":"","stderr":""}),
        None,
    );
    let waiting = drain();
    assert!(!waiting.iter().any(dispatched));
    reply(
        parent,
        candidate_request,
        json!({"finish_reason":"stop", "text":"Unpublished candidate"}),
        None,
    );
    let followup = drain();
    assert!(!host.has_ended(parent));
    let request = provider_request(&followup);
    let messages: Vec<_> = followup
        .iter()
        .filter_map(|e| e.get("fact"))
        .filter(|f| f["role"] == "user" && f["kind"] == "message_started")
        .collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["input_cause"], "internal_async_completion");
    assert!(messages[1].get("input_cause").is_none());
    for (message, text) in messages
        .iter()
        .zip(["Child after feedback", "Person after feedback"])
    {
        assert!(followup
            .iter()
            .filter_map(|e| e.get("fact"))
            .any(|f| f["message_id"] == message["message_id"] && f["chunk"]["data"] == text));
    }
    reply(
        parent,
        request,
        json!({"finish_reason":"stop", "text":"One published answer"}),
        None,
    );
    let terminal = drain();
    assert!(!terminal.iter().any(|event| event["kind"] == "tool.invoke"));
    let result = host.result(parent);
    assert_eq!(
        result["value"],
        json!({"constructor":"Ok","value":"One published answer"})
    );
}

#[test]
fn worker_cancel_settles_explicit_output() {
    for tools in [false, true] {
        check_worker_cancel(tools);
    }
}

fn check_worker_cancel(tools: bool) {
    let host = Stage::new();
    let run = "worker-cancel";
    let graph = compile(&host, include_str!("../fixtures/worker-cancel.mag")).unwrap();
    host.start(run, &graph);
    let initial = host.drain();
    let request = provider_request(&initial);
    let barrier = shell_step(&initial, None);
    let mut cancelled = request["request_id"].as_str().unwrap().to_owned();
    if tools {
        host.reply(request, json!({"finish_reason":"tool_calls", "tool_calls":[{"id":"echo","name":"echo","args":{}}]}), None);
        let batch = host.drain();
        cancelled = tool_invoke(&batch, "echo")["id"]
            .as_str()
            .unwrap()
            .to_owned();
    }
    host.reply(barrier, mock_barrier_result(), None);
    let reason = "user cancelled";
    let stopped = host.drain();
    assert_eq!(
        stopped
            .iter()
            .filter_map(|e| match e["kind"].as_str()? {
                "tool.cancel" => {
                    assert!(tools);
                    Some(&e["id"])
                }
                "conversation.provider.cancel.request" => {
                    assert!(!tools);
                    Some(&e["request_id"])
                }
                _ => None,
            })
            .collect::<Vec<_>>(),
        [&json!(cancelled)]
    );
    assert!(!stopped.iter().any(|e| dispatched(e)
        || turn_output(e, "Finished")
        || e.get("wire")
            .is_some_and(|wire| wire == "nefor.agent.Result")));
    let complete = host.result(run);
    assert_eq!(
        complete["value"],
        json!({"constructor":"Left","value":{"reason":reason}})
    );
}

fn mock_barrier_result() -> Value {
    json!({"termination":{"kind":"code","code":0},"stdout":"","stderr":""})
}

#[test]
fn worker_reuse_starts_the_next_task_after_the_workflows_of_the_first() {
    check_worker_reuse(false);
}

fn check_worker_reuse(cancelled: bool) {
    let host = Stage::new();
    let run = if cancelled {
        "worker-reuse-cancelled"
    } else {
        "worker-reuse"
    };
    let graph = compile(&host, include_str!("../fixtures/worker-reuse.mag")).unwrap();
    host.start(run, &graph);
    let drain = || host.drain();
    let initial = drain();
    let barrier = |from: &str| {
        initial
            .iter()
            .find(|e| e["kind"] == SHELL && e["node_id"] == from)
            .unwrap()
    };
    let child_call = |request, id| {
        host.reply(request, json!({"finish_reason":"tool_calls", "tool_calls":[{"id":id,"name":"mag-apply","args":{}}]}), None)
    };
    let ack = |call| host.reply(call, json!({"status":"executing"}), Some("async"));
    let relay = |call: &Event, text| {
        let reply = json!({"run_id":call["invocation"]["run_id"],"node_id":call["invocation"]["deferred_input"],"id":call["id"],"value":workflow_result(text)});
        assert!(host.deferred_reply(&reply));
    };
    child_call(provider_request(&initial), "child-a");
    let calls = drain();
    let tool_arrival = calls
        .iter()
        .find(|e| turn_output(e, "ToolCalls") && e["from"] == "worker.llm")
        .unwrap();
    let call = &tool_arrival["value"]["value"]["value"]["calls"][0];
    assert_eq!(call["id"], "child-a");
    assert_eq!(
        call["caller"]["value"]["conversation_id"],
        provider_request(&initial)["conversation_id"]
    );
    let child_a = tool_invoke(&calls, "mag-apply");
    ack(child_a);
    let a_final = drain();
    let handle = a_final
        .iter()
        .find(|e| e["kind"] == "mag.arrival" && e["wire"] == "generic-tool.ToolHandle")
        .expect("acknowledged child tool batch");
    let started = &handle["value"]["value"]["results"][0];
    assert_eq!(started["id"], "child-a");
    assert_eq!(
        started["origin"]["value"],
        call["caller"]["value"]["conversation_id"]
    );
    if cancelled {
        host.reply(barrier("deliver-cancel"), mock_barrier_result(), None);
    } else {
        host.reply(barrier("queue-b"), mock_barrier_result(), None);
        assert!(!drain().iter().any(dispatched));
        host.reply(
            provider_request(&a_final),
            json!({"finish_reason":"stop","text":"A provisional"}),
            None,
        );
        assert!(!drain().iter().any(dispatched));
        relay(child_a, "A child");
        host.reply(
            provider_request(&drain()),
            json!({"finish_reason":"stop","text":"A settled"}),
            None,
        );
    }
    let b_start = drain();
    assert!(b_start.iter().any(|e| e
        .get("fact")
        .is_some_and(|f| f["chunk"]["data"]["value"] == "Task B")));
    let b_request = provider_request(&b_start);
    if cancelled {
        relay(child_a, "A child");
    }
    child_call(b_request, "child-b");
    let b_calls = drain();
    ack(tool_invoke(&b_calls, "mag-apply"));
    let b_final = drain();
    relay(tool_invoke(&b_calls, "mag-apply"), "Fresh B child");
    host.reply(
        provider_request(&b_final),
        json!({"finish_reason":"stop","text":"B candidate"}),
        None,
    );
    let b_followup = drain();
    let all = [&b_calls, &b_final, &b_followup];
    assert_eq!(
        all.iter().flat_map(|events| events.iter()).any(|e| e
            .get("fact")
            .is_some_and(|f| f["chunk"]["data"] == "A child")),
        cancelled,
        "a workflow outlives only a cancelled task"
    );
    assert!(b_followup.iter().any(|e| e
        .get("fact")
        .is_some_and(|f| f["chunk"]["data"] == "Fresh B child")));
    host.reply(
        provider_request(&b_followup),
        json!({"finish_reason":"stop","text":"B settled"}),
        None,
    );
    let observed = drain();
    host.reply(shell_step(&observed, None), mock_barrier_result(), None);
    host.result(run);
}

#[test]
fn worker_reuse_after_cancel_collects_earlier_task_workflow_results() {
    check_worker_reuse(true);
}

/// The inbox collects whatever A's publication sets off for B's turn:
/// the feedback it triggers reaches B. A's draft never becomes B's
/// answer, and a cancel A's publication sets off does not cancel A.
#[test]
fn worker_publication_feedback_reaches_the_next_task_but_its_draft_does_not() {
    let run = "worker-publication";
    let host = Stage::new();
    let graph = compile(&host, include_str!("../fixtures/worker-publication.mag")).unwrap();
    host.start(run, &graph);
    let drain = || host.drain();
    let initial = drain();
    let provider = |events: &[Event], value| host.provide(provider_request(events), value);
    let write = |id, text| json!({"finish_reason":"tool_calls","tool_calls":[{"id":id,"name":"write_output","arguments":{"new_string":text}}]});
    let submit = |id| json!({"finish_reason":"tool_calls","tool_calls":[{"id":id,"name":"submit_output","arguments":{}}]});
    let arrive = |e: &&Event| {
        e["kind"] == "mag.arrival"
            && e["from"] == "parent.inbox"
            && e["wire"] == "nefor.agent.Result"
    };
    let queue_b = initial
        .iter()
        .find(|e| e["kind"] == SHELL && e["node_id"] == "queue-b")
        .unwrap();
    host.reply(queue_b, mock_barrier_result(), None);
    assert!(!drain().iter().any(|e| e["kind"] == "tool.invoke"));
    provider(&initial, write("draft-a", "[\"answer A\"]"));
    provider(&drain(), submit("commit-a"));
    let next = drain();
    let a = next.iter().filter(arrive).collect::<Vec<_>>();
    assert_eq!(a.len(), 2);
    assert_eq!(a[0]["value"]["value"]["value"], "answer A");
    assert_eq!(a[1]["value"]["dynamic"]["kind"], "complete");
    assert!(next
        .iter()
        .any(|e| e["kind"] == "mag.arrival" && e["from"] == "post-commit-note"));
    assert!(next
        .iter()
        .any(|e| e.get("from").is_some_and(|id| id == "callback-cancel")));
    assert!(
        !next
            .iter()
            .any(|e| e["kind"] == SHELL && e["node_id"] == "cancel-observed"),
        "committed A also cancelled"
    );
    let recorded_text = |events: &[Event], text| {
        events.iter().any(|e| {
            e.get("fact")
                .is_some_and(|f| f["chunk"]["data"]["value"] == text)
        })
    };
    assert!(recorded_text(&next, "Task B"));
    assert!(!recorded_text(&next, "Task from publication callback"));
    provider(&next, submit("attempt-stale"));
    let rejected = drain();
    assert_eq!(rejected.iter().filter(arrive).count(), 0);
    assert!(rejected
        .iter()
        .filter_map(|e| e.get("fact")?["result"].as_str())
        .any(|result| result.contains("draft_read_failed")));
    provider(&rejected, write("draft-b", "[\"answer B\"]"));
    provider(&drain(), submit("commit-b"));
    let revised = drain();
    assert_eq!(
        revised.iter().filter(arrive).count(),
        0,
        "B's candidate is revised with the feedback before it publishes"
    );
    assert!(
        revised.iter().any(|e| e
            .get("fact")
            .is_some_and(|f| f["chunk"]["data"] == "Feedback from committed collection")),
        "A's publication feedback reaches B's turn"
    );
    provider(&revised, submit("commit-b-revised"));
    let events = drain();
    let b = events.iter().filter(arrive).collect::<Vec<_>>();
    assert_eq!(b.len(), 2, "B publishes after the revision leg");
    assert_eq!(b[0]["value"]["value"]["value"], "answer B");
    assert_eq!(b[1]["value"]["dynamic"]["kind"], "complete");
    assert!(recorded_text(&events, "Task from publication callback"));
}

#[test]
fn worker_dynamic_nudges_hold_empty_and_nonempty_candidates() {
    for (run, draft) in [
        ("worker-empty", json!([])),
        ("worker-items", json!(["unpublished"])),
    ] {
        let host = Stage::new();
        let graph = compile(&host, include_str!("../fixtures/worker-dynamic-nudges.mag")).unwrap();
        host.start(run, &graph);
        let drain = || host.drain();
        let initial = drain();
        let receipt = |events: &[Event], operation: &str| {
            events
                .iter()
                .find_map(|e| {
                    let fact = e.get("fact")?;
                    let result = fact.get("result")?.as_str()?;
                    let parsed: Value = serde_json::from_str(result).ok()?;
                    (parsed["operation"] == operation).then_some(parsed)
                })
                .unwrap_or_else(|| panic!("missing draft receipt for {operation}: {events:?}"))
        };
        let provider = |events: &[Event], value| host.provide(provider_request(events), value);
        let write = |id, draft: &Value| json!({"id":id,"name":"write_output","arguments":{"new_string":draft.to_string(),"validate":true}});
        let submit = |id| json!({"finish_reason":"tool_calls","tool_calls":[{"id":id,"name":"submit_output","arguments":{}}]});
        provider(
            &initial,
            json!({"finish_reason":"tool_calls","tool_calls":[{"id":"child","name":"mag-apply","args":{}}, write("draft", &draft)]}),
        );
        let calls = drain();
        let apply = tool_invoke(&calls, "mag-apply");
        host.reply(apply, json!({"status":"executing"}), Some("async"));
        let candidate = drain();
        let barrier = |from: &str| {
            initial
                .iter()
                .find(|e| e["kind"] == SHELL && e["node_id"] == from)
                .unwrap()
        };
        host.reply(barrier("deliver-note"), mock_barrier_result(), None);
        let child = json!({"run_id":apply["invocation"]["run_id"],"node_id":apply["invocation"]["deferred_input"],"id":apply["id"],"value":workflow_result("Late child")});
        assert!(host.deferred_reply(&child));
        assert!(!drain().iter().any(|e| e["kind"] == "tool.invoke"));
        provider(&candidate, submit("candidate"));
        let followup = drain();
        assert!(!host.has_ended(run), "candidate settled the result");
        let published = |events: Vec<Event>| {
            events
                .into_iter()
                .filter(|e| {
                    e["kind"] == "mag.arrival"
                        && e.get("from").is_some_and(|from| from == "parent.inbox")
                        && e.get("wire")
                            .is_some_and(|wire| wire == "nefor.agent.Result")
                })
                .map(|e| e["value"].clone())
                .collect::<Vec<_>>()
        };
        assert!(published(followup.clone()).is_empty());
        for text in ["Person after feedback", "Late child"] {
            assert!(followup
                .iter()
                .any(|e| e.get("fact").is_some_and(|f| f["chunk"]["data"] == text)));
        }
        // A nudge admitted during the continuation can revise even a
        // resubmission of the original draft; no candidate is leaked.
        host.reply(barrier("deliver-later-note"), mock_barrier_result(), None);
        assert!(!drain().iter().any(|e| e["kind"] == "tool.invoke"));
        provider(&followup, submit("second-candidate"));
        let second_followup = drain();
        let original = receipt(&candidate, "write");
        let resubmitted = receipt(&second_followup, "submit");
        assert_eq!(resubmitted["submission"], "accepted", "{resubmitted}");
        assert_eq!(resubmitted["draft"], original["draft"]);
        assert!(published(second_followup.clone()).is_empty());
        assert!(!host.has_ended(run));
        assert!(second_followup.iter().any(|e| e
            .get("fact")
            .is_some_and(|f| f["chunk"]["data"] == "Person during continuation")));
        provider(
            &second_followup,
            json!({"finish_reason":"tool_calls","tool_calls":[json!({"id":"rewrite","name":"write_output","arguments":{"old_string":draft.to_string(),"new_string":"[\"first\",\"second\"]","validate":true}})]}),
        );
        let revised = drain();
        let edit = receipt(&revised, "edit");
        assert_eq!(edit["draft"], original["draft"]);
        assert_eq!(edit["write"], "saved", "{edit}");
        provider(&revised, submit("final"));
        let events = drain();
        let output = published(events);
        assert_eq!(output.len(), 3, "{output:?}");
        let collection = output[2]["dynamic"]["collection"].as_str().unwrap();
        for (index, text) in ["first", "second"].into_iter().enumerate() {
            assert_eq!(
                output[index]["value"],
                json!({"constructor":"Ok","value":text})
            );
            assert_eq!(
                output[index]["dynamic"],
                json!({"kind":"item","collection":collection,"index":index})
            );
        }
        assert!(output.iter().all(|v| v.get("collection_seq").is_none()));
        let result = host.result(run);
        assert_eq!(
            result["dynamic"],
            json!({"kind":"complete","collection":collection,"count":2})
        );
    }
}

#[test]
fn authored_structured_model_submits_a_typed_value_without_an_executor() {
    let host = Stage::new();
    let run = "authored-structured";
    let graph = compile(&host, include_str!("../fixtures/model-node/structured.mag")).unwrap();
    host.start(run, &graph);
    let turn = |call: Value| {
        let events = host.drain();
        assert!(!events
            .iter()
            .any(|e| e.get("wire").and_then(Value::as_str) == Some("nefor.tools.ToolCalls")));
        assert!(!host.has_ended(run));
        host.provide_to(
            run,
            provider_request(&events),
            json!({"finish_reason":"tool_calls","tool_calls":[call]}),
        );
    };
    let review = json!({"accepted":true,"count":2});
    turn(
        json!({"id":"write","name":"write_output","arguments":{"new_string":review.to_string(),"validate":true}}),
    );
    turn(json!({"id":"submit","name":"submit_output","arguments":{}}));
    host.drain();
    let result = host.result(run);
    assert_eq!(result["value"], json!({"constructor":"Ok","value":review}));
    assert!(result.get("dynamic").is_none());
}

#[test]
fn authored_dynamic_turn_releases_nudges_at_explicit_completion() {
    for draft in [json!(["second", "first", "second"]), json!([])] {
        check_dynamic_turn(draft, false, false);
    }
}

#[test]
fn authored_dynamic_turn_settles_only_on_stream_completion() {
    for draft in [json!(["second", "first", "second"]), json!([])] {
        check_dynamic_turn(draft, true, false);
    }
}

#[test]
fn authored_dynamic_turn_settles_provider_error_without_releasing_nudges() {
    check_dynamic_turn(json!([]), true, true);
}

#[test]
fn authored_dynamic_turn_settles_explicit_provider_interrupts() {
    for run in ["finish-reason", "observation"] {
        let host = Stage::new();
        let source = include_str!("../fixtures/dynamic-turn.mag")
            .replace("], terminal_edges)", "], stream_edges)");
        let graph = compile(&host, &source).unwrap();
        host.start(run, &graph);
        let events = host.drain();
        let request = provider_request(&events);
        let id = request["request_id"].as_str().unwrap();
        let observe = |event: &str| {
            host.act("conversation-manager", &json!({"kind":"conversation.provider.event","event":event,"provider":request["provider"],"conversation_id":request["conversation_id"],"request_id":id,"text":"Partial answer","message":"mock interrupt"}))
        };
        observe("text_delta");
        let partial = host.drain();
        assert!(
            partial.iter().any(|e| e
                .get("fact")
                .is_some_and(|f| f["kind"] == "message_started" && f["role"] == "assistant")),
            "{partial:?}"
        );
        if run == "finish-reason" {
            let interrupted = json!({"finish_reason":"interrupted", "error":"mock interrupt", "text":"", "tool_calls":[{"id":"must-not-run", "name":"mag-apply", "arguments":{}}]});
            host.provide_to(run, request, interrupted);
        } else {
            observe("interrupted");
            host.provide(
                request,
                json!({"finish_reason":"stop", "text":"Partial answer"}),
            );
        }
        let settled = host.drain();
        let result = host.result(run);
        assert_eq!(result["value"]["constructor"], "Error");
        assert_eq!(
            result["value"]["value"]["reason"]["constructor"],
            "ProviderError"
        );
        assert_eq!(
            result["value"]["value"]["reason"]["value"]["message"],
            "mock interrupt"
        );
        assert!(result.get("dynamic").is_none());
        let terminal_facts: Vec<_> = settled
            .iter()
            .filter_map(|e| e.get("fact"))
            .filter_map(|f| f["kind"].as_str())
            .filter(|kind| {
                [
                    "message_completed",
                    "message_interrupted",
                    "turn_completed",
                    "turn_interrupted",
                    "turn_failed",
                ]
                .contains(kind)
            })
            .collect();
        assert_eq!(terminal_facts, ["message_interrupted", "turn_interrupted"]);
        assert!(
            !settled.iter().any(|e| e["kind"] == "tool.invoke"),
            "{settled:?}"
        );
        host.provide(request, json!({"finish_reason":"stop"}));
        assert!(host.drain().is_empty());
        assert!(settled
            .iter()
            .any(|e| e["kind"] == "mag.actor_killed" && e["id"] == "inbox"));
        assert!(!settled.iter().any(|e| e["kind"] == "tool.cancel"));
    }
}

#[test]
fn authored_dynamic_turn_hard_teardown_in_tool_leg_does_not_refire() {
    let host = Stage::new();
    let run = "dynamic-tool-kill";
    let source = include_str!("../fixtures/dynamic-turn.mag")
        .replace("], terminal_edges)", "], stream_edges)");
    let graph = compile(&host, &source).unwrap();
    host.start(run, &graph);
    let started = host.drain();
    let provider = provider_request(&started);
    let calls = json!({"finish_reason":"tool_calls", "tool_calls":[
        {"id":"pending", "name":"mag-apply", "arguments":{}},
        {"id":"settled", "name":"mag-apply", "arguments":{}}
    ]});
    host.provide(provider, calls);
    let round = host.drain();
    let ids: Vec<_> = round
        .iter()
        .filter(|e| e["kind"] == "tool.invoke" && e["name"] == "mag-apply")
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    let [pending, settled] = ids[..] else {
        panic!("expected two calls: {round:?}")
    };
    host.tool_result(settled, &json!({"text":"settled sibling"}), None);
    host.kill(run);
    let reaped = host.drain();
    assert!(!reaped.iter().any(|e| e["kind"] == "tool.invoke"));
    assert_eq!(
        reaped
            .iter()
            .filter(|e| e["kind"] == "tool.cancel")
            .map(|e| e["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [pending]
    );
    assert!(reaped
        .iter()
        .any(|e| e["kind"] == "mag.actor_killed" && e["id"] == "inbox"));
    assert!(!host.tool_result(pending, &json!({"text":"too late"}), None));
}

#[test]
fn worker_requests_a_deferred_reply_only_for_a_workflow_it_starts() {
    let host = Stage::new();

    let run = "deferred-start";
    let source = r#"
import nefor.{>>>, AgentConfig, AuthoredModel, ResolvedModel, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph, disabled_compaction, no_reasoning_effort, source}

let resolve: fn(Unit) -> AuthoredModel = |_| => AuthoredModel.ResolvedModel(ResolvedModel {
  model: "mock-model", provider: "mock-provider", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction,
})
let config = AgentConfig<Unit> {model: nil, system: "Test workflow feedback.",
  toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["lookup", "mag-apply"]},
}
compile_graph(source("task", "Test") >>> agent<Unit, String, TextAnswer>("worker", resolve, config))
"#;
    let graph = compile(&host, source).unwrap();
    host.start(run, &graph);
    let events = host.drain();
    let request = provider_request(&events);
    let batch = json!({"finish_reason":"tool_calls", "tool_calls":[
        {"id":"child", "name":"mag-apply", "arguments":{}},
        {"id":"sibling", "name":"lookup", "arguments":{}}
    ]});
    host.provide_to(run, request, batch);
    let events = host.drain();
    for (name, deferred) in [("mag-apply", true), ("lookup", false)] {
        let call = tool_invoke(&events, name);
        let input = call["invocation"].get("deferred_input");
        assert_eq!(input.is_some(), deferred, "{name}");
        assert_eq!(call["args"]["allowlist"], json!(["lookup", "mag-apply"]));
        assert_eq!(call["args"]["approval_policy"], "ReadOnly");
    }
}

fn check_dynamic_turn(draft: Value, settle: bool, provider_error: bool) {
    let host = Stage::new();
    let run = if settle {
        "dynamic-settlement"
    } else {
        "dynamic-followup"
    };
    let source = include_str!("../fixtures/dynamic-turn.mag");
    let source = if settle {
        source.replace("], terminal_edges)", "], stream_edges)")
    } else {
        source.to_owned()
    };
    let graph = compile(&host, &source).unwrap();
    host.start(run, &graph);
    let drain = || host.drain();
    let request = |events: &[Event]| provider_request(events).clone();
    let respond = |request: &Event, result| host.provide_to(run, request, result);
    let assert_held = |events: &[Event]| {
        assert!(
            !events.iter().any(|e| turn_output(e, "Finished")
                || e.get("wire").unwrap_or(&Value::Null) == "nefor.agent.Result"
                || (e.get("fact").unwrap_or(&Value::Null)["kind"] == "message_started"
                    && e.get("fact").unwrap_or(&Value::Null)["role"] == "user")),
            "{events:?}"
        );
        assert!(!host.has_ended(run));
    };
    let activity = |events: &[Event]| -> Vec<&'static str> {
        events
            .iter()
            .filter_map(|e| match e["kind"].as_str()? {
                "mag.firing" if e.get("id")?.as_str()? == "model" => Some("firing"),
                "mag.actor_busy" if e.get("id")?.as_str()? == "model" => Some("busy"),
                "mag.actor_idle" if e.get("id")?.as_str()? == "model" => Some("idle"),
                "mag.arrival" if turn_output(e, "Finished") => Some("finished"),
                "conversation.provider.invoke.request" => Some("request"),
                _ => None,
            })
            .collect()
    };
    let initial = drain();
    // Direct prompt delivery already opens the window.
    assert_eq!(activity(&initial), ["firing", "busy", "request"]);
    respond(
        &request(&initial),
        json!({"finish_reason":"tool_calls", "tool_calls":[
            {"id":"async","name":"mag-apply","arguments":{"marker":"deliver"}},
            {"id":"hold-round","name":"mag-apply","arguments":{"marker":"hold"}},
            {"id":"draft","name":"write_output","arguments":{"new_string":draft.to_string(),"validate":true}}
        ]}),
    );
    let calls = drain();
    assert_held(&calls);
    let invoke = |marker: &str| {
        let call = calls
            .iter()
            .find(|e| {
                e.get("args")
                    .is_some_and(|args| args["args"]["marker"] == marker)
            })
            .unwrap();
        assert!(call["invocation"]["deferred_input"].is_string());
        call["id"].as_str().unwrap()
    };
    let ack = |id| {
        host.tool_result(id, &json!({"status":"executing"}), Some("async"));
    };
    let id = invoke("deliver");
    ack(id);
    let reply = json!({"run_id":run,"node_id":calls.iter().find(|e|e.get("id").is_some_and(|v|v==id)).unwrap()["invocation"]["deferred_input"],"id":id,"value":workflow_result("From a workflow")});
    assert!(host.deferred_reply(&reply));
    let deferred = drain();
    assert!(deferred
        .iter()
        .any(|e| e.get("wire").and_then(Value::as_str) == Some("nefor.turn.WorkflowResult")));
    assert_held(&deferred);
    ack(invoke("hold"));
    let round = drain();
    // Neither held value may ride on the tool feedback, even though
    // both are already in the inbox when the round resumes.
    assert_held(&round);
    // The model is told to submit, in the same turn.
    host.provide(
        &request(&round),
        json!({"finish_reason":"stop","text":"Not submitted"}),
    );
    let retry = drain();
    assert_held(&retry);
    let terminal = if provider_error {
        json!({"finish_reason":"error","error":"mock failure"})
    } else {
        json!({"finish_reason":"tool_calls","tool_calls":[
            {"id":"submit","name":"submit_output","arguments":{}}
        ]})
    };
    respond(&request(&retry), terminal);
    let completed = drain();
    let model_arrivals: Vec<_> = completed
        .iter()
        .filter(|e| {
            e["kind"] == "mag.arrival" && e.get("from").unwrap_or(&Value::Null) == "model.publish"
        })
        .collect();
    if provider_error {
        let result = host.result(run);
        assert!(result.get("dynamic").is_none());
        assert_eq!(result["value"]["constructor"], "Error");
        assert_eq!(
            result["value"]["value"]["reason"]["constructor"],
            "ProviderError"
        );
        assert_eq!(
            result["value"]["value"]["reason"]["value"]["message"],
            "mock failure"
        );
        assert!(
            !completed.iter().any(|e| {
                e["kind"] == "conversation.provider.invoke.request"
                    || (e.get("fact").unwrap_or(&Value::Null)["kind"] == "message_started"
                        && e.get("fact").unwrap_or(&Value::Null)["role"] == "user")
            }),
            "held nudges refired the provider after terminal Error: {completed:?}"
        );
        assert_eq!(model_arrivals.len(), 1, "{model_arrivals:?}");
        assert_eq!(model_arrivals[0]["wire"], "nefor.agent.Result");
        return;
    }
    let items = draft.as_array().unwrap();
    assert_eq!(model_arrivals.len(), items.len() + 1, "{model_arrivals:?}");
    assert!(model_arrivals
        .iter()
        .all(|e| e["value"].get("collection_seq").is_none()));
    let marker = &model_arrivals[items.len()]["value"];
    let collection = marker["dynamic"]["collection"].as_str().unwrap();
    for (index, item) in items.iter().enumerate() {
        let value = &model_arrivals[index]["value"];
        assert_eq!(value["value"], json!({"constructor":"Ok","value":item}));
        assert_eq!(
            value["dynamic"],
            json!({"kind":"item","collection":collection,"index":index})
        );
    }
    assert_eq!(
        marker["dynamic"],
        json!({"kind":"complete","collection":collection,"count":items.len()})
    );
    if settle {
        let result = host.result(run);
        assert_eq!(result["dynamic"], marker["dynamic"]);
        assert_eq!(result["value"], json!({"constructor":"Ok", "value":null}));
    } else {
        let messages: Vec<_> = completed
            .iter()
            .filter_map(|e| {
                let fact = e.get("fact")?;
                if fact["kind"] != "message_started" || fact["role"] != "user" {
                    return None;
                }
                let text = completed
                    .iter()
                    .filter_map(|e| e.get("fact"))
                    .find(|chunk| {
                        chunk["kind"] == "content_chunk_appended"
                            && chunk["message_id"] == fact["message_id"]
                    })
                    .unwrap()["chunk"]["data"]
                    .as_str()
                    .unwrap();
                Some((text, fact["input_cause"].as_str()))
            })
            .collect();
        assert_eq!(
            messages,
            [
                ("From a person", None),
                ("From a workflow", Some("internal_async_completion"))
            ]
        );
        // The inbox decides after the model settles.
        assert_eq!(
            activity(&completed),
            ["idle", "finished", "firing", "busy", "request"]
        );
        let followup = request(&completed);
        assert_ne!(followup, request(&retry));
        assert!(activity(&drain()).is_empty());

        // A failed provider reply settles the fresh turn without a retry
        // or an additional nudge from the fixture's tool-call edge.
        respond(
            &followup,
            json!({"finish_reason":"error","error":"mock failure"}),
        );
        assert_eq!(activity(&drain()), ["idle", "finished"]);
        assert!(activity(&drain()).is_empty());
        assert!(!host.has_ended(run));
    }
}

#[test]
fn authored_repeat_collections_reach_context() {
    check_repeat_collections(false);
}

#[test]
fn authored_repeat_collections_through_traverse() {
    check_repeat_collections(true);
}

fn check_repeat_collections(traverse: bool) {
    let host = Stage::new();
    let run = if traverse {
        "repeat-traverse"
    } else {
        "repeat-context"
    };
    let source = include_str!("../fixtures/repeat-collections.mag");
    let source = if traverse {
        source.replace(
            "let collector = context<String>(\"collect\")",
            "let collector = traverse(\"workers\", identity<String>(\"worker\")) >>> context<String>(\"collect\")",
        )
    } else {
        source.to_owned()
    };
    host.start(run, &compile(&host, &source).unwrap());
    let drain = || host.drain();
    let request = |events: &[Event]| provider_request(events).clone();
    let respond = |request: &Event, result| host.provide_to(run, request, result);
    let mut next = request(&drain());
    let mut collections = Vec::new();
    for (round, draft) in [json!(["b", "a", "b"]), json!(["followup"]), json!([])]
        .into_iter()
        .enumerate()
    {
        let mut calls = vec![
            json!({"id":format!("draft-{round}"),"name":"write_output","arguments":{"new_string":draft.to_string(),"validate":true}}),
        ];
        if round < 2 {
            calls.push(json!({"id":format!("nudge-{round}"),"name":"mag-apply","arguments":{"marker":"queue a person nudge"}}));
        }
        respond(
            &next,
            json!({"finish_reason":"tool_calls", "tool_calls":calls}),
        );
        let feedback = drain();
        let feedback = if round < 2 {
            let tool = tool_invoke(&feedback, "mag-apply")["id"].as_str().unwrap();
            host.tool_result(tool, &json!({"status":"executing"}), Some("async"));
            drain()
        } else {
            feedback
        };
        respond(
            &request(&feedback),
            json!({"finish_reason":"tool_calls","tool_calls":[
                {"id":format!("submit-{round}"),"name":"submit_output","arguments":{}}
            ]}),
        );
        let events = drain();
        assert!(!host.has_ended(run));
        let markers = |actor: &str| -> Vec<_> {
            events
                .iter()
                .filter(|e| {
                    e["kind"] == "mag.arrival"
                        && e.get("from").and_then(Value::as_str) == Some(actor)
                })
                .filter_map(|e| e.get("value")?.get("dynamic"))
                .filter(|dynamic| dynamic["kind"] == "complete")
                .collect()
        };
        let markers_from_model = markers("model.publish");
        assert_eq!(markers_from_model.len(), 1);
        let marker = markers_from_model[0];
        let collection = marker["collection"].as_str().unwrap();
        assert!(!collections.contains(&collection.to_owned()));
        collections.push(collection.to_owned());
        assert_eq!(marker["count"], draft.as_array().unwrap().len());
        if traverse {
            assert_eq!(markers("workers.output"), [marker]);
        }
        let collected: Vec<_> = events
            .iter()
            .filter(|e| {
                e["kind"] == "mag.arrival"
                    && e.get("from").and_then(Value::as_str) == Some("collect")
                    && e.get("wire").and_then(Value::as_str) == Some("generic-provider.ProviderOut")
            })
            .map(|e| &e["value"]["value"]["content"]["value"])
            .collect();
        assert_eq!(collected, [&draft]);
        if round < 2 {
            next = request(&events);
        }
    }
    host.kill(run);
}
