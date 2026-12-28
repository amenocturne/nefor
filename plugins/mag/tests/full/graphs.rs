use serde_json::{json, Value};

use crate::program::{answer, compile, inputs, module_roots, Event, Mag};
use crate::stage::{mag, Stage};

#[path = "derivation.rs"]
mod derivation;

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
    let guide = include_str!("../../../../mag/book/workflows/00. Nefor MAG in Five Minutes.md");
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
        5,
        "expected command, development, retries, written types and dynamic workers"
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
fn an_instance_scopes_even_a_fixed_name_without_changing_labels_or_values() {
    let host = mag();
    let graph = compile(
        r#"
import nefor.{compile_graph, node_named, rename, sequence, source}
let fixed = | | => node_named("job", source("scan", "scan"))
let left = rename("first", node_named("a", fixed()))
let right = node_named("b", fixed())
compile_graph(sequence([left, right, source("a/job/scan", "a/job/scan")]))
"#,
    )
    .unwrap();
    let ids: Vec<_> = part(&graph, "actors")
        .iter()
        .map(|actor| actor["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["a/job/scan", "b/job/scan", "a~1job~1scan"]);
    assert!(part(&graph, "nodes")
        .iter()
        .any(|node| node["path"] == json!(["first", "job", "scan"])
            && node["members"] == json!(["a/job/scan"])));
    host.start("copies", &graph);
    assert_eq!(
        host.result("copies")["value"],
        json!(["scan", "scan", "a/job/scan"])
    );
}

#[test]
fn same_name_and_contents_do_not_make_a_reference() {
    for source in [
        r#"import nefor.{&&&, compile_graph, source}
compile_graph(source("b", 7) &&& source("b", 7))"#,
        r#"import nefor.{source}
import nefor.graph.{edge, graph, output}
import nefor.artifact.{compile}
let result = output<Int>("out")
compile(graph([edge(source("b", 7), result), edge(source("b", 7), result)]))"#,
    ] {
        let problem = compile(source).unwrap_err();
        assert!(
            problem.contains("was constructed more than once"),
            "{problem}"
        );
    }
}

#[test]
fn a_shared_subgraph_keeps_the_scopes_inside_and_around_it() {
    let host = mag();
    let graph = compile(
        r#"
import nefor.{compile_graph, node_named, sequence, source}
let fixed = node_named("job", source("scan", "scan"))
let copies = sequence([node_named("a", fixed), node_named("b", fixed)])
compile_graph(node_named("outer", copies))
"#,
    )
    .unwrap();
    let actors = part(&graph, "actors");
    assert_eq!(actors.len(), 1);
    assert_eq!(actors[0]["id"], "outer/job/scan");
    host.start("copies", &graph);
    assert_eq!(host.result("copies")["value"], json!(["scan", "scan"]));
}

#[test]
fn separate_inputs_to_one_actor_are_still_separate_routes() {
    let graph = compile(
        r#"
import nefor.{&&&, >>>, compile_graph, node_named, source}
import nefor.graph.{single}
let b = single<String, Int, Int>("b", "test.stub", [], "value", "in", "out")
let left = node_named("left", source("input", 1) >>> b)
let right = node_named("right", source("input", 2) >>> b)
compile_graph(left &&& right)
"#,
    )
    .unwrap();
    let routes = part(&graph, "routes");
    assert_eq!(routes.len(), 2);
    assert_ne!(routes[0]["from"], routes[1]["from"]);
    for route in routes {
        assert_eq!(route["to"]["endpoint"]["value"]["id"], "b");
    }
}

#[test]
fn two_display_groups_can_use_the_same_source() {
    let host = mag();
    let graph = compile(
        r#"
import nefor.{&&&, compile_graph, fanout, source}
let b = source("b", 2)
let left = fanout("ab", source("a", 1), b)
let right = fanout("bc", b, source("c", 3))
compile_graph(left &&& right)
"#,
    )
    .unwrap();
    host.start("overlap", &graph);
    assert_eq!(host.result("overlap")["value"], json!([[1, 2], [2, 3]]));
}

#[test]
fn an_incoming_edge_on_one_alias_prevents_another_starting_early() {
    let graph = compile(
        r#"
import nefor.{node_named, source}
import nefor.artifact.{compile}
import nefor.graph.{edge, graph, output}
let gate = source("gate", nil)
let step = source("script", "output")
let left = node_named("left", step)
let right = node_named("right", step)
let out = output<String>("out")
compile(graph([edge(gate, left), edge(left, out), edge(right, out)]))
"#,
    )
    .unwrap();
    let messages = part(&graph, "messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["to"]["endpoint"]["value"]["id"], "gate");
    let host = mag();
    host.start("shared", &graph);
    assert_eq!(host.result("shared")["value"], "output");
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
    let book = include_str!("../../../../mag/book/workflows/07. Inside the Library.md");
    let (_, section) = book.split_once(heading).unwrap();
    let (_, code) = section.split_once("```mag\n").unwrap();
    code.split_once("\n```").unwrap().0
}

#[test]
fn the_books_examples_of_ports_compile_and_say_what_is_wrong() {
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
        // Half of the pair.
        (
            r#"source("text", "A") &&& source("count", 2)"#,
            r#"source("text", "A")"#,
            "edge text.out -> receiver.record: incompatible type; expected (String, Int), got String",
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
import nefor.{{identity}}
import nefor.graph.named.{{edge, subgraph, whole_input, whole_output}}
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

/// `receiver` gets the pair of `a` and `b`, or what `c` gives.
const RECEIVING: &str = r#"
import nefor.{&&&, Node}
import nefor.artifact.{compile}
import nefor.graph.{graph, output, single}
import nefor.graph.named.{edge, input_alternative, subgraph, whole_input, whole_output}
type Input = Flag(Bool) | Pair((String, Int))
let stub<I, O>: fn(String) -> Node<I, O> = |id| =>
  single(id, "nefor.factory.stub", [], (), "stub.In", "stub.Out")
let pair = stub<Unit, String>("a") &&& stub<Unit, Int>("b")
let flag = stub<Unit, Bool>("c")
let receiver = stub<Input, String>("receiver")
let result = output<String>("result")
let pair_given = subgraph(pair, [], [whole_output("out", pair)])
let flag_given = subgraph(flag, [], [whole_output("out", flag)])
let receiving = subgraph(
  receiver,
  [input_alternative("flag", receiver, "Flag"), input_alternative("pair", receiver, "Pair")],
  [whole_output("out", receiver)],
)
compile(graph([
  edge(pair_given, "out", receiving, "pair"),
  edge(flag_given, "out", receiving, "flag"),
  edge(receiving, "out", subgraph(result, [whole_input("in", result)], []), "in"),
]))"#;

/// A pair waits for its other half while the other alternative goes through.
#[test]
fn another_alternative_does_not_wait_for_a_pair() {
    let host = mag();
    host.start("run", &compile(RECEIVING).unwrap());
    let started = host.take_events();
    let feed = |id: &str, value: Value| {
        let is_step = |event: &&Event| event["kind"] == "test.stub" && event["node_id"] == id;
        let step = started.iter().find(is_step).unwrap();
        assert!(host.done(&answer(step, "stub.Out", value)));
        let events = host.take_events();
        let received = events.iter().filter(|event| event["kind"] == "test.stub");
        received
            .map(|event| event["input"].clone())
            .collect::<Vec<_>>()
    };
    let flag = json!({"constructor": "Flag", "value": true});
    let pair = json!({"constructor": "Pair", "value": ["A", 2]});
    assert_eq!(feed("a", json!("A")), Vec::<Value>::new());
    assert_eq!(feed("c", json!(true)), [flag]);
    assert_eq!(feed("b", json!(2)), [pair]);

    // An alternative may have no edge at all.
    let edge = "  edge(flag_given, \"out\", receiving, \"flag\"),\n";
    assert!(RECEIVING.contains(edge));
    compile(&RECEIVING.replace(edge, "")).unwrap();
}

#[test]
fn an_edge_that_gives_one_half_of_a_pair_is_refused() {
    let source = r#"
import nefor.{source}
import nefor.artifact.{compile}
import nefor.graph.{graph, output}
import nefor.graph.named.{edge, subgraph, whole_input, whole_output}
let text = source("text", "A")
let number = source("number", 1)
let result = output<(String, Int)>("result")
let pair = subgraph(result, [whole_input("in", result)], [])
compile(graph([
  edge(subgraph(text, [], [whole_output("out", text)]), "out", pair, "in"),
  edge(subgraph(number, [], [whole_output("out", number)]), "out", pair, "in"),
]))"#;
    let error = compile(source).unwrap_err();
    let expected =
        "edge text.out -> result.in: incompatible type; expected (String, Int), got String";
    assert!(error.contains(expected), "{error}");
}

/// The parts of a list belong together only when they come from the same case.
#[test]
fn cases_can_give_lists_of_different_lengths() {
    for (case, expected) in [
        ("Left", json!(["x", "x"])),
        ("Right", json!(["x", "x", "x"])),
    ] {
        let source = format!(
            r#"
import core.types.{{Either}}
import nefor.{{>>>, Node, branch, compile_graph, identity, on, sequence, source}}
let copies: fn(String, List<String>) -> Node<String, List<String>> = |prefix, names| =>
  sequence(map(|name| => identity<String>(str(prefix, name)), names))
let given: Either<String, String> = Either.{case}("x")
compile_graph(source("given", given) >>> branch("copies", [
  on("Left", copies("left-", ["1", "2"])),
  on("Right", copies("right-", ["1", "2", "3"])),
]))
"#
        );
        let host = mag();
        host.start("run", &compile(&source).unwrap());
        assert_eq!(host.result("run")["value"], expected);
    }
}

#[test]
fn a_nested_result_type_loads() {
    let host = mag();
    let loaded = compile_for(
        &host,
        r#"
import agents.{AgentConfig, agent}
import core.types.{Result}
import nefor.{>>>, AgentError, TextAnswer, compile_graph, read_only_tools, source}
type Task {prompt: String}
alias Answer = Result<AgentError, TextAnswer>
let config = AgentConfig {system: "Answer.", toolset: read_only_tools}
compile_graph(source("task", Task {prompt: "test"}) >>> agent<Task, Answer>("worker", config))
"#,
    );
    assert_eq!(loaded["kind"], "mag.loaded", "{loaded:?}");
    let mut actors = part(&loaded["artifact"], "actors").iter();
    assert!(actors.any(|actor| actor["factory"] == "nefor.factory.check"));
}

/// Has the program itself compile `source`, and gives its answer.
pub(crate) fn compile_for(mag: &Mag, source: &str) -> Event {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("main.mag"), source).unwrap();
    mag.compile(json!({"kind": "mag.load", "source_dir": directory.path(),
        "entry": "main.mag", "module_roots": module_roots(), "inputs": inputs()}))
}
