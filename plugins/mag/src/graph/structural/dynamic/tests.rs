use serde_json::{json, Value};

use super::super::super::run::Status;
use super::super::{Input, Node, Structural};

fn open(factory: &str, params: Value, operation_seq: Option<u64>) -> Node {
    Structural::of(factory)
        .unwrap()
        .open(factory, &params, operation_seq)
        .unwrap()
}

/// Fires `node` with `message` arriving in collection `seq`; the numbering
/// starts new collections from `next`.
fn fire(node: &mut Node, seq: u64, message: Value, next: &mut u64) -> (Status, Vec<Value>) {
    let input = Input {
        message: Some(&message),
        collection_seq: Some(seq),
    };
    let done = node.fire(
        "node",
        input,
        &mut || {
            *next += 1;
            *next
        },
        "firing:1".into(),
    );
    let outputs = done
        .outputs
        .into_iter()
        .map(|output| output.message)
        .collect();
    (done.status, outputs)
}

fn failure(status: &Status) -> &str {
    let Status::Failed {
        failure: Some(failure),
        value: Some(value),
    } = status
    else {
        panic!("not a failure: {status:?}");
    };
    assert_eq!(failure, "mag.Failed");
    value["kind"].as_str().unwrap()
}

fn item(collection: &str, index: u64, value: Value) -> Value {
    json!({"value": value, "dynamic": {"kind": "item", "collection": collection, "index": index}})
}

fn complete(collection: &str, count: u64) -> Value {
    json!({"dynamic": {"kind": "complete", "collection": collection, "count": count}})
}

fn indexed(constructor: &str, value: Value) -> Value {
    json!({"value": {"constructor": constructor, "value": value}})
}

#[test]
fn dynamic_each_requires_an_ordered_complete_stream() {
    let mut each = open("dynamic-each", json!({}), None);
    let mut next = 0;
    let (status, first) = fire(&mut each, 1, item("c", 0, json!("a")), &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(
        first,
        [
            json!({"kind": "nefor.dynamic.Indexed", "from": "node", "collection_seq": 1,
            "value": {"collection": "c", "index": 0, "value": "a"},
            "semantic_value": {"collection": "c", "index": 0, "value": "a"}})
        ]
    );
    let (_, second) = fire(&mut each, 1, item("c", 1, json!("b")), &mut next);
    assert_eq!(second[0]["value"]["index"], 1);
    let (status, done) = fire(&mut each, 1, complete("c", 2), &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(
        done,
        [
            json!({"kind": "nefor.dynamic.Complete", "from": "node", "collection_seq": 1,
            "value": {"collection": "c", "count": 2}})
        ]
    );

    let mut bad = open("dynamic-each", json!({}), None);
    let (status, outputs) = fire(&mut bad, 1, item("x", 1, json!("late")), &mut next);
    assert_eq!(failure(&status), "dynamic_each_noncontiguous_item");
    assert!(outputs.is_empty());
    let (status, _) = fire(&mut bad, 1, item("x", 0, json!("first")), &mut next);
    assert_eq!(failure(&status), "dynamic_each_invalid_protocol");
}

#[test]
fn dynamic_output_restores_source_order_and_supports_empty_collections() {
    let mut output = open("dynamic-output", json!({}), None);
    let mut next = 1;
    let mut second = indexed(
        "Item",
        json!({"collection": "c", "index": 1, "value": "second"}),
    );
    second["semantic_value"] = json!({"constructor": "Item",
        "value": {"collection": "c", "index": 1, "value": "semantic-second"}});
    assert_eq!(
        fire(&mut output, 1, second, &mut next),
        (Status::Ok, vec![])
    );
    let count = indexed("Complete", json!({"collection": "c", "count": 2}));
    assert_eq!(fire(&mut output, 1, count, &mut next), (Status::Ok, vec![]));
    let first = indexed(
        "Item",
        json!({"collection": "c", "index": 0, "value": "first"}),
    );
    let (status, outputs) = fire(&mut output, 1, first, &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(
        outputs,
        [
            json!({"kind": "nefor.dynamic.Output", "from": "node", "collection_seq": 2,
                "value": "first", "semantic_value": "first",
                "dynamic": {"kind": "item", "collection": "c", "index": 0}}),
            json!({"kind": "nefor.dynamic.Output", "from": "node", "collection_seq": 2,
                "value": "second", "semantic_value": "semantic-second",
                "dynamic": {"kind": "item", "collection": "c", "index": 1}}),
            json!({"kind": "nefor.dynamic.Output", "from": "node", "collection_seq": 2,
                "dynamic": {"kind": "complete", "collection": "c", "count": 2}}),
        ]
    );

    let mut bounded = open("dynamic-output", json!({}), None);
    let count = indexed("Complete", json!({"collection": "bounded", "count": 1}));
    assert_eq!(
        fire(&mut bounded, 1, count, &mut next),
        (Status::Ok, vec![])
    );
    let late = indexed(
        "Item",
        json!({"collection": "bounded", "index": 1, "value": "late"}),
    );
    let (status, _) = fire(&mut bounded, 1, late, &mut next);
    assert_eq!(failure(&status), "dynamic_output_invalid_item");

    let mut false_complete = open("dynamic-output", json!({}), None);
    let wrong = indexed(
        "Complete",
        json!({"collection": "false-complete", "index": 0, "value": "wrong"}),
    );
    let (status, _) = fire(&mut false_complete, 1, wrong, &mut next);
    assert_eq!(failure(&status), "dynamic_output_invalid_count");

    let mut false_item = open("dynamic-output", json!({}), None);
    let wrong = indexed("Item", json!({"collection": "false-item", "count": 0}));
    let (status, _) = fire(&mut false_item, 1, wrong, &mut next);
    assert_eq!(failure(&status), "dynamic_output_invalid_item");

    let mut empty = open("dynamic-output", json!({}), None);
    let mut next = 1;
    let none = indexed("Complete", json!({"collection": "none", "count": 0}));
    let (status, outputs) = fire(&mut empty, 1, none, &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(
        outputs,
        [
            json!({"kind": "nefor.dynamic.Output", "from": "node", "collection_seq": 2,
            "dynamic": {"kind": "complete", "collection": "none", "count": 0}})
        ]
    );
}

#[test]
fn dynamic_index_preserves_occurrence_identity() {
    let invalid =
        Structural::DynamicIndex.open("bad", &json!({"collection": "c", "index": -1}), Some(1));
    assert_eq!(
        invalid.unwrap_err(),
        "dynamic-index 'bad': invalid collection/index"
    );
    let unsequenced =
        Structural::DynamicIndex.open("bad", &json!({"collection": "c", "index": 4}), None);
    assert_eq!(
        unsequenced.unwrap_err(),
        "dynamic-index 'bad': missing operation collection sequence"
    );
    let mut index = open(
        "dynamic-index",
        json!({"collection": "c", "index": 4}),
        Some(19),
    );
    let mut next = 0;
    let message = json!({"value": {"answer": 42}, "semantic_value": {"answer": "canonical"}});
    let (status, outputs) = fire(&mut index, 1, message.clone(), &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(
        outputs,
        [
            json!({"kind": "nefor.dynamic.Event", "from": "node", "collection_seq": 19,
            "value": {"constructor": "Item",
                "value": {"collection": "c", "index": 4, "value": {"answer": 42}}},
            "semantic_value": {"constructor": "Item",
                "value": {"collection": "c", "index": 4, "value": {"answer": "canonical"}}}})
        ]
    );
    let (_, again) = fire(&mut index, 1, message, &mut next);
    assert!(again[0].get("collection_seq").is_none(), "{again:?}");
}

#[test]
fn dynamic_all_waits_for_completion_and_preserves_order() {
    let missing = Structural::DynamicAll.open("bad", &json!({}), None);
    assert_eq!(
        missing.unwrap_err(),
        "dynamic-all 'bad': item_schema is required"
    );
    let schema = json!({"version": 2, "root": {"kind": "record",
        "fields": [{"name": "finding", "schema": {"kind": "string"}}]}});
    let mut all = open("dynamic-all", json!({"item_schema": schema}), None);
    let mut next = 0;
    let first = item("c", 0, json!({"finding": "first"}));
    assert_eq!(fire(&mut all, 1, first, &mut next), (Status::Ok, vec![]));
    let second = item("c", 1, json!({"finding": "second"}));
    assert_eq!(fire(&mut all, 1, second, &mut next), (Status::Ok, vec![]));
    let (status, outputs) = fire(&mut all, 1, complete("c", 2), &mut next);
    assert_eq!(status, Status::Ok);
    let content = json!({"mag_type": {"version": 2, "root": {"kind": "list", "item": schema["root"]}},
        "value": [{"finding": "first"}, {"finding": "second"}]});
    assert_eq!(
        outputs,
        [
            json!({"kind": "generic-provider.ProviderOut", "from": "node",
            "value": {"content": content}, "messages": [{"role": "user", "content": content}]})
        ]
    );

    let mut empty = open(
        "dynamic-all",
        json!({"item_schema": {"root": {"kind": "string"}}}),
        None,
    );
    let (status, outputs) = fire(&mut empty, 1, complete("empty", 0), &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(outputs[0]["value"]["content"]["value"], json!([]));
    assert_eq!(outputs[0]["value"]["content"]["mag_type"]["version"], 1);
}

#[test]
fn dynamic_output_overlaps_collections_and_numbers_them_ready_first() {
    let mut output = open("dynamic-output", json!({}), None);
    let mut next = 20;
    let slow = indexed("Complete", json!({"collection": "slow", "count": 2}));
    assert_eq!(fire(&mut output, 5, slow, &mut next), (Status::Ok, vec![]));
    let second = indexed(
        "Item",
        json!({"collection": "slow", "index": 1, "value": "second"}),
    );
    assert_eq!(
        fire(&mut output, 5, second, &mut next),
        (Status::Ok, vec![])
    );
    assert_eq!(next, 20, "pending work reserves no output sequence");
    let empty = indexed("Complete", json!({"collection": "empty", "count": 0}));
    let (status, emptied) = fire(&mut output, 8, empty.clone(), &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(emptied[0]["collection_seq"], 21);
    assert_eq!(emptied[0]["dynamic"]["collection"], "empty");
    let first = indexed(
        "Item",
        json!({"collection": "slow", "index": 0, "value": "first"}),
    );
    let (status, slowed) = fire(&mut output, 5, first, &mut next);
    assert_eq!(status, Status::Ok);
    assert_eq!(slowed.len(), 3);
    assert_eq!(
        (&slowed[0]["value"], &slowed[1]["value"]),
        (&json!("first"), &json!("second"))
    );
    for event in &slowed {
        assert_eq!(event["collection_seq"], 22);
        assert_eq!(event["dynamic"]["collection"], "slow");
    }
    let fresh = indexed("Complete", json!({"collection": "fresh", "count": 0}));
    assert_eq!(fire(&mut output, 9, fresh, &mut next).0, Status::Ok);
    let (status, _) = fire(&mut output, 8, empty, &mut next);
    assert_eq!(failure(&status), "dynamic_output_invalid_value");
}

/// Empty collections arrive as completion markers alone, numbered by their
/// sequence; the nodes keep no closed collection and fail a stale marker. The
/// runtime's half (`run/tests.rs`,
/// `empty_dynamic_collections_advance_the_stream_and_stale_sequences_fail`)
/// refuses the stale marker before it is routed.
#[test]
fn dynamic_empty_streams_reject_stale_sequences_without_retaining_closed_collections() {
    let mut each = open("dynamic-each", json!({}), None);
    let mut all = open(
        "dynamic-all",
        json!({"item_schema": {"root": {"kind": "string"}}}),
        None,
    );
    let mut output = open("dynamic-output", json!({}), None);
    let mut next = 0;
    let marker = |seq: u64| complete(&format!("empty-{seq}"), 0);
    let counted = |seq: u64| {
        indexed(
            "Complete",
            json!({"collection": format!("empty-{seq}"), "count": 0}),
        )
    };
    for seq in 1..=256 {
        assert_eq!(fire(&mut each, seq, marker(seq), &mut next).0, Status::Ok);
        assert_eq!(fire(&mut all, seq, marker(seq), &mut next).0, Status::Ok);
        assert_eq!(
            fire(&mut output, seq, counted(seq), &mut next).0,
            Status::Ok
        );
    }
    assert_eq!(next, 256);
    let (Node::Each(each_state), Node::All(all_state), Node::Output(output_state)) =
        (&each, &all, &output)
    else {
        unreachable!();
    };
    assert!(each_state.0.active.is_none() && all_state.stream.active.is_none());
    assert!(all_state.values.is_empty() && output_state.pending.is_empty());
    let (status, _) = fire(&mut each, 17, marker(17), &mut next);
    assert_eq!(failure(&status), "dynamic_each_invalid_protocol");
    let (status, _) = fire(&mut all, 17, marker(17), &mut next);
    assert_eq!(failure(&status), "dynamic_all_invalid_protocol");
    let (status, _) = fire(&mut output, 17, counted(17), &mut next);
    assert_eq!(failure(&status), "dynamic_output_invalid_value");
    assert_eq!(next, 256);
}
