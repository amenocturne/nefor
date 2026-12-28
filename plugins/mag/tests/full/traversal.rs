//! A closed worker runs once per input item. Its state and the positions of
//! its results belong to this invocation, even when a second list arrives.
use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::program::{answer, compile, Event, Mag};
use crate::stage::mag;

fn fired(host: &Mag) -> Vec<Event> {
    host.take_events()
        .into_iter()
        .filter(|event| event["kind"] == "test.stub")
        .collect()
}

fn grouping() -> Value {
    compile(
        r#"
import nefor.{>>>, DynamicList, Node, compile_graph, traverse}
import nefor.graph.{single}
let plan: Node<Unit, DynamicList<Int>> =
  single("plan", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
let worker: Node<Int, String> =
  single("worker", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
let reader: Node<DynamicList<String>, Unit> =
  single("reader", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
compile_graph(plan >>> traverse("items", worker) >>> reader)
"#,
    )
    .unwrap()
}

#[test]
fn overlapping_lists_keep_their_own_order_and_an_empty_list_needs_no_worker() {
    let host = mag();
    let mut program = grouping();
    let ask = program["program"]["messages"][0].clone();
    program["program"]["messages"] = json!([ask, ask, ask]);
    host.start("overlap", &program);
    let plans = fired(&host);
    assert_eq!(plans.len(), 3);
    for (plan, items) in plans
        .iter()
        .zip([json!([11, 12]), json!([21, 22]), json!([])])
    {
        assert_eq!(plan["node_id"], "plan");
        host.done(&answer(plan, "stub.Out", json!({"items":items})));
    }
    let (readers, workers): (Vec<_>, Vec<_>) = fired(&host)
        .into_iter()
        .partition(|event| event["node_id"] == "reader");
    assert_eq!(readers.len(), 1);
    assert_eq!(readers[0]["input"], json!({"items":[]}));
    assert_eq!(workers.len(), 4);
    let ids: BTreeSet<_> = workers
        .iter()
        .map(|w| w["node_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 4);

    for input in [22, 12, 21, 11] {
        let worker = workers
            .iter()
            .find(|event| event["input"] == input)
            .unwrap();
        host.done(&answer(
            worker,
            "stub.Out",
            json!(format!("answer-{input}")),
        ));
        let next = fired(&host);
        if input % 10 == 2 {
            assert!(next.is_empty(), "a partial list escaped: {next:?}");
        } else {
            assert_eq!(next.len(), 1);
            assert_eq!(next[0]["node_id"], "reader");
            assert_eq!(
                next[0]["input"],
                json!({"items":[format!("answer-{input}"), format!("answer-{}", input + 1)]})
            );
        }
    }
    host.done(&answer(&readers[0], "stub.Out", Value::Null));
    assert_eq!(host.result("overlap")["value"], Value::Null);
}

#[test]
fn a_worker_can_consist_entirely_of_composed_routes() {
    let host = mag();
    let program = compile(
        r#"
import nefor.{&&&, >>>, DynamicList, compile_graph, identity, sequence, source, traverse}
let pair = identity<Int>("one") &&& identity<Int>("two")
let worker = pair >>> sequence([identity<(Int, Int)>("left"), identity<(Int, Int)>("right")])
let items = source("plan", DynamicList<Int> {items: [3, 5]})
compile_graph(items >>> traverse("work", worker))
"#,
    )
    .unwrap();
    host.start("pure", &program);
    assert_eq!(
        host.result("pure")["value"],
        json!({"items":[[[3,3],[3,3]], [[5,5],[5,5]]]})
    );
}

#[test]
fn one_item_starts_a_shared_worker_once_and_fills_both_results() {
    let host = mag();
    let graph = compile(
        r#"
import nefor.{>>>, DynamicList, Node, compile_graph, node_named, sequence, source, traverse}
import nefor.graph.{single}
let worker: Node<Int, String> =
  single("worker", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
let pair = sequence([node_named("a", worker), node_named("b", worker)])
let plan = source("plan", DynamicList<Int> {items: [1, 2]})
compile_graph(plan >>> traverse("items", pair))
"#,
    )
    .unwrap();
    host.start("shared", &graph);
    let steps = fired(&host);
    assert_eq!(steps.len(), 2);
    for step in steps {
        host.done(&answer(&step, "stub.Out", json!(step["input"].to_string())));
    }
    assert_eq!(
        host.result("shared")["value"],
        json!({"items":[["1","1"],["2","2"]]})
    );
}

#[test]
fn the_worker_input_cannot_target_an_actor_in_the_enclosing_program() {
    let host = mag();
    let mut program = grouping();
    let input = &mut program["program"]["operations"][0]["inputs"][0]["port"];
    assert_eq!(input["endpoint"]["value"]["id"], "worker");
    input["endpoint"]["value"]["id"] = json!("reader");
    let refusal = host
        .execute("test", "escape", &program, json!({}))
        .unwrap_err();
    assert!(refusal.contains("unknown actor"), "{refusal}");
    assert!(fired(&host).is_empty());
}

#[test]
fn context_supplies_the_ordered_results_in_one_typed_turn_even_when_empty() {
    for values in [json!([8, 3, 5]), json!([])] {
        let host = mag();
        let program = compile(&format!(
            r#"
import nefor.{{>>>, DynamicList, compile_graph, context, identity, source, traverse}}
let plan = source("plan", DynamicList<Int> {{items: {values}}})
compile_graph(plan >>> traverse("copy", identity<Int>("item")) >>> context<Int>("turn"))
"#
        ))
        .unwrap();
        host.start("context", &program);
        let turn = host.result("context");
        let content = &turn["value"]["content"];
        assert_eq!(content["value"], values);
        assert_eq!(content["mag_type"]["root"]["kind"], "list");
        assert_eq!(content["mag_type"]["root"]["item"]["kind"], "int");
    }
}
