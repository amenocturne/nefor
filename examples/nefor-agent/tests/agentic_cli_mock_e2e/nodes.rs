//! A workflow that a worker starts, and what the worker is told when it ends.

use super::{deadline, nefor::Nefor};

#[test]
fn example_relays_a_bounded_deferred_result_to_its_worker() {
    if deadline::supervise() {
        return;
    }
    verify_deferred_worker(false);
}

/// The child job finishes and its relay reaches MAG while the worker's own
/// async gate response ("Started") is still held in transit. The worker must
/// still see Started first and then exactly one completion nudge.
#[test]
fn example_orders_a_deferred_result_that_overtakes_its_gate_response() {
    if deadline::supervise() {
        return;
    }
    verify_deferred_worker(true);
}

fn verify_deferred_worker(overtake: bool) {
    let nefor = Nefor::new(include_str!("deferred_worker_provider.lua"));
    let hook = include_str!("deferred_worker_overtake.lua");
    nefor.hook(&format!("return (function(...)\n{hook}\nend)({overtake})"));
    let output = nefor.exec(&[
        "--one-shot",
        "--json",
        "--permission-mode",
        "yolo",
        "DEFERRED_WORKER_PROBE",
    ]);
    output.answer();
    let session = output.session();
    let bodies = nefor.saved(&session);
    assert!(bodies.iter().any(|e| e["kind"] == "mag.run_result"
        && e["result"]["value"]["value"] == "Worker consumed deferred child."));
    let relay = bodies
        .iter()
        .find(|e| {
            e["kind"] == "mag.deferred_reply"
                && e["value"]["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("child-start:"))
        })
        .unwrap();
    let invocation = bodies
        .iter()
        .find(|row| {
            row["kind"] == "tool-gate.tool.invoke"
                && row["invocation"]["capability_id"] == relay["id"]
        })
        .expect("deferred reply must retain the originating capability id");
    let owner = &invocation["invocation"];
    assert!(owner["deferred_input"].is_string());
    assert_eq!(owner["principal"], "subagent");
    assert_eq!(owner["session_id"], session);
    let nudges: Vec<_> = bodies
        .iter()
        .filter(|row| {
            row["kind"] == "conversation.fact.recorded"
                && row["event"]["kind"] == "message_started"
                && row["event"]["input_cause"] == "internal_async_completion"
                && row["event"]["conversation_id"] == owner["conversation_id"]
        })
        .map(|row| &row["event"])
        .collect();
    assert_eq!(
        nudges.len(),
        1,
        "deferred child nudges its owning worker exactly once"
    );
    let nudge = nudges[0];
    assert_eq!(nudge["run_id"], owner["run_id"]);
    assert_eq!(nudge["role"], "user");
    {
        let cap = relay["id"].as_str().unwrap();
        assert_eq!(
            nefor.read("overtake-trace"),
            format!("hold {cap}\nrelay {cap}\nrelease {cap}\n")
        );
        let ack = bodies
            .iter()
            .find(|row| {
                row["kind"] == "tool.result"
                    && row["id"] == cap
                    && row["completion_delivery"] == "async"
            })
            .unwrap();
        let job = &ack["output"]["run_id"];
        assert!(job.is_string());
        let terminal = bodies
            .iter()
            .position(|row| row["kind"] == "mag.run_result" && row["run_id"] == *job)
            .unwrap();
        let relay_position = bodies
            .iter()
            .position(|row| std::ptr::eq(row, relay))
            .unwrap();
        let barrier = bodies
            .iter()
            .position(|row| {
                row["kind"] == "mag.pong" && row["in_reply_to"] == format!("test-overtake:{cap}")
            })
            .unwrap();
        let receipts: Vec<_> = bodies
            .iter()
            .enumerate()
            .filter(|(_, row)| row["kind"] == "mag.deferred_reply_received" && row["id"] == cap)
            .collect();
        assert!(
            receipts.is_empty(),
            "successful deferred input sends no reply"
        );
        assert!(terminal < relay_position && relay_position < barrier);
        let started: Vec<_> = bodies
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                let event = &row["event"];
                row["kind"] == "conversation.fact.recorded"
                    && event["kind"] == "tool_result_recorded"
                    && event["completion_delivery"] == "async"
                    && event["conversation_id"] == owner["conversation_id"]
                    && event["run_id"] == owner["run_id"]
                    && event["result"]
                        .as_str()
                        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                        .is_some_and(|result| {
                            result["run_id"] == *job && result["status"] == "executing"
                        })
            })
            .collect();
        assert_eq!(started.len(), 1);
        let consumed = bodies
            .iter()
            .position(|row| std::ptr::eq(&row["event"], nudge))
            .unwrap();
        if overtake {
            assert!(barrier < started[0].0 && started[0].0 < consumed);
        } else {
            assert!(started[0].0 < terminal && barrier < consumed);
        }
    }
    assert!(bodies.iter().any(|row| {
        row["kind"] == "conversation.fact.recorded"
            && row["event"]["message_id"] == nudge["message_id"]
            && row["event"]["chunk"]["data"]
                .as_str()
                .is_some_and(|text| text.contains("child-start:"))
    }));
    let raw = format!("child-start:{}:child-end", "⛰é🙂".repeat(5000));
    assert_eq!(relay["value"]["text"], raw);
    let path = relay["value"]["output_path"]["value"].as_str().unwrap();
    assert_eq!(nefor.read(path), raw);
}

#[test]
fn worker_waits_for_its_workflow_before_its_answer_counts() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(include_str!("waiting_worker_provider.lua"));
    // The child ends only after the inbox has decided to wait.
    nefor.hook(
        r#"
return function(phase, value)
  if phase ~= "session-opening" then return value end
  -- It has answered for the task and for the calls. The third time is for the answer of
  -- the model, which is only provisional.
  local answered = 0
  nefor.bus.on_event("mag.actor_idle", function(entry)
    if not nefor.json.decode(entry.payload).body.id:find("%.inbox$") then return end
    answered = answered + 1
    if answered == 3 then
      assert(io.open(assert(os.getenv("HOME")) .. "/release-child", "w")):close()
    end
  end)
  return value
end
"#,
    );
    let seen = nefor.exec(&[
        "--one-shot",
        "--json",
        "--permission-mode",
        "yolo",
        "WAITING_WORKER_PROBE",
    ]);
    assert_eq!(seen.answer(), "Lead received final answer.");

    let bodies = nefor.saved(&seen.session());
    // What the inbox gave because of each of its firings.
    let mut given: Vec<Vec<&str>> = Vec::new();
    for body in &bodies {
        let is_inbox = |field: &str| {
            body[field]
                .as_str()
                .is_some_and(|id| id.ends_with(".inbox"))
        };
        if body["kind"] == "mag.firing" && is_inbox("id") {
            given.push(Vec::new());
        } else if body["kind"] == "mag.arrival" && is_inbox("from") {
            let wire = body["wire"].as_str().unwrap();
            given.last_mut().unwrap().push(wire);
        }
    }
    assert_eq!(
        given,
        [
            vec!["nefor.nudges.Prompt"],   // the task
            vec!["nefor.nudges.Resume"],   // the workflow has started
            vec![],                        // the provisional answer
            vec!["nefor.nudges.Followup"], // the workflow's result
            vec!["nefor.nudges.Answer"],
        ]
    );
    let results: Vec<_> = bodies
        .iter()
        .filter(|b| b["kind"] == "mag.run_result" && b["status"] == "completed")
        .map(|b| &b["result"]["value"])
        .collect();
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["stdout"], "child-private-result");
    assert_eq!(results[1]["value"], "Worker finished.");
    let told = bodies
        .iter()
        .filter(|b| b["kind"] == "mag.deferred_reply")
        .count();
    assert_eq!(told, 1);
}
