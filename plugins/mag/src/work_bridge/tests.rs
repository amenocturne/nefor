//! The bridge driven with the shipped factories through work-host.lua.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use serde_json::{json, Value};

use super::*;
use crate::graph::firing::{Activation, ActivationMessage, InputKind};
use crate::graph::inventory::{Inventory, NoHooks};
use crate::graph::kernel::{Outbox, RunState};
use crate::graph::semantic;
use crate::graph::value::ArrivalFields;

fn bridge() -> WorkBridge {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    WorkBridge::load(
        &root.join("lua/mag-kernel/work-host.lua"),
        &[root.join("../../lua")],
        std::env::temp_dir()
            .join("mag-work-data")
            .display()
            .to_string(),
        None,
    )
    .expect("the work host loads")
}

/// What the run emitted through its services: stamped events and bus
/// envelopes, in order.
struct Emits(RunServices);

impl Emits {
    fn drain(&self) -> Vec<Map<String, Value>> {
        std::mem::take(&mut *self.0.outbox.queue.borrow_mut())
    }

    /// Observation events carry the run's observation sequence; bus
    /// envelopes do not.
    fn events(&self) -> Vec<Map<String, Value>> {
        self.drain()
            .into_iter()
            .filter(|emit| emit.contains_key("observation_seq"))
            .collect()
    }
}

fn run(bridge: &WorkBridge) -> (LuaWorkRun, Emits) {
    let services = RunServices {
        state: Rc::new(RefCell::new(RunState {
            run_id: "run-1".into(),
            session_id: Some("session-1".into()),
            ..RunState::default()
        })),
        outbox: Rc::new(Outbox {
            queue: RefCell::new(Vec::new()),
            clock: Rc::new(|| 0),
        }),
        persistence: Rc::new(RefCell::new(None)),
    };
    let meta = RunMeta {
        run_id: "run-1".into(),
        scope: "r1".into(),
        session_id: Some("session-1".into()),
        ..RunMeta::default()
    };
    let run = bridge.new_run(&meta, services.clone()).expect("a work run");
    (run, Emits(services))
}

fn named(wire: &str) -> Value {
    json!({"kind": "named", "name": wire, "arguments": [],
        "body": {"kind": "primitive", "name": "JsonValue"}})
}

fn port(id: &str, wire: &str) -> Value {
    let ty = named(wire);
    json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": id}},
        "wire": wire, "type_id": semantic::id(&ty).unwrap(), "type": ty})
}

/// The inventory record of a freshly spawned actor.
fn record(id: &str, factory: &str, params: Value, input: &str, outputs: &[&str]) -> ActorRecord {
    let outputs: Vec<Value> = outputs.iter().map(|wire| port(id, wire)).collect();
    let actor = json!({"id": id, "factory": factory, "type_arguments": [], "params": params,
        "input": port(id, input), "outputs": outputs});
    let mut inventory = Inventory::new(None);
    inventory
        .apply(
            &json!({"actors": [actor]}),
            &HashMap::new(),
            &mut NoHooks,
            || {},
        )
        .expect("the spawn applies");
    inventory.get(id).expect("spawned").clone()
}

/// One whole value on `wire`, as routing assembles it.
fn fire(wire: &str, message: Value) -> Fire {
    let ty = named(wire);
    let arrival = TypedArrival::initial(ArrivalFields {
        arrival_id: "arrival:1".into(),
        from: Some("upstream".into()),
        type_id: semantic::id(&ty).unwrap(),
        r#type: ty,
        protocol_wire: wire.into(),
        payload: message.clone(),
        ..ArrivalFields::default()
    });
    Fire {
        port: "input".into(),
        activation: Activation {
            shape: InputKind::Single,
            whole: false,
            messages: vec![ActivationMessage {
                from: Some("upstream".into()),
                tag: wire.into(),
                message,
                arrival,
            }],
        },
    }
}

fn open(run: &mut LuaWorkRun, record: &ActorRecord) {
    let mut answers = Vec::new();
    run.open(record, &mut answers).expect("the node opens");
    assert_eq!(answers, Vec::new(), "readiness is not an answer");
}

fn messages(done: &Done) -> Vec<Value> {
    done.outputs
        .iter()
        .map(|output| output.message.clone())
        .collect()
}

fn bus(emits: &Emits) -> Vec<Map<String, Value>> {
    emits
        .drain()
        .into_iter()
        .filter(|emit| !emit.contains_key("observation_seq"))
        .collect()
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn run_tool(id: &str, params: Value) -> ActorRecord {
    let mut all = json!({"tools": ["read_file", "start_workflow"],
        "tool_approval_policy": {"constructor": "Default"}});
    for (key, value) in object(params) {
        all[key] = value;
    }
    record(
        id,
        "nefor.factory.run-tool",
        all,
        "generic-tool.ToolCalls",
        &["generic-tool.ToolHandle"],
    )
}

fn calls(names: &[&str]) -> Value {
    let calls: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            json!({"id": format!("call-{index}"), "name": name,
            "args": {"path": "a.txt"}})
        })
        .collect();
    json!({"kind": "generic-tool.ToolCalls", "value": {"calls": calls}})
}

/// Fires a tool batch at an opened run-tool node; returns the request ids it
/// put on the bus.
fn invoke(emits: &Emits, run: &mut LuaWorkRun, id: &str, names: &[&str]) -> Vec<String> {
    let mut answers = Vec::new();
    run.fire(
        id,
        "firing:1",
        &fire("generic-tool.ToolCalls", calls(names)),
        &mut answers,
    );
    assert_eq!(answers, Vec::new(), "a pending batch answers later");
    let invokes = bus(emits);
    assert!(invokes
        .iter()
        .all(|envelope| envelope["kind"] == "tool.invoke"
            && envelope["run_id"] == "run-1"
            && envelope["from"] == id));
    invokes
        .iter()
        .map(|envelope| envelope["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_stub_firing_answers_with_its_output_and_status() {
    let bridge = bridge();
    let (mut run, _emits) = run(&bridge);
    let stub = record(
        "stub",
        "nefor.factory.stub",
        json!({"greeting": "hi"}),
        "stub.In",
        &["stub.Out"],
    );
    open(&mut run, &stub);
    let mut answers = Vec::new();
    run.fire(
        "stub",
        "firing:1",
        &fire("stub.In", json!({"kind": "stub.In", "value": 7})),
        &mut answers,
    );
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].firing_id.as_deref(), Some("firing:1"));
    assert_eq!(answers[0].status, Status::Ok);
    assert_eq!(
        messages(&answers[0]),
        vec![
            json!({"kind": "stub.Out", "from": "stub", "greeting": "hi", "value": 7,
            "payload": {"kind": "stub.In", "value": 7}})
        ]
    );
    assert_eq!(run.take_failure(), None);
}

#[test]
fn a_source_firing_answers_with_its_constant() {
    let bridge = bridge();
    let (mut run, _emits) = run(&bridge);
    let source = record(
        "source",
        "nefor.factory.source",
        json!({"value": "hello", "value_type": "type-id"}),
        "mag.Unit",
        &["nefor.graph.Value"],
    );
    open(&mut run, &source);
    let mut answers = Vec::new();
    run.fire(
        "source",
        "firing:3",
        &fire("mag.Unit", json!({"kind": "mag.Unit"})),
        &mut answers,
    );
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].firing_id.as_deref(), Some("firing:3"));
    assert_eq!(answers[0].status, Status::Ok);
    assert_eq!(
        messages(&answers[0]),
        vec![
            json!({"kind": "nefor.graph.Value", "from": "source", "value": "hello",
            "semantic_type_id": "type-id"})
        ]
    );
}

#[test]
fn a_failed_construction_is_an_open_error() {
    let bridge = bridge();
    let (mut run, _emits) = run(&bridge);
    let broken = run_tool("rt", json!({"tools": "all"}));
    let mut answers = Vec::new();
    let error = run.open(&broken, &mut answers).unwrap_err();
    assert!(error.starts_with("run-tool actor params.tools"), "{error}");
}

#[test]
fn a_tool_reply_settles_the_run_tool_firing() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    open(&mut run, &run_tool("rt", json!({})));
    let ids = invoke(&emits, &mut run, "rt", &["read_file"]);
    assert_eq!(ids, vec!["r1/cap-1".to_owned()]);

    let settled = run.bus_response(&object(json!({"id": "r1/cap-1", "result": "body"})));
    assert!(settled.claimed);
    assert_eq!(settled.admissions, Vec::new());
    let [Answer { node, done }] = settled.answers.as_slice() else {
        panic!("one answer: {:?}", settled.answers);
    };
    assert_eq!(node, "rt");
    assert_eq!(done.firing_id.as_deref(), Some("firing:1"));
    assert_eq!(done.status, Status::Ok);
    let [handle] = done.outputs.as_slice() else {
        panic!("one ToolHandle");
    };
    assert_eq!(handle.message["kind"], "generic-tool.ToolHandle");
    assert_eq!(handle.message["value"]["results"][0]["output"], "body");
    assert!(handle.discard_tool_batch.is_some());
    assert!(handle.observation.is_some());

    let replayed = run.bus_response(&object(json!({"id": "r1/cap-1", "result": "again"})));
    assert!(!replayed.claimed, "a request settles once");
    assert!(!run.bus_response(&object(json!({"id": "r9/cap-1"}))).claimed);
    assert_eq!(run.take_failure(), None);
}

#[test]
fn a_discarded_tool_batch_reports_its_unused_results() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    open(&mut run, &run_tool("rt", json!({})));
    invoke(&emits, &mut run, "rt", &["read_file"]);
    let settled = run.bus_response(&object(json!({"id": "r1/cap-1", "result": "body"})));
    let token = settled.answers[0].done.outputs[0]
        .discard_tool_batch
        .expect("a discard token");
    emits.drain();

    let mut answers = Vec::new();
    run.discard_tool_batch(token, "no_consumer", &mut answers);
    assert_eq!(answers, Vec::new());
    let emitted = emits.drain();
    let [event] = emitted.as_slice() else {
        panic!("one diagnostic: {emitted:?}");
    };
    assert_eq!(event["kind"], "mag.diagnostic");
    assert_eq!(event["run_id"], "run-1", "run-stamped");
    assert_eq!(event["observation_seq"], 1);
    assert_eq!(event["from"], "rt");
    let diagnostic = &event["diagnostic"];
    assert_eq!(diagnostic["kind"], "unused_tool_results");
    assert_eq!(diagnostic["reason"], "no_consumer");
    assert_eq!(diagnostic["firing_id"], "firing:1");
    assert_eq!(diagnostic["slots"][0]["id"], "call-0");
    assert_eq!(diagnostic["slots"][0]["status"], "ok");

    run.discard_tool_batch(token, "no_consumer", &mut answers);
    assert_eq!(emits.drain(), Vec::new(), "a batch is disposed once");
}

#[test]
fn a_deferred_workflow_reply_comes_back_as_an_admission() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    let params = json!({"workflow_start_tool": "start_workflow", "workflow_results": "results"});
    open(&mut run, &run_tool("rt", params));
    invoke(&emits, &mut run, "rt", &["start_workflow"]);

    let acknowledged = run.bus_response(&object(json!({"id": "r1/cap-1",
        "result": "started", "completion_delivery": "async"})));
    assert!(acknowledged.claimed);
    assert_eq!(
        acknowledged.answers.len(),
        1,
        "the tool call itself settles"
    );
    assert_eq!(acknowledged.admissions, Vec::new());

    let reply = run.bus_deferred_reply(&object(json!({"id": "r1/cap-1",
        "disposition": "deliver", "value": {"answer": 42}})));
    assert!(reply.claimed);
    assert_eq!(reply.answers, Vec::new());
    assert_eq!(
        reply.admissions,
        vec![Admission {
            reply_id: "r1/cap-1".into(),
            actor: "results".into(),
            value: json!({"answer": 42}),
        }]
    );
    assert_eq!(bus(&emits), Vec::new(), "the run reports the receipt");
    assert!(
        !run.bus_deferred_reply(&object(json!({"id": "r1/cap-1", "disposition": "deliver"})))
            .claimed
    );
}

#[test]
fn a_deferred_reply_that_overtakes_its_acknowledgement_waits_for_it() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    let params = json!({"workflow_start_tool": "start_workflow", "workflow_results": "results"});
    open(&mut run, &run_tool("rt", params));
    invoke(&emits, &mut run, "rt", &["start_workflow"]);

    let early = run.bus_deferred_reply(&object(json!({"id": "r1/cap-1",
        "disposition": "deliver", "value": "done"})));
    assert!(early.claimed);
    assert_eq!(early.admissions, Vec::new());

    let acknowledged = run.bus_response(&object(json!({"id": "r1/cap-1",
        "result": "started", "completion_delivery": "async"})));
    assert_eq!(acknowledged.answers.len(), 1);
    assert_eq!(
        acknowledged.admissions,
        vec![Admission {
            reply_id: "r1/cap-1".into(),
            actor: "results".into(),
            value: json!("done"),
        }]
    );
}

#[test]
fn a_kill_cancels_open_requests_and_forgets_them() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    open(&mut run, &run_tool("rt", json!({})));
    invoke(&emits, &mut run, "rt", &["read_file"]);

    run.kill("rt");
    let cancels = bus(&emits);
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["kind"], "tool.cancel");
    assert_eq!(cancels[0]["id"], "r1/cap-1");
    assert_eq!(cancels[0]["run_id"], "run-1");
    assert!(
        !run.bus_response(&object(json!({"id": "r1/cap-1", "result": "late"})))
            .claimed
    );

    let mut answers = Vec::new();
    run.fire(
        "rt",
        "firing:2",
        &fire("generic-tool.ToolCalls", calls(&["read_file"])),
        &mut answers,
    );
    assert_eq!(answers, Vec::new(), "a killed node does no work");
    assert_eq!(bus(&emits), Vec::new());
    assert_eq!(run.take_failure(), None);
}

#[test]
fn steering_reaches_only_steerable_nodes() {
    let bridge = bridge();
    let (mut run, _emits) = run(&bridge);
    let llm = record(
        "agent",
        "nefor.factory.llm",
        json!({"model": "mock-model", "provider": "mock",
            "compaction_policy": {"constructor": "Disabled", "value": null},
            "tool_approval_policy": {"constructor": "Default"},
            "output_type": "out", "error_type": "err", "provider_error_type": "provider-err"}),
        "generic-provider.ProviderOut",
        &["generic-tool.ToolCalls", "nefor.agent.Result"],
    );
    open(&mut run, &llm);
    let stub = record(
        "stub",
        "nefor.factory.stub",
        json!({}),
        "stub.In",
        &["stub.Out"],
    );
    open(&mut run, &stub);

    let mut answers = Vec::new();
    let message = json!({"role": "user", "content": "also check the tests"});
    assert!(run.steer("agent", &message, &mut answers));
    assert!(!run.steer("stub", &message, &mut answers));
    assert!(!run.steer("nobody", &message, &mut answers));
    assert!(!run.steer("agent", &json!({"content": "no role"}), &mut answers));
    assert_eq!(answers, Vec::new());
    assert_eq!(run.take_failure(), None);
}

#[test]
fn an_unconsumed_standalone_batch_reports_its_results() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    let record = record(
        "rt",
        "nefor.factory.run-tool",
        json!({"tools": ["read_file"], "tool_approval_policy": {"constructor": "Default"}}),
        "nefor.tools.ToolCalls",
        &["generic-tool.ToolHandle"],
    );
    open(&mut run, &record);
    let pending = |names: &[&str]| {
        let mut message = calls(names);
        message["kind"] = json!("nefor.tools.ToolCalls");
        fire("nefor.tools.ToolCalls", message)
    };
    let diagnostics = |emits: &Emits| -> usize {
        emits
            .events()
            .iter()
            .filter(|event| event["diagnostic"]["reason"] == "standalone_without_consumer")
            .count()
    };

    let consumed = BTreeSet::from([("rt".to_owned(), "generic-tool.ToolHandle".to_owned())]);
    run.consumed_outputs(&consumed);
    let mut answers = Vec::new();
    run.fire("rt", "firing:1", &pending(&["read_file"]), &mut answers);
    emits.drain();
    run.bus_response(&object(json!({"id": "r1/cap-1", "result": "body"})));
    assert_eq!(diagnostics(&emits), 0, "a consumed handle is not unused");

    run.consumed_outputs(&BTreeSet::new());
    run.fire("rt", "firing:2", &pending(&["read_file"]), &mut answers);
    emits.drain();
    run.bus_response(&object(json!({"id": "r1/cap-2", "result": "body"})));
    assert_eq!(diagnostics(&emits), 1);
}

#[test]
fn closing_a_run_settles_nothing_further() {
    let bridge = bridge();
    let (mut run, _emits) = run(&bridge);
    open(&mut run, &run_tool("rt", json!({})));
    let mut answers = Vec::new();
    run.pump(&mut answers);
    assert_eq!(answers, Vec::new());
    assert!(!run.pump_feedback());
    assert_eq!(run.image_bindings(), json!({}));
    run.flush_feedback();
    run.close();
    assert_eq!(run.take_failure(), None);
}

/// Ported from `routing_test.lua`: a kill cancels every open request of the
/// dying node, before it goes, and no other node's.
#[test]
fn a_kill_cancels_every_open_request_of_that_node_only() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    open(&mut run, &run_tool("rt", json!({})));
    open(&mut run, &run_tool("other", json!({})));
    let mine = invoke(&emits, &mut run, "rt", &["read_file", "read_file"]);
    let theirs = invoke(&emits, &mut run, "other", &["read_file"]);
    assert_eq!(mine.len(), 2);

    run.kill("rt");
    let cancels: Vec<String> = bus(&emits)
        .iter()
        .map(|envelope| {
            assert_eq!(envelope["kind"], "tool.cancel");
            envelope["id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(cancels, mine);
    run.kill("rt");
    assert_eq!(bus(&emits), Vec::new(), "a second kill cancels nothing");
    for id in &mine {
        assert!(
            !run.bus_response(&object(json!({"id": id, "result": "late"})))
                .claimed
        );
    }
    let settled = run.bus_response(&object(json!({"id": theirs[0], "result": "body"})));
    assert!(settled.claimed, "the other node's request survives");
    assert_eq!(settled.answers[0].node, "other");
}

/// Ported from `tools_test.lua`: two batches reach one node before either is
/// answered; each reply settles only its own batch, in any order.
#[test]
fn overlapping_batches_settle_their_own_firings() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    let read_only = json!({"tool_approval_policy": {"constructor": "ReadOnly"}});
    open(&mut run, &run_tool("rt", read_only));
    let batch = |label: &str| {
        let mut message = calls(&["read_file"]);
        message["value"]["calls"][0]["id"] = json!("same-id");
        message["value"]["calls"][0]["args"]["path"] = json!(label);
        fire("generic-tool.ToolCalls", message)
    };
    let mut answers = Vec::new();
    run.fire("rt", "firing:1", &batch("first"), &mut answers);
    run.fire("rt", "firing:2", &batch("second"), &mut answers);
    assert_eq!(answers, Vec::new(), "both batches pend");
    let invokes = bus(&emits);
    assert_eq!(invokes.len(), 2);
    for (envelope, firing) in invokes.iter().zip(["firing:1", "firing:2"]) {
        let invocation = &envelope["invocation"];
        assert_eq!(invocation["creator_policy"], "ReadOnly");
        assert_eq!(invocation["tool_slot"]["firing_id"], firing);
        assert_eq!(invocation["tool_slot"]["index"], 1);
    }

    for (index, firing, label) in [(1, "firing:2", "second"), (0, "firing:1", "first")] {
        let settled = run.bus_response(&object(json!({"id": invokes[index]["id"],
            "result": label})));
        let [Answer { node, done }] = settled.answers.as_slice() else {
            panic!("one answer: {:?}", settled.answers);
        };
        assert_eq!(node, "rt");
        assert_eq!(
            done.firing_id.as_deref(),
            Some(firing),
            "the reply's done answers its own firing"
        );
        assert_eq!(done.status, Status::Ok);
        assert_eq!(
            done.outputs[0].message["value"]["results"][0]["output"],
            label
        );
        assert_eq!(
            done.outputs[0].message["control_metadata"]["firing_id"], firing,
            "an out-of-order reply stays with its own firing"
        );
    }
    assert_eq!(run.take_failure(), None);
}

/// Ported from `interrupt_test.lua`: a graceful interrupt cancels the open
/// tool call and settles it as a failed result the model reads as one
/// tool-role message; the nodes stay open.
#[test]
fn an_interrupt_cancels_and_settles_the_open_tool_call() {
    let bridge = bridge();
    let (mut run, emits) = run(&bridge);
    let mut answers = Vec::new();
    assert_eq!(run.interrupt("interrupted by user", &mut answers), 0);
    assert_eq!(
        bus(&emits),
        Vec::new(),
        "nothing in flight, nothing cancelled"
    );
    assert_eq!(answers, Vec::new());

    open(&mut run, &run_tool("rt", json!({})));
    let feedback = record(
        "tr",
        "nefor.factory.tool-result",
        json!({}),
        "generic-tool.ToolHandle",
        &["generic-provider.ProviderOut"],
    );
    open(&mut run, &feedback);
    let ids = invoke(&emits, &mut run, "rt", &["read_file"]);

    assert_eq!(run.interrupt("interrupted by user", &mut answers), 1);
    let cancels = bus(&emits);
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["kind"], "tool.cancel");
    assert_eq!(cancels[0]["id"], ids[0].as_str());
    let [Answer { node, done }] = answers.as_slice() else {
        panic!("one answer: {answers:?}");
    };
    assert_eq!(node, "rt");
    let handle = done.outputs[0].message.clone();

    let mut prepared = Vec::new();
    run.fire(
        "tr",
        "firing:2",
        &fire("generic-tool.ToolHandle", handle),
        &mut prepared,
    );
    let turn = &prepared[0].outputs[0].message;
    let messages = turn["value"]["content"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        1,
        "one tool message for the interrupted call"
    );
    assert_eq!(messages[0]["role"], "tool");
    assert!(
        messages[0].get("content").is_none(),
        "the error is not repeated as content"
    );
    assert_eq!(messages[0]["error"], "interrupted by user");

    let mut again = Vec::new();
    assert_eq!(
        run.interrupt("interrupted by user", &mut again),
        0,
        "a settled request is closed"
    );
    assert_eq!(run.take_failure(), None);
}

/// work.lua tags each done with the firing its work belongs to and keeps no
/// ledger of its own: a capability reply answers the firing that invoked it,
/// a compaction continuation the firing that registered it, queued work the
/// firing that queued it; work it cannot attribute carries no firing.
#[test]
fn the_host_tags_each_done_with_the_firing_its_work_belongs_to() {
    let bridge = bridge();
    bridge
        .lua()
        .load(
            r#"
            local Work = require("work")
            local dones = {}
            local emit_of, resume, queued = {}, nil, nil
            local host
            host = Work.new({
              construct = function(record, emit)
                emit_of[record.id] = emit
                return { deliver = function(activation)
                  if activation.kind == "reply" then
                    emit({ kind = "out.Reply", value = activation.result })
                    return nil
                  end
                  local tag = activation.messages[1].message.kind
                  if tag == "in.Ask" then
                    emit({ kind = "capability.invoke", capability = "echo", ref = {} })
                    return { status = "pending" }
                  elseif tag == "in.Compact" then
                    resume = host:current_firing("n")
                    return { status = "pending" }
                  elseif tag == "in.Queue" then
                    queued = activation.firing_id
                    return { status = "pending" }
                  end
                end }
              end,
              done = function(id, done) dones[#dones + 1] = done end,
              bus = function() end,
            })
            assert(host:open({ id = "n", factory = "test" }))
            local function fire(firing_id, kind)
              host:fire("n", { firing_id = firing_id, messages = { { message = { kind = kind } } } })
            end
            fire("firing:1", "in.Ask")
            fire("firing:2", "in.Compact")
            fire("firing:3", "in.Queue")
            assert(#dones == 0, "every firing pends")

            -- The reply arrives after two more firings opened.
            local request = host.correlation:pending_ids()[1]
            host:bus_response({ id = request, result = "echoed" })
            assert(#dones == 1 and dones[1].firing_id == "firing:1", "the reply answers its firing")
            assert(dones[1].status == "ok" and dones[1].outputs[1].message.kind == "out.Reply")

            -- A continuation resumed in the firing that registered it.
            host:resume_work("n", resume, function()
              emit_of.n({ kind = "out.Compacted" })
              -- Work queued in firing:3 starts here, in firing:3.
              host:within("n", queued, function() emit_of.n({ kind = "mag.complete" }) end)
            end)
            assert(#dones == 3, "two answers: " .. #dones)
            assert(dones[2].firing_id == "firing:3" and dones[2].status == "ok", "queued work keeps its firing")
            assert(dones[3].firing_id == "firing:2" and dones[3].outputs[1].message.kind == "out.Compacted")

            -- Output from outside any call into the node has no firing.
            emit_of.n({ kind = "out.Stray" })
            assert(#dones == 4 and dones[4].firing_id == nil and dones[4].outputs[1].message.kind == "out.Stray")
            -- A steer only queues; nothing to answer.
            assert(host:signal("n", "steer", {}) == false)
            assert(#dones == 4)
            "#,
        )
        .exec()
        .expect("attribution holds");
}

/// A done's status is exactly "ok" or "failed"; anything else is a host
/// failure, not a success.
#[test]
fn only_an_exact_ok_status_counts_as_success() {
    let bridge = bridge();
    let lua = bridge.lua();
    let done = |source: &str| {
        let table: Table = lua.load(source).eval().unwrap();
        done_from_lua(lua, &table)
    };
    assert_eq!(
        done("return { firing_id = 'firing:1', status = 'ok' }")
            .unwrap()
            .status,
        Status::Ok
    );
    assert_eq!(
        done("return { firing_id = 'firing:1', status = 'failed' }")
            .unwrap()
            .status,
        Status::Failed {
            failure: None,
            value: None
        }
    );
    for source in [
        "return { firing_id = 'firing:1', status = 'Ok' }",
        "return { firing_id = 'firing:1', status = 'pending' }",
        "return { firing_id = 'firing:1', status = 'idle' }",
        "return { firing_id = 'firing:1' }",
    ] {
        assert!(done(source).is_err(), "{source}");
    }

    // Through the run: the mistyped done never routes and the run fails.
    let (mut run, _emits) = run(&bridge);
    let entry: Table = lua
        .load(
            "return { id = 'n', done = { firing_id = 'firing:1', status = 'okay', outputs = {} } }",
        )
        .eval()
        .unwrap();
    run.answers.raw_push(entry).unwrap();
    let mut answers = Vec::new();
    run.answers_of("n", &mut answers);
    assert_eq!(answers, Vec::new(), "a mistyped done is not an answer");
    assert!(run
        .take_failure()
        .is_some_and(|failure| failure.contains("unknown status")));
}
