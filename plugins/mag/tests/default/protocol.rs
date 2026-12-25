//! How the program starts, listens and ends.

use serde_json::{json, Value};

use crate::graphs::{mag, of_kind, one_worker};
use crate::program::{example_nodes, Event, Mag};

/// Closes the input. Gives the last lines, and whether the program ended well.
pub(crate) fn close(mut mag: Mag) -> (Vec<Event>, bool) {
    mag.input.take();
    let last = std::iter::from_fn(|| mag.try_next()).collect();
    (last, mag.process.wait().unwrap().success())
}

/// The compiler's cache key has the bytes of the contracts in it, so any change
/// here makes every cached workflow compile again.
#[test]
fn the_contracts_of_the_example_nodes_stay_the_same_bytes() {
    let mag = Mag::with(&example_nodes(), &[]);
    let said = json!({"approvals": mag.hello["factory_approvals"],
        "contracts": mag.hello["factory_contracts"]});
    let frozen: Value = serde_json::from_str(include_str!("../fixtures/contracts.json")).unwrap();
    assert!(
        said == frozen,
        "tests/fixtures/contracts.json says something else"
    );
    assert_eq!(
        said["contracts"].to_string(),
        frozen["contracts"].to_string(),
        "the same contracts, written another way"
    );
    assert_eq!(mag.hello["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(mag.hello["kernel"], "mag-kernel");
    let names = mag.hello["factories"].as_array().unwrap();
    assert!(names.contains(&json!("source")) && names.contains(&json!("shell-script")));
}

#[test]
fn a_ping_is_answered_whatever_came_before_it() {
    let mag = mag();
    for line in [
        "",
        "   ",
        "not JSON",
        "[]",
        "{\"body\": {}}",
        "{\"from\": \"a\", \"body\": 1}",
    ] {
        mag.write(line);
    }
    let strays = [
        json!({}),
        json!({"kind": 1}),
        json!({"kind": "nobody.knows"}),
        json!({"kind": "mag.kill_run", "run_id": "nobody"}),
        json!({"kind": "mag.signal_node"}),
    ];
    for stray in strays {
        mag.send("test", &stray);
    }
    let pong = mag.tell("test", &json!({"kind": "mag.ping", "id": "p"}));
    assert_eq!(
        json!(pong),
        json!([{"kind": "mag.pong", "in_reply_to": "p"}])
    );
}

#[test]
fn the_end_of_the_input_ends_the_runs_and_the_program() {
    let mag = mag();
    mag.start("B", &one_worker());
    mag.start("A", &one_worker());
    mag.send("test", &json!({"kind": "mag.ping", "id": "last"}));
    let (last, ended_well) = close(mag);
    assert!(ended_well);
    assert_eq!(last[0]["in_reply_to"], "last");
    let cancelled = of_kind(&last, "graph.node.cancel");
    assert_eq!(cancelled.len(), 2);
    let results: Vec<_> = of_kind(&last, "mag.run_result")
        .iter()
        .map(|result| (result["run_id"].clone(), result["status"].clone()))
        .collect();
    assert_eq!(
        results,
        [(json!("A"), json!("killed")), (json!("B"), json!("killed"))]
    );
    assert_eq!(
        json!(last.last()),
        json!({"kind": "mag.goodbye", "reason": "stream closed"})
    );
}

#[test]
fn an_input_that_cannot_be_read_ends_the_program_badly() {
    let mag = mag();
    mag.write_bytes(b"\xff\xfe\n");
    let (last, ended_well) = close(mag);
    assert!(last.is_empty() && !ended_well);
}

/// What a node that asks a model for a value learns about the type and the draft.
#[test]
fn a_type_is_answered_with_its_schema_and_a_draft_with_what_is_wrong() {
    let mag = mag();
    let ask = |request: Value| {
        let mut request = request;
        request["kind"] = json!("mag.schema");
        request["id"] = json!("draft");
        let answer = mag.tell("node", &request).remove(0);
        assert_eq!(answer["kind"], "mag.schema_result");
        assert_eq!(answer["id"], "draft");
        json!(answer)
    };
    let schema = json!({"version": mag::schema::SCHEMA_VERSION, "root": {"kind": "bool"}});
    let draft = |text: Value| ask(json!({"schema": schema, "source": text}));
    assert_eq!(
        ask(json!({"schema": schema}))["json_schema"]["type"],
        "boolean"
    );
    assert_eq!(draft(json!("false"))["validation"]["value"], false);
    assert!(draft(json!("123"))["validation"]["violations"][0].is_object());
    assert!(draft(json!(7))["error"].is_string());
    assert!(ask(json!({}))["error"].is_string());
    let newer = json!({"version": 99, "root": {"kind": "bool"}});
    assert!(ask(json!({"schema": newer}))["error"].is_string());

    let error = draft(json!("["))["validation"]["error"].clone();
    assert_eq!(error["kind"], "invalid_json");
    assert_eq!(error["excerpt"], "[");
    let long = format!("[true,\n{}€ x{}", "€".repeat(100), " ".repeat(400));
    let error = draft(json!(long))["validation"]["error"].clone();
    assert_eq!(
        (&error["line"], &error["excerpt_start_column"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(error["excerpt"].as_str().unwrap().chars().count(), 240);
    let far = format!("[{}x", "1,".repeat(100));
    let error = draft(json!(far))["validation"]["error"].clone();
    let start = error["excerpt_start_column"].as_u64().unwrap();
    assert_eq!(error["column"].as_u64().unwrap() - start, 80);
}
