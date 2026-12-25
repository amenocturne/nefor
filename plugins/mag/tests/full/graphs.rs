use serde_json::{json, Value};

use crate::program::{answer, compile, module_roots, Event, Mag};
use crate::stage::{mag, Stage};

fn part<'a>(program: &'a Value, field: &str) -> &'a [Value] {
    program["program"][field].as_array().unwrap()
}

fn params_of<'a>(program: &'a Value, id: &str) -> &'a Value {
    let mut actors = part(program, "actors").iter();
    let actor = actors.find(|actor| actor["id"] == id);
    &actor.unwrap_or_else(|| panic!("no actor {id}"))["params"]["value"]
}

/// The program `source` with the modules most of these tests use.
fn program(source: &str) -> Value {
    let imports = "import core.map.{}\nimport core.types.{}\nimport nefor.artifact.{}\nimport nefor.branch.{}\nimport nefor.contracts.{}\nimport nefor.graph.{}\nimport nefor.workflow.{}\n";
    compile(&format!("{imports}{source}")).unwrap_or_else(|error| panic!("{error}: {source}"))
}

/// Runs a program whose only node with work is the `stub` of the tests, which
/// says its param `value` or else what it got.
fn run(host: &Stage, source: &str) -> Vec<Event> {
    host.start("run", &program(source));
    host.drain()
}

/// The programs of the guide that every agent gets.
fn guide() -> Vec<&'static str> {
    let guide = include_str!("../../../../mag/book/02. nefor/00. Nefor MAG in Five Minutes.md");
    guide
        .split("\n```mag\n")
        .skip(1)
        .map(|entry| entry.split_once("\n```\n").unwrap().0)
        .collect()
}

#[test]
fn the_programs_of_the_guide_compile() {
    let guide = guide();
    for source in &guide {
        compile(source).unwrap();
    }
    assert_eq!(
        guide.len(),
        4,
        "expected both shell examples, the one about written types and the worked development example"
    );
}

#[test]
fn the_development_workflow_of_the_guide_runs() {
    let host = mag();
    let program = compile(guide()[1]).unwrap();
    for (id, script) in [
        ("verification.build", "cargo build"),
        ("verification.test", "cargo test"),
    ] {
        assert_eq!(params_of(&program, id)["script"], script);
    }
    host.start("run", &program);
}

#[test]
fn fixed_operators_run_without_actors_of_their_own() {
    let host = Stage::new();
    let left = json!({"constructor": "Left", "value": 7});
    let cases = [
        (
            "compose",
            r#"nefor.workflow.`>>>`(nefor.graph.source("source", 7), nefor.graph.identity<Int>("right"))"#,
            json!(7),
        ),
        (
            "parallel",
            r#"nefor.workflow.`>>>`(nefor.graph.source("source", (7, "x")), nefor.workflow.`***`(nefor.graph.identity<Int>("left"), nefor.graph.identity<String>("right")))"#,
            json!([7, "x"]),
        ),
        (
            "then",
            r#"nefor.workflow.`*>`(nefor.graph.source("source", 7), nefor.graph.identity<Unit>("right"))"#,
            json!(null),
        ),
        (
            "before",
            r#"nefor.workflow.`<*`(nefor.graph.source("source", 7), nefor.graph.identity<Unit>("right"))"#,
            json!(7),
        ),
        (
            "choice",
            r#"nefor.workflow.`>>>`(nefor.graph.source("source", core.types.Either<Int, String>.Left(7)), nefor.branch.branch<core.types.Either<Int, String>, core.types.Either<Int, String>>("choice", [nefor.branch.on("Left", nefor.branch.wrap<Int, _>("Left")), nefor.branch.on("Right", nefor.branch.wrap<String, _>("Right"))]))"#,
            left,
        ),
        (
            "fanout",
            r#"nefor.workflow.`>>>`(nefor.graph.source("source", 7), nefor.workflow.`&&&`(nefor.graph.identity<Int>("left"), nefor.graph.identity<Int>("right")))"#,
            json!([7, 7]),
        ),
        (
            "pairs-in-a-pair",
            r#"nefor.workflow.`>>>`(nefor.graph.source("source", 7), nefor.workflow.`&&&`(nefor.workflow.`&&&`(nefor.graph.identity<Int>("a"), nefor.graph.identity<Int>("b")), nefor.workflow.`&&&`(nefor.graph.identity<Int>("c"), nefor.graph.identity<Int>("d"))))"#,
            json!([[7, 7], [7, 7]]),
        ),
        (
            "empty-sequence",
            r#"nefor.workflow.sequence<Unit, Int>([])"#,
            json!([]),
        ),
        (
            "sequence",
            r#"nefor.workflow.`>>>`(nefor.graph.source("source", 7), nefor.workflow.sequence([nefor.graph.identity<Int>("first"), nefor.graph.identity<Int>("second")]))"#,
            json!([7, 7]),
        ),
    ];
    for (name, operation, expected) in cases {
        let program = program(&format!("nefor.artifact.compile_graph({operation})"));
        let paths: Vec<_> = (part(&program, "nodes").iter())
            .map(|node| &node["path"])
            .collect();
        let actors: Vec<_> = (part(&program, "actors").iter())
            .map(|actor| &actor["id"])
            .collect();
        if name == "empty-sequence" {
            assert_eq!((actors.len(), paths.len()), (0, 0));
        } else {
            assert_eq!(actors, ["source"], "{name}");
            assert_eq!(paths, [&json!(["source"])], "{name}");
        }
        host.start(name, &program);
        assert_eq!(host.result(name)["value"], expected, "{name}");
    }
}

#[test]
fn a_program_gives_the_value_of_its_last_node() {
    let host = Stage::new();
    for (name, graph, expected) in [
        (
            "a source used twice runs once",
            r#"
let shared = nefor.graph.source("shared", 7)
let left = nefor.workflow.compose("left", shared, nefor.graph.identity<Int>("left-value"))
let right = nefor.workflow.compose("right", shared, nefor.graph.identity<Int>("right-value"))
nefor.artifact.compile_graph(nefor.workflow.fanout("branched", left, right))"#,
            json!([7, 7]),
        ),
        (
            "what comes before another source is kept",
            r#"
let left = nefor.graph.source("left", "retained")
let right = nefor.graph.source("right", "discarded")
nefor.artifact.compile_graph(nefor.workflow.`<*`(left, right))"#,
            json!("retained"),
        ),
        (
            "map leaves an error as it is",
            r#"
let start = nefor.graph.source("start", core.types.Result<String, Int>.Error("failed"))
nefor.artifact.compile_graph(nefor.workflow.result_map(start, nefor.graph.identity<Int>("mapper")))"#,
            json!({"constructor": "Error", "value": "failed"}),
        ),
        (
            "map_error leaves a value as it is",
            r#"
let start = nefor.graph.source("start", core.types.Result<String, Int>.Ok(7))
nefor.artifact.compile_graph(nefor.workflow.map_error(start, nefor.graph.identity<String>("mapper")))"#,
            json!({"constructor": "Ok", "value": 7}),
        ),
        (
            "a bind goes on with a value",
            r#"
type Failure {message: String}
let start = nefor.graph.source("start", core.types.Result<Failure, String>.Ok("accepted"))
let continuation = nefor.workflow.lift<String, Failure, String>("continued", nefor.graph.identity<String>("right"))
nefor.artifact.compile_graph(nefor.workflow.`>=>`(start, continuation))"#,
            json!({"constructor": "Ok", "value": "accepted"}),
        ),
        (
            "a bind stops at an error",
            r#"
type Failure {message: String}
let start = nefor.graph.source("start", core.types.Result<Failure, String>.Error(Failure {message: "rejected"}))
let continuation = nefor.workflow.lift<String, Failure, String>("continued", nefor.graph.identity<String>("right"))
nefor.artifact.compile_graph(nefor.workflow.`>=>`(start, continuation))"#,
            json!({"constructor": "Error", "value": {"message": "rejected"}}),
        ),
    ] {
        host.start(name, &program(graph));
        assert_eq!(host.result(name)["value"], expected, "{name}");
    }
}

#[test]
fn a_result_carries_its_type() {
    let host = Stage::new();
    run(
        &host,
        r#"
type InvestigationInput {prompt: String}
let start = nefor.graph.source("start", (InvestigationInput {prompt: "left"}, InvestigationInput {prompt: "right"}))
nefor.artifact.compile_graph(start)"#,
    );
    let result = host.result("run");
    assert_eq!(result["kind"], "out");
    assert_eq!(
        result["value"],
        json!([{"prompt": "left"}, {"prompt": "right"}])
    );
    assert_eq!(result["semantic_type"]["kind"], "product");
    assert_eq!(
        result["semantic_type"]["items"][0]["name"],
        "<program>.InvestigationInput"
    );
    let ty = mag::json::concrete_type_from_json(&result["semantic_type"]).unwrap();
    assert_eq!(result["semantic_type_id"], ty.stable_id().to_string());
    assert_eq!(result["constructor_id"], result["semantic_type_id"]);
}

/// A node with the factory `stub`, whose param `value` is given, or empty.
fn stub(id: &str, input: &str, output: &str, value: &str) -> String {
    let params = match value {
        "" => "core.map.empty<String, String>()".to_owned(),
        value => {
            format!(r#"core.map.insert(core.map.empty<String, String>(), "value", "{value}")"#)
        }
    };
    format!(
        r#"{{
  let input = nefor.graph.port("{id}", type_tag<{input}>(), "stub.In")
  let output = nefor.graph.port("{id}", type_tag<{output}>(), "stub.Out")
  let actor = nefor.graph.actor("{id}", "nefor.factory.stub", [], {params}, nefor.graph.store_port(input), [nefor.graph.store_port(output)])
  nefor.graph.node("{id}", [actor], [], input, output)
}}"#
    )
}

fn was_ready(events: &[Event], id: &str) -> bool {
    events
        .iter()
        .any(|event| event["kind"] == "mag.actor_ready" && event["id"] == id)
}

#[test]
fn a_node_of_the_config_gives_the_result() {
    let host = Stage::new();
    let echo = stub("echo", "MessageContent", "MessageContent", "");
    let source = format!(
        r#"
type MessageContent {{content: String}}
let start = nefor.graph.source("start", MessageContent {{content: "ordinary"}})
nefor.artifact.compile_graph(nefor.workflow.`>>>`(start, {echo}))"#
    );
    run(&host, &source);
    assert_eq!(host.result("run")["value"], json!({"content": "ordinary"}));
}

#[test]
fn a_value_of_another_type_than_its_output_fails_the_run() {
    let host = Stage::new();
    let broken = stub("broken", "MessageContent", "MessageContent", "not a record");
    let source = format!(
        r#"
type MessageContent {{content: String}}
let start = nefor.graph.source("start", MessageContent {{content: "valid"}})
nefor.artifact.compile_graph(nefor.workflow.`>>>`(start, {broken}))"#
    );
    run(&host, &source);
    let failure = host.failure("run");
    assert!(failure.contains("malformed semantic value"), "{failure}");
    assert!(
        failure.contains("expected <program>.MessageContent"),
        "{failure}"
    );
}

#[test]
fn an_alternative_goes_only_to_its_branch_and_keeps_its_constructor() {
    let host = Stage::new();
    let (left, right) = (
        stub("left", "Left", "Left", ""),
        stub("right", "Right", "Right", ""),
    );
    let source = format!(
        r#"
type Left {{value: String}}
type Right {{value: Int}}
let start = nefor.graph.source("start", core.types.Either<Left, Right>.Left(Left {{value: "chosen"}}))
let selected = nefor.branch.branch<core.types.Either<Left, Right>, core.types.Either<Left, Right>>("selected", [
  nefor.branch.on("Left", nefor.workflow.`>>>`({left}, nefor.branch.wrap("Left"))),
  nefor.branch.on("Right", nefor.workflow.`>>>`({right}, nefor.branch.wrap("Right"))),
])
nefor.artifact.compile_graph(nefor.workflow.`>>>`(start, selected))"#
    );
    let events = run(&host, &source);
    assert!(was_ready(&events, "left"));
    assert!(!was_ready(&events, "right"));
    let result = host.result("run");
    assert_eq!(
        result["value"],
        json!({"constructor": "Left", "value": {"value": "chosen"}})
    );
    let owner = mag::json::concrete_type_from_json(&result["semantic_type"]).unwrap();
    assert_eq!(
        result["constructor_id"],
        owner.constructor_id("Left").unwrap().as_str()
    );
}

#[test]
fn map_error_changes_an_error_and_lets_a_value_through() {
    let host = Stage::new();
    let mapper = stub("map-error", "Failure", "String", "mapped");
    for (run, start, expected) in [
        (
            "error",
            r#"Error(Failure {message: "rejected"})"#,
            json!({"constructor": "Error", "value": "mapped"}),
        ),
        (
            "ok",
            r#"Ok("accepted")"#,
            json!({"constructor": "Ok", "value": "accepted"}),
        ),
    ] {
        let source = format!(
            r#"
type Failure {{message: String}}
let start = nefor.graph.source("start", core.types.Result<Failure, String>.{start})
nefor.artifact.compile_graph(nefor.workflow.map_error(start, {mapper}))"#
        );
        host.start(run, &program(&source));
        let events = host.drain();
        assert_eq!(host.result(run)["value"], expected);
        assert_eq!(was_ready(&events, "map-error"), run == "error");
    }
}

/// The MAG program of the Book that follows `heading`.
fn book_example(heading: &str) -> &'static str {
    let book = include_str!("../../../../mag/book/02. nefor/02. Graphs as Library Data.md");
    let (_, section) = book.split_once(heading).unwrap();
    let (_, code) = section.split_once("```mag\n").unwrap();
    code.split_once("\n```").unwrap().0
}

#[test]
fn the_books_examples_of_ports_compile_and_say_what_is_wrong() {
    compile(book_example("## Targeting part of an input")).unwrap();
    let named = book_example("## Named, typed ports");
    compile(named).unwrap();
    for (from, to, message) in [
        (
            r#"start_flag, "out""#,
            r#"start_flag, "missing""#,
            "unknown output port flag.missing",
        ),
        (
            r#"renamed, "ready""#,
            r#"renamed, "missing""#,
            "unknown input port receiver.missing",
        ),
        (
            r#"renamed, "ready""#,
            r#"renamed, "record""#,
            "edge flag.out -> receiver.record: incompatible type",
        ),
        (
            r#"start_text, "out", renamed, "record", Into.RightSlot(0)"#,
            r#"start_text, "out", renamed, "record", Into.RightSlot(1)"#,
            "edge text.out -> receiver.record: incompatible type",
        ),
    ] {
        assert!(named.contains(from));
        let error = compile(&named.replace(from, to)).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn an_edge_between_types_that_look_alike_is_refused_with_both_names() {
    for (given, taken) in [
        ("<program>.Cat", "<program>.Dog"),
        ("<program>.Name", "String"),
        ("Set<Int>", "List<Int>"),
        ("Map<Int, Int>", "(Int, Int)"),
        ("(Int, Int, Int)", "(Int, Int)"),
        ("core.types.Option<Int>", "List<Int>"),
    ] {
        let [from, to] = [given, taken].map(|ty| ty.replace("<program>.", ""));
        let source = format!(
            r#"
import core.types.{{Option}}
import nefor.{{identity, subgraph, whole_input, whole_output}}
import nefor.graph.named.{{edge}}
type Cat {{name: String}}
type Dog {{name: String}}
newtype Name = String
let given = identity<{from}>("given")
let taken = identity<{to}>("taken")
artifact(edge(
  subgraph(given, [], [whole_output("out", given)]), "out",
  subgraph(taken, [whole_input("in", taken)], []), "in",
).steps)
"#
        );
        let error = compile(&source).unwrap_err();
        let expected =
            format!("edge given.out -> taken.in: incompatible type; expected {taken}, got {given}");
        assert!(error.contains(&expected), "{error}");
    }
}

/// A node `receiver` whose input gets values from `a`, `b` and `c` by `edges`.
fn receiving_graph(input: &str, edges: &str) -> String {
    let is_used = |id: &&str| {
        edges.contains(&format!("_into({id}, ")) || edges.contains(&format!("named_{id},"))
    };
    let used = ["a", "b", "c"].into_iter().filter(is_used);
    let starts: String = used
        .map(|id| format!("nefor.graph.edge(begin, {id}), "))
        .collect();
    format!(
        r#"
import core.map.{{}}
import core.types.{{Either}}
import nefor.{{Into, edge_into as named_edge_into, identity}}
import nefor.graph.{{edge_into}}
import nefor.artifact.{{}}
import nefor.graph.{{}}
import nefor.graph.named as named

type Input = {input}
let stub<T>: fn(String, TypeTag<T>) -> nefor.graph.Node<T, T> = |id, `type`| => {{
  let input = nefor.graph.port(id, `type`, "stub.In")
  let output = nefor.graph.port(id, `type`, "stub.Out")
  let actor = nefor.graph.actor(id, "nefor.factory.stub", [], core.map.empty<String, String>(), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
  nefor.graph.node(id, [actor], [], input, output)
}}
let begin = nefor.graph.source("begin", "begin")
let fed<T>: fn(String, TypeTag<T>) -> nefor.graph.Node<String, T> = |id, `type`| => {{
  let input = nefor.graph.port(id, type_tag<String>(), "stub.In")
  let output = nefor.graph.port(id, `type`, "stub.Out")
  let actor = nefor.graph.actor(id, "nefor.factory.stub", [], core.map.empty<String, String>(), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
  nefor.graph.node(id, [actor], [], input, output)
}}
let a = fed("a", type_tag<String>())
let b = fed("b", type_tag<Int>())
let c = fed("c", type_tag<Bool>())
let pair = identity<(String, Int)>("pair")
let receiver = stub("receiver", type_tag<Input>())
let result = nefor.graph.output<Input>("result")
let named_a = named.subgraph(a, [], [named.whole_output("out", a)])
let named_b = named.subgraph(b, [], [named.whole_output("out", b)])
let named_c = named.subgraph(c, [], [named.whole_output("out", c)])
nefor.artifact.compile(|g| => nefor.graph.add_edges(g, [
  {starts}
  {edges}
  nefor.graph.edge(receiver, result),
]))"#
    )
}

const RIGHT: &str = r#"edge_into(a, receiver, Into.RightSlot(0)),
  edge_into(c, receiver, Into.Left),
  edge_into(b, receiver, Into.RightSlot(1)),"#;

/// A pair waits for its other half while the other alternative goes through.
#[test]
fn edge_into_interleaves_a_whole_alternative_with_a_waiting_pair() {
    let left = r#"edge_into(a, pair, Into.RightSlot(0)),
  edge_into(c, receiver, Into.Right),
  edge_into(b, pair, Into.RightSlot(1)),
  edge_into(pair, receiver, Into.Left),"#;
    let named = r#"named_edge_into(named_a, "out", named_receiver, "pair", Into.RightSlot(0)),
  named.edge(named_c, "out", named_receiver, "flag"),
  named_edge_into(named_b, "out", named_receiver, "pair", Into.RightSlot(1)),"#;
    for (input, edges, whole, assembled) in [
        ("Either<(String, Int), Bool>", left, "Right", "Left"),
        ("Either<Bool, (String, Int)>", RIGHT, "Left", "Right"),
        ("Either<Bool, (String, Int)>", named, "Left", "Right"),
    ] {
        let host = mag();
        let mut source = receiving_graph(input, edges);
        if edges == named {
            source = source.replace(
                "nefor.artifact.compile(",
                r#"let named_receiver = named.subgraph(receiver, [named.input_alternative("flag", receiver, "Left"), named.input_alternative("pair", receiver, "Right")], [named.whole_output("out", receiver)])
nefor.artifact.compile("#,
            );
        }
        host.start("run", &compile(&source).unwrap());
        let fired = host.take_events();
        let feed = |id: &str, value: Value| {
            let step = fired
                .iter()
                .find(|event| event["kind"] == "test.stub" && event["node_id"] == id)
                .unwrap();
            assert!(host.done(&answer(step, "stub.Out", value)));
            let events = host.take_events();
            let mut received = events
                .iter()
                .filter(|event| event["kind"] == "test.stub" && event["node_id"] == "receiver");
            let input = received.next().map(|event| event["input"].clone());
            assert!(received.next().is_none());
            input
        };
        assert_eq!(feed("a", json!("A")), None);
        assert_eq!(
            feed("c", json!(true)),
            Some(json!({"constructor": whole, "value": true}))
        );
        assert_eq!(
            feed("b", json!(2)),
            Some(json!({"constructor": assembled, "value": ["A", 2]}))
        );
    }
}

#[test]
fn edge_into_refuses_an_input_that_is_never_whole() {
    let input = "Either<Bool, (String, Int)>";
    let missing =
        "edge_into(a, receiver, Into.RightSlot(0)), edge_into(c, receiver, Into.Left),".to_owned();
    for (edges, message) in [
        (missing, "gets a value only in slot 0 of 2"),
        (
            RIGHT.replace("RightSlot(1)", "RightSlot(2)"),
            "RightSlot index must be 0 or 1",
        ),
        (
            RIGHT.replace("RightSlot(1)", "RightSlot(0)"),
            "incompatible type; expected String, got Int",
        ),
    ] {
        let error = compile(&receiving_graph(input, &edges)).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    // An alternative may have no edge at all.
    let one = receiving_graph(input, "edge_into(c, receiver, Into.Left),");
    compile(&one).unwrap();
}

#[test]
fn a_nested_result_type_loads() {
    let host = mag();
    let loaded = compile_for(
        &host,
        r#"
import core.types.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}
type InvestigationInput {prompt: String}
let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |selected| => nefor.actors.AuthoredModel.ResolvedModel(selected)
let configured_model = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "mock-provider", model: "mock-model", reasoning_effort: nefor.actors.reasoning_effort("medium")}
let start = nefor.graph.source("task", InvestigationInput {prompt: "test"})
let worker = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("worker", exact_model, nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: configured_model, system: "Answer.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}})
let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>> >("result")
nefor.artifact.compile(|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, worker), nefor.graph.edge(worker, result)]))
"#,
    );
    assert_eq!(loaded["kind"], "mag.loaded", "{loaded:?}");
    let mut actors = part(&loaded["artifact"], "actors").iter();
    assert!(actors.any(|actor| actor["factory"] == "nefor.factory.structured-turn"));
}

/// Has the program itself compile `source`, and gives its answer.
pub(crate) fn compile_for(mag: &Mag, source: &str) -> Event {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("main.mag"), source).unwrap();
    mag.compile(json!({"kind": "mag.load", "source_dir": directory.path(),
        "entry": "main.mag", "module_roots": module_roots()}))
}
