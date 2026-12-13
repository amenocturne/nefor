use super::{deadline, isolated_example, one, run, success};
use serde_json::{json, Value};
use std::fs;

struct Trace {
    receipts: Vec<Value>,
    events: Vec<Value>,
}

fn apply(case: &str, count: usize) -> Trace {
    let dir = isolated_example("model-prompt-");
    let config = dir.join("fixture-config");
    fs::write(
        config.join("mock-provider/acceptance.lua"),
        include_str!("model_prompt_backend.lua")
            .replace("__PROGRAM__", include_str!("model_prompt.mag"))
            .replace("__CASE__", case),
    )
    .unwrap();
    fs::write(
        config.join("test-fixture.lua"),
        include_str!("model_prompt_fixture.lua").replace("__CASE__", case),
    )
    .unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "auto",
            "--format",
            "json",
            "--prompt",
            "probe",
        ],
    );
    let trace = fs::read_to_string(dir.join("prompt.jsonl"));
    assert!(!dir.join("refused.txt").exists());
    fs::remove_dir_all(dir).unwrap();
    let response: Value = serde_json::from_str(&success(&output)).unwrap();
    assert_eq!(response["status"], "success", "{response}");
    let answers: Vec<Value> = serde_json::from_str(response["answer"].as_str().unwrap()).unwrap();
    assert_eq!(answers.len(), count, "{response}");
    let receipts = answers
        .into_iter()
        .map(|v| {
            let receipt = match v {
                Value::String(s) => serde_json::from_str(&s).unwrap_or_else(|_| panic!("{s}")),
                other => other,
            };
            assert_eq!(receipt["status"], "completed", "{receipt}");
            receipt
        })
        .collect();
    let events: Vec<Value> = trace
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for kind in [
        "graph.node.model_prompt",
        "conversation.provider.invoke.request",
    ] {
        let total = events
            .iter()
            .map(|row| &row["body"])
            .filter(|b| {
                b["kind"] == kind
                    && (b["model"] == "prompt-probe" || b["params"]["model"] == "prompt-probe")
            })
            .count();
        assert_eq!(total, count, "{kind}");
    }
    Trace { receipts, events }
}

struct Round<'a> {
    system: &'a str,
    request: &'a Value,
    invoke: usize,
    terminal: usize,
    done: usize,
}

impl Trace {
    fn body(&self, index: usize) -> &Value {
        &self.events[index]["body"]
    }

    fn round(&self, index: usize, outcome: &str, assistant: Option<&str>) -> Round<'_> {
        let events = &self.events;
        let receipt = &self.receipts[index];
        let fire = one(events, "graph.node.model_prompt", |b| {
            b["run_id"] == receipt["run_id"]
        });
        let slot = self.body(fire);
        assert_eq!(
            slot["input"],
            json!({"constructor":"Left","value":"single question"})
        );
        assert_eq!(slot["params"]["tools"], json!([]));
        let done = one(events, "graph.node.done", |b| {
            b["run_id"] == slot["run_id"] && b["node_id"] == slot["node_id"]
        });
        let result = &receipt["result"]["value"];
        assert_eq!(
            self.body(done),
            &json!({
                "kind":"graph.node.done", "run_id":slot["run_id"], "node_id":slot["node_id"],
                "firing_id":slot["firing_id"], "output":{"wire":"nefor.agent.Result","value":result}
            })
        );
        if outcome == "turn_completed" {
            assert_eq!(result, &json!({"constructor":"Ok","value":"answer"}));
        } else {
            let message = result["value"]["reason"]["value"]["message"]
                .as_str()
                .unwrap();
            let expected = if outcome == "turn_failed" {
                "conversation_watermark_stale"
            } else {
                "interrupt"
            };
            assert!(message.to_lowercase().contains(expected), "{message}");
            assert_eq!(
                result,
                &json!({"constructor":"Error","value":{
                    "last_output":null,"reason":{"constructor":"ProviderError","value":{
                        "message":message,"detail":{"present":false,"value":""}
                    }}
                }})
            );
        }
        let invoke = fire
            + one(
                &events[fire..done],
                "conversation.provider.invoke.request",
                |b| b["model"] == "prompt-probe",
            );
        let request = self.body(invoke);
        let cid = &request["conversation_id"];
        let id = &request["request_id"];
        assert!(cid.is_string() && id.is_string());
        assert_ne!(id, &slot["firing_id"]);
        assert_eq!(request["provider"], "mock-plugin");
        assert_eq!(request["approval_policy"], "ReadOnly");
        assert_eq!(request["reasoning_effort"], "medium");
        for field in [
            "input",
            "system",
            "messages",
            "history",
            "prompt",
            "request",
            "conversation_context",
        ] {
            assert!(request.get(field).is_none(), "{request}");
        }
        assert!(request.get("tools").is_none_or(|v| v == &json!([])));
        let accepted = |kind: &str, matches: &dyn Fn(&Value) -> bool| {
            one(events, "conversation.fact.recorded", |b| {
                let f = &b["event"];
                f["conversation_id"] == *cid && f["kind"] == kind && matches(f)
            })
        };
        let message = |role: &str, content: &str| {
            let start = accepted("message_started", &|f| f["role"] == role);
            let mid = &self.body(start)["event"]["message_id"];
            let chunk = accepted("content_chunk_appended", &|f| f["message_id"] == *mid);
            assert_eq!(
                self.body(chunk)["event"]["chunk"],
                json!({"kind":"text","data":content})
            );
            let close = if role == "assistant" && outcome == "turn_interrupted" {
                "message_interrupted"
            } else {
                "message_completed"
            };
            let end = accepted(close, &|f| f["message_id"] == *mid);
            assert!(fire < start && start < chunk && chunk < end);
            end
        };
        let prompt = slot["params"]["system"].as_str().unwrap();
        assert_eq!(
            prompt
                .lines()
                .filter(|line| *line == "single instruction")
                .count(),
            1
        );
        let system = message("system", prompt);
        let user = message("user", "single question");
        assert!(system < user && user < invoke);
        assert_eq!(
            request["context_watermark"],
            self.body(user)["event"]["sequence"]
        );
        let terminal = accepted(outcome, &|_| true);
        assert!(invoke < terminal && terminal < done);
        if let Some(text) = assistant {
            let end = message("assistant", text);
            assert!(invoke < end && end < terminal);
        }
        for (i, row) in events.iter().enumerate() {
            let b = &row["body"];
            if b["kind"] == "conversation.fact.append" && b["fact"]["conversation_id"] == *cid {
                let fact = &b["fact"];
                let ack = accepted(fact["kind"].as_str().unwrap(), &|f| {
                    f["event_id"] == fact["event_id"]
                });
                assert!(fire < i && i < ack && ack <= terminal);
                if i < invoke {
                    assert!(ack < invoke);
                }
            }
            if b["kind"] == "conversation.fact.recorded" && b["event"]["conversation_id"] == *cid {
                assert!(i <= terminal, "late canonical write: {b}");
                if matches!(
                    b["event"]["kind"].as_str(),
                    Some("turn_completed" | "turn_failed" | "turn_interrupted")
                ) {
                    assert_eq!(i, terminal);
                }
            }
        }
        Round {
            system: prompt,
            request,
            invoke,
            terminal,
            done,
        }
    }

    fn native(&self, round: &Round<'_>) -> usize {
        let same = |b: &Value| b["request_id"] == round.request["request_id"];
        let generated = one(&self.events, "conversation.provider.invoke", same);
        assert_eq!(
            self.body(generated)["watermark"],
            round.request["context_watermark"]
        );
        let delivered = one(&self.events, "test.native", |b| {
            same(b) && b["operation"] == "generate"
        });
        assert!(round.invoke < generated && generated < delivered && delivered < round.terminal);
        let request = &self.body(delivered)["request"];
        assert_eq!(request["model"], "prompt-probe");
        assert!(request.get("tools").is_none_or(|v| v == &json!([])));
        let mut context = vec![];
        if let Some(system) = request["system"].as_str() {
            context.push(("system", system));
        }
        let messages = request
            .pointer("/input/messages")
            .unwrap_or(&request["messages"]);
        for m in messages.as_array().unwrap() {
            context.push((m["role"].as_str().unwrap(), m["content"].as_str().unwrap()));
        }
        assert_eq!(
            context,
            [("system", round.system), ("user", "single question")]
        );
        delivered
    }
}

#[test]
fn model_prompt_success() {
    if deadline::supervise() {
        return;
    }
    let trace = apply("success", 1);
    let round = trace.round(0, "turn_completed", Some("answer"));
    let native = trace.native(&round);
    let completed = one(&trace.events, "conversation.provider.event", |b| {
        b["request_id"] == round.request["request_id"] && b["event"] == "completed"
    });
    assert!(native < completed && completed < round.terminal);
}

#[test]
fn model_prompt_manager_rejection() {
    if deadline::supervise() {
        return;
    }
    let trace = apply("reject", 1);
    let round = trace.round(0, "turn_failed", None);
    let rejected = one(
        &trace.events,
        "conversation.provider.invoke.rejected",
        |b| b["request_id"] == round.request["request_id"],
    );
    assert_eq!(trace.events[rejected]["from"], "conversation-manager");
    assert_eq!(trace.body(rejected)["code"], "conversation_watermark_stale");
    assert!(round.invoke < rejected && rejected < round.terminal);
    for row in &trace.events {
        let b = &row["body"];
        assert_ne!(b["kind"], "test.native");
        if b["kind"] == "conversation.provider.invoke" {
            assert_ne!(b["conversation_id"], round.request["conversation_id"]);
        }
    }
}

#[test]
fn model_prompt_interrupt_then_late_terminal() {
    if deadline::supervise() {
        return;
    }
    let trace = apply("interrupt", 2);
    let first = trace.round(0, "turn_interrupted", Some("partial"));
    let native = trace.native(&first);
    let events = &trace.events;
    let same = |b: &Value| b["request_id"] == first.request["request_id"];
    let delta = one(events, "conversation.provider.event", same);
    assert_eq!(trace.body(delta)["event"], "text_delta");
    assert_eq!(trace.body(delta)["text"], "partial");
    let interrupt = one(events, "graph.node.cancel", |b| {
        b["reason"] == "interrupt" && b["run_id"] == trace.receipts[0]["run_id"]
    });
    let cancel = one(events, "conversation.provider.cancel.request", same);
    let forwarded = one(events, "conversation.provider.cancel", same);
    let observed = one(events, "test.native", |b| {
        same(b) && b["operation"] == "cancel"
    });
    let late = one(events, "test.native", |b| {
        same(b) && b["operation"] == "completed"
    });
    assert_eq!(trace.body(late)["result"]["text"], "late");
    assert!(native < delta && delta < interrupt && interrupt < cancel && cancel < first.done);
    assert!(cancel < forwarded && forwarded < observed && observed < late && first.done < late);
    let rejected = one(events, "conversation.provider.event.rejected", same);
    assert_eq!(trace.body(rejected)["code"], "provider_request_not_found");
    assert!(late < rejected);
    let next = trace.round(1, "turn_completed", Some("answer"));
    assert!(late < next.invoke);
    trace.native(&next);
    assert_ne!(first.request["request_id"], next.request["request_id"]);
    assert_ne!(
        first.request["conversation_id"],
        next.request["conversation_id"]
    );
}
