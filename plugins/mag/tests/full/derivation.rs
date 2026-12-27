//! Choosing routes from node types inside a workflow.

use serde_json::{json, Value};

use crate::program::{answer, compile};
use crate::stage::mag;

fn workflow(body: &str) -> Result<Value, String> {
    let names = r#"
import nefor.{>>>, Node, compile_graph, discard, identity, source, wrap}
import nefor.derive.{+, chain, derive, step}
import nefor.graph.{single}
"#;
    compile(&format!("{names}{body}"))
}

#[test]
fn a_retry_reaches_the_same_step_and_the_other_path_leaves_the_loop() {
    let round = |order: &str| {
        workflow(&format!(
            r#"
type Outcome = Again(Int) | Finished(String)
let ask: Node<Int, Outcome> = single("ask", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
let seed = source("seed", 7)
compile_graph(derive<Unit, String>("round", [{order}]))"#
        ))
        .unwrap()
    };
    let program = round("step(seed), step(ask)");
    assert_eq!(program, round("step(ask), step(seed)"));
    let host = mag();
    host.start("run", &program);
    for (input, response) in [
        (7, json!({"constructor": "Again", "value": 8})),
        (8, json!({"constructor": "Finished", "value": "done"})),
    ] {
        let events = host.take_events();
        let mut asked = events.iter().filter(|event| event["kind"] == "test.stub");
        let question = asked.next().unwrap();
        assert_eq!(question["input"], input);
        assert!(asked.next().is_none());
        assert!(host.done(&answer(question, "stub.Out", response)));
    }
    assert_eq!(host.result("run")["value"], "done");
}

#[test]
fn adding_steps_collects_them_without_choosing_their_routes() {
    let program = |strategy: &str, steps: &str| {
        workflow(&format!(
            r#"
let seed = source("start", 7)
let reset = discard<Int>("reset") >>> source("word", "done")
type End = | Done(String)
let end = wrap<String, End>("Done")
compile_graph({strategy}<Unit, End>("group", {steps}))"#
        ))
    };
    let list = "[step(seed), step(reset), step(end)]";
    let ordered = "seed + reset + end";
    let reversed = "end + reset + seed";
    let derived = program("derive", list).unwrap();
    assert_eq!(derived, program("derive", ordered).unwrap());
    assert_eq!(derived, program("derive", reversed).unwrap());
    assert_eq!(
        program("chain", list).unwrap(),
        program("chain", ordered).unwrap()
    );
    assert!(program("chain", reversed)
        .unwrap_err()
        .contains("incompatible type"));
}

#[test]
fn one_input_alternative_can_pass_through_to_the_result() {
    let host = mag();
    for (given, expected) in [(r#"Ready("cached")"#, "cached"), ("Request(7)", "fresh")] {
        let program = workflow(&format!(
            r#"
type Input = Ready(String) | Request(Int)
let lookup = discard<Int>("number") >>> source("lookup", "fresh")
let body = derive<Input, String>("body", [step(lookup)])
compile_graph(source("request", Input.{given}) >>> body)"#
        ))
        .unwrap();
        host.start(expected, &program);
        assert_eq!(host.result(expected)["value"], expected);
    }
}

#[test]
fn the_consumer_receives_only_its_tagged_case_even_when_the_payloads_coincide() {
    let host = mag();
    for (tag, id) in [("Ok", "check"), ("Error", "retry")] {
        let program = workflow(&format!(
            r#"
import core.types.{{Result}}
let review = source("review", Result<Unit, Unit>.{tag}(()))
let check: Node<Result.Ok<Unit, Unit>, String> =
  single("check", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
let retry: Node<Result.Error<Unit, Unit>, String> =
  single("retry", "nefor.factory.stub", [], (), "stub.In", "stub.Out")
compile_graph(derive<Unit, String>("job", [step(retry), step(review), step(check)]))"#
        ))
        .unwrap();
        host.start(id, &program);
        let events = host.take_events();
        let mut asked = events.iter().filter(|event| event["kind"] == "test.stub");
        let question = asked.next().unwrap();
        assert_eq!(question["node_id"], format!("job/{id}"));
        assert_eq!(question["input"], json!({"constructor":tag, "value":null}));
        assert!(asked.next().is_none());
        assert!(host.done(&answer(question, "stub.Out", json!(id))));
        assert_eq!(host.result(id)["value"], id);
    }
}

#[test]
fn a_case_cannot_be_invented_or_lost_by_matching_payloads() {
    for (body, expected) in [
        (
            r#"
let check = discard<Reviewed.Approved>("permit") >>> source("check", "passed")
compile_graph(derive<Unit, String>("run", [step(check)]))"#,
            "run.input gives Unit with no consumer",
        ),
        (
            r#"
let script = source("script", "passed")
let job = derive<Reviewed, String>("run", [step(script)])
compile_graph(source("review", Reviewed.Approved(())) >>> job)"#,
            "Reviewed.Approved shares its Unit payload",
        ),
        (
            r#"
let check = discard<Reviewed.Approved>("permit") >>> source("check", "passed")
let review = source("review", Reviewed.Approved(()))
compile_graph(derive<Unit, String>("run", [step(review), step(check)]))"#,
            "Reviewed.Rejected shares its Unit payload",
        ),
        (
            r#"
let review = source("review", Reviewed.Approved(()))
let check = discard<Reviewed.Approved>("permit") >>> source("check", "passed")
let retry = discard<Reviewed.Rejected>("deny") >>> source("retry", "retry")
let stray = discard<Reviewed>("all") >>> source("answer", "done")
compile_graph(derive<Unit, String>("run", [step(review), step(check), step(retry), step(stray)]))"#,
            "cannot be reached from the input",
        ),
        (
            r#"
type Other = Approved(Unit) | Rejected(Unit)
let check = discard<Other.Approved>("permit") >>> source("check", "passed")
let review = source("review", Reviewed.Approved(()))
compile_graph(derive<Unit, String>("run", [step(review), step(check)]))"#,
            "Reviewed.Approved shares its Unit payload",
        ),
    ] {
        let error = workflow(&format!(
            "type Reviewed = Approved(Unit) | Rejected(Unit)\n{body}"
        ))
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn a_chain_inside_a_derived_node_can_choose_between_steps_of_the_same_type() {
    let commands = r#"
type Report = Text(String) | Number(Int)
let a = step(source("a", "first"))
let b = step(source("b", "second"))
let next = step(discard<String>("next"))
"#;
    let host = mag();
    for (order, expected) in [("a, next, b", "second"), ("b, next, a", "first")] {
        let ambiguous = workflow(&format!(
            r#"{commands}
compile_graph(derive<Unit, Report>("all", [{order}]))"#
        ))
        .unwrap_err();
        assert!(
            ambiguous.contains("ambiguous consumers: a, b"),
            "{ambiguous}"
        );

        let program = workflow(&format!(
            r#"{commands}
let chosen = chain<Unit, String>("in order", [{order}])
compile_graph(derive<Unit, Report>("all", [step(chosen)]))"#
        ))
        .unwrap();
        host.start(expected, &program);
        assert_eq!(
            host.result(expected)["value"],
            json!({"constructor": "Text", "value": expected})
        );
    }
}

#[test]
fn a_missing_or_ambiguous_route_names_the_values_involved() {
    for (body, expected) in [
        (
            r#"
type Given = Item(Int) | Blank
type Wanted = Item(Int) | Blank
compile_graph(derive<Unit, Wanted>("run", [step(source("foreign", Given.Item(7)))]))"#,
            "Given.Item gives Int with no consumer",
        ),
        (
            r#"
type Choice = Accept(String) | Reject(String)
compile_graph(derive<Unit, Choice>("run", [step(source("reply", "x"))]))"#,
            "Choice.Accept, run.result via <program>.Choice.Reject",
        ),
        (
            r#"
let body = derive<Int, String>("run", [step(identity<Int>("retry"))])
compile_graph(source("request", 7) >>> body)"#,
            "has no path to the result",
        ),
        (
            r#"
let body = derive<Unit, Int>("run", [step(source("start", 7)), step(identity<Bool>("stray"))])
compile_graph(body)"#,
            "cannot be reached from the input",
        ),
        (
            r#"
compile_graph(chain<Unit, Int>("run", [step(source("a", 7)), step(source("b", 8))]))"#,
            "a -> b: incompatible type; expected Unit, got Int",
        ),
    ] {
        let problem = workflow(body).unwrap_err();
        assert!(problem.contains(expected), "{problem}");
    }
}
