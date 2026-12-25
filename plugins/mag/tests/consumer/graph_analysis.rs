use serde_json::{json, Value};
use std::fs;

fn workspace(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "nefor-mag-graph-analysis-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(path.join("core")).unwrap();
    path
}

fn run(name: &str, source: &str, inputs: Value) -> Value {
    let root = workspace(name);
    fs::create_dir_all(root.join("nefor")).unwrap();
    fs::write(
        root.join("nefor/toolsets.json"),
        r#"{"starts_workflows":"start-child","read_only":{"policy":"ReadOnly","tools":["read_file"]},"general":{"policy":"Default","tools":["read_file","write_file"]}}"#,
    )
    .unwrap();
    fs::write(root.join("main.mag"), source).unwrap();
    let mag_lib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
    mag::compile_file(
        mag::FileCompileRequest {
            source_dir: &root,
            entry: "main.mag",
            inputs,
            module_roots: &[
                crate::mag_checkout::root().join("lib"),
                root.clone(),
                mag_lib,
            ],
            options: mag::CompilerOptions::default(),
        },
        None,
    )
    .unwrap()
}

fn run_error(name: &str, source: &str) -> String {
    let root = workspace(name);
    fs::create_dir_all(root.join("nefor")).unwrap();
    fs::write(
        root.join("nefor/toolsets.json"),
        r#"{"starts_workflows":"start-child","read_only":{"policy":"ReadOnly","tools":["read_file"]},"general":{"policy":"Default","tools":["read_file","write_file"]}}"#,
    )
    .unwrap();
    fs::write(root.join("main.mag"), source).unwrap();
    let mag_lib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
    mag::compile_file(
        mag::FileCompileRequest {
            source_dir: &root,
            entry: "main.mag",
            inputs: json!({}),
            module_roots: &[
                crate::mag_checkout::root().join("lib"),
                root.clone(),
                mag_lib,
            ],
            options: mag::CompilerOptions::default(),
        },
        None,
    )
    .unwrap_err()
    .to_string()
}

fn compile(name: &str, source: &str) -> Value {
    run(name, source, json!({}))["program"]["initial"].clone()
}

fn names(list: &Value, field: &str) -> Vec<String> {
    let items = list.as_array().unwrap().iter();
    items
        .map(|item| item[field].as_str().unwrap().to_owned())
        .collect()
}

/// Makes nodes of one actor each: `stub("id", type_tag<In>(), type_tag<Out>())`.
const STUB: &str = r#"
import nefor.artifact.{compile, compile_graph, delta as delta_artifact}
import nefor.dynamic.{traverse}
import nefor.graph.{Graph, Node, actor, add_edges, edge, graph, identity, node, output, port, source, store_port}
import nefor.workflow.{compose, fanout, node_named}
let stub<I, O>: fn(String, TypeTag<I>, TypeTag<O>) -> Node<I, O> = |id, in_type, out_type| => {
  let input = port(id, in_type, "stub.In")
  let out = port(id, out_type, "stub.Out")
  node(id, [actor(id, "test.stub", [], (), store_port(input), [store_port(out)])], [], input, out)
}
"#;

fn with_stub(source: &str) -> String {
    format!("{STUB}{source}")
}

#[test]
fn actors_come_in_the_order_of_the_edges_and_a_repeated_edge_adds_nothing() {
    let program = |name: &str, edges: &str| {
        compile(
            name,
            &with_stub(&format!(
                r#"
let start = source("z-start", "start")
let middle = stub("m-middle", type_tag<String>(), type_tag<String>())
let tail = stub("a-tail", type_tag<String>(), type_tag<String>())
let result = output<String>("a-result")
compile(|_| => graph([{edges}]))
"#
            )),
        )
    };
    let edges = "edge(start, middle), edge(middle, tail), edge(tail, result)";
    let plain = program("ordered", edges);
    assert_eq!(
        names(&plain["actors"], "id"),
        ["z-start", "m-middle", "a-tail"]
    );
    let from = |route: &Value| route["from"]["endpoint"]["value"]["id"].clone();
    let routes: Vec<_> = plain["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(from)
        .collect();
    assert_eq!(routes, ["z-start", "m-middle"]);
    let messages = plain["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["to"]["endpoint"]["value"]["id"], "z-start");

    let repeated = program("ordered-repeated", &format!("{edges}, edge(start, middle)"));
    assert_eq!(repeated, plain);
}

#[test]
fn a_node_that_two_others_share_runs_once() {
    let program = compile(
        "shared-node",
        &with_stub(
            r#"
let shared = source("shared", 7)
let left = compose("left", shared, stub("left-value", type_tag<Int>(), type_tag<Int>()))
let right = compose("right", shared, stub("right-value", type_tag<Int>(), type_tag<Int>()))
compile_graph(fanout("branched", left, right))
"#,
        ),
    );
    assert_eq!(
        names(&program["actors"], "id"),
        ["shared", "left-value", "right-value"]
    );
    assert_eq!(program["messages"].as_array().unwrap().len(), 1);
}

#[test]
fn a_compound_may_have_the_name_of_a_node_in_it() {
    let program = compile(
        "compound-and-child",
        &with_stub(
            r#"
compile_graph(compose("same-id", source("same-id", 1), identity<Int>("next")))
"#,
        ),
    );
    assert_eq!(names(&program["actors"], "id"), ["same-id"]);
}

/// One id for two things is a mistake that the error places, without the values
/// that differ: they can be long, and private.
#[test]
fn one_id_for_two_definitions_is_refused() {
    for (name, source, expected) in [
        (
            "actor",
            r#"
let left = node_named("left", source("same", "private one"))
let right = node_named("right", source("same", "private two"))
compile_graph(fanout("pair", left, right))
"#,
            r#"identity conflict: actor "same" has different definitions at "pair/left/same" and "pair/right/same": params. Use distinct IDs for different definitions."#,
        ),
        (
            "operation",
            r#"
let each = source("items", nefor.dynamic.DynamicList<String> {items: ["private one"]})
let left = compose("left", each, traverse("same", stub("one", type_tag<String>(), type_tag<String>())))
let right = compose("right", each, traverse("same", stub("two", type_tag<String>(), type_tag<String>())))
compile_graph(fanout("pair", left, right))
"#,
            r#"identity conflict: operation "same.expand" has different definitions. Use distinct IDs for different definitions."#,
        ),
        (
            "node",
            r#"
let start = source("start", "private one")
let done = stub("same", type_tag<String>(), type_tag<String>())
let result = output<String>("result")
compile(|_| => graph([
  edge(start, identity<String>("same")), edge(identity<String>("same"), result),
  edge(start, done), edge(done, result),
]))
"#,
            r#"identity conflict: node "same" has different definitions. Use distinct IDs for different definitions."#,
        ),
    ] {
        let imports = "import nefor.dynamic.{}\n";
        let error = run_error(
            &format!("conflict-{name}"),
            &format!("{imports}{}", with_stub(source)),
        );
        let error = error.replace("\\\"", "\"");
        assert!(error.contains(expected), "{name}: {error}");
        assert!(!error.contains("private"), "{name}: {error}");
    }
}

#[test]
fn a_conflict_of_actors_names_each_field_that_differs() {
    let differing = run(
        "conflicting-fields",
        r#"
import nefor.graph.{Actor, actor, port, store_port}
import nefor.graph.check.{conflicts}
let int = store_port(port("same", type_tag<Int>(), "in"))
let text = store_port(port("same", type_tag<String>(), "in"))
let made: fn(String, List<TypeDescriptor>, Int) -> Actor = |factory, types, params| =>
  actor("same", factory, types, params, int, [int])
let base = made("test.one", [], 1)
let variants: List<Actor> = [
  made("test.other", [], 1),
  made("test.one", [text.type], 1),
  made("test.one", [], 2),
  (assoc(base, "input", text): Actor),
  (assoc(base, "outputs", [text]): Actor),
  made("test.other", [], 2),
]
artifact(map(|variant| => conflicts([base, variant], [], []), variants))
"#,
        json!({}),
    );
    let expected = [
        ": factory.",
        ": type_arguments.",
        ": params.",
        ": input.",
        ": outputs.",
        ": factory, params.",
    ];
    for (errors, fields) in differing.as_array().unwrap().iter().zip(expected) {
        let errors = errors.as_array().unwrap();
        assert_eq!(errors.len(), 1, "{fields}: {errors:?}");
        assert!(errors[0].as_str().unwrap().contains(fields), "{errors:?}");
    }
}

#[test]
fn every_node_is_between_a_start_and_the_output() {
    let error_of = |name: &str, edges: &str| {
        let source = with_stub(&format!(
            r#"
let text = type_tag<String>()
let start = source("start", "go")
let result = output<String>("result")
compile(|_| => graph([{edges}]))
"#
        ));
        run_error(name, &source).replace("\\\"", "\"")
    };
    let cycle = compile(
        "cycle",
        &with_stub(
            r#"
let text = type_tag<String>()
let one = stub("one", text, text)
let two = stub("two", text, text)
compile(|_| => graph([
  edge(source("start", "go"), one), edge(one, two), edge(two, one), edge(two, output("result")),
]))
"#,
        ),
    );
    assert_eq!(names(&cycle["actors"], "id"), ["start", "one", "two"]);

    for (name, edges, expected) in [
        ("no-edges", "", "graph needs at least one edge"),
        (
            "unreachable-cycle",
            r#"edge(start, result),
               edge(stub("one", text, text), stub("two", text, text)),
               edge(stub("two", text, text), stub("one", text, text))"#,
            r#"node "one" cannot be reached from a node that starts by itself"#,
        ),
        (
            "dead-branch",
            r#"edge(start, result), edge(start, stub("branch", text, text))"#,
            r#"node "branch" does not lead to the output node"#,
        ),
        (
            "circle",
            r#"edge(start, identity<String>("one")), edge(identity<String>("one"), identity<String>("two")),
               edge(identity<String>("two"), identity<String>("one")), edge(identity<String>("two"), result)"#,
            r#"nodes ["one","two"] only pass a value around in a circle"#,
        ),
        (
            "no-output",
            r#"edge(start, stub("last", text, text))"#,
            "graph needs exactly one output node, but has 0: []",
        ),
        (
            "two-outputs",
            r#"edge(start, result), edge(start, output("other"))"#,
            r#"graph needs exactly one output node, but has 2: ["result","other"]"#,
        ),
    ] {
        let error = error_of(name, edges);
        assert!(error.contains(expected), "{name}: {error}");
    }
}

#[test]
fn an_output_that_nothing_takes_is_refused() {
    let error = run_error(
        "output-nothing-takes",
        &with_stub(
            r#"
let start = port("worker", type_tag<Unit>(), "in")
let one = port("worker", type_tag<String>(), "one")
let two = port("worker", type_tag<Int>(), "two")
let worker = actor("worker", "test.stub", [], (), store_port(start), [store_port(one), store_port(two)])
compile_graph(node("worker", [worker], [], start, one))
"#,
        ),
    );
    assert!(
        error.contains("nothing takes the output worker.two of type Int"),
        "{error}"
    );
}

/// A sum or a product with a Unit in it is still a value to wait for.
#[test]
fn only_a_node_that_takes_unit_starts_by_itself() {
    let program = |ty: &str| {
        with_stub(&format!(
            "type Maybe = Ready | Waiting(String)
compile_graph(stub(\"first\", type_tag<{ty}>(), type_tag<String>()))"
        ))
    };
    let started = compile("unit-root", &program("Unit"));
    assert_eq!(started["messages"].as_array().unwrap().len(), 1);
    for ty in ["Maybe", "(Unit, String)"] {
        let source = program(ty).replace("compile_graph(", "compile(|_| => graph([edge(");
        let source = format!(
            "{}, output(\"result\"))]))",
            source.strip_suffix(')').unwrap()
        );
        let error = run_error("not-a-unit-root", &source);
        assert!(
            error.contains("has no incoming edge, and it cannot start without one"),
            "{ty}: {error}"
        );
    }
}

/// Each actor of a delta that takes Unit is started, unless the delta itself
/// sends something to that input.
#[test]
fn a_delta_starts_the_actors_nothing_else_feeds() {
    let messages = |name: &str, routes: &str, messages: &str| {
        let artifact = run(
            name,
            &with_stub(&format!(
                r#"
import nefor.graph.{{Route, delta, message}}
let unit = type_tag<Unit>()
let one = stub("one", unit, unit)
let two = stub("two", unit, unit)
let elsewhere = store_port(port("one", unit, "other"))
delta_artifact(delta(concat(one.actors, two.actors), [{routes}], [{messages}], []))
"#
            )),
            json!({}),
        );
        let messages = artifact["delta"]["messages"].as_array().unwrap().iter();
        messages
            .map(|message| {
                assert_eq!(message["content"]["value"]["kind"], message["to"]["wire"]);
                let id = &message["to"]["endpoint"]["value"]["id"];
                format!(
                    "{}.{}",
                    id.as_str().unwrap(),
                    message["to"]["wire"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(messages("delta", "", ""), ["one.stub.In", "two.stub.In"]);
    assert_eq!(
        messages("delta-told", "", "message(store_port(two.input), [], nil)"),
        ["two.stub.In", "one.stub.In"]
    );
    assert_eq!(
        messages("delta-elsewhere", "", "message(elsewhere, [], nil)"),
        ["one.other", "one.stub.In", "two.stub.In"]
    );
    let route = "Route {from: store_port(two.output), to: store_port(one.input), transforms: []}";
    assert_eq!(messages("delta-routed", route, ""), ["two.stub.In"]);
}

#[test]
fn two_values_of_one_type_keep_their_slots() {
    let program = compile(
        "equal-slots",
        &with_stub(
            r#"
let both = fanout("both", identity<Int>("left"), identity<Int>("right"))
let sink = stub("sink", type_tag<(Int, Int)>(), type_tag<String>())
compile_graph(compose("all", compose("two", source("shared", 7), both), sink))
"#,
        ),
    );
    assert_eq!(names(&program["actors"], "id"), ["shared", "sink"]);
    let routes = program["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0]["from"], routes[1]["from"]);
    assert_eq!(routes[0]["to"], routes[1]["to"]);
    assert_ne!(routes[0]["id"], routes[1]["id"]);
    for (slot, route) in routes.iter().enumerate() {
        let step = &route["transforms"][0];
        assert_eq!(step["constructor"], "Assemble");
        assert_eq!(step["value"]["slot"], slot);
        assert_eq!(step["value"]["path"], json!([0]));
    }
}

#[test]
fn a_sequence_gives_a_list_in_its_order() {
    let program = compile(
        "sequence-order",
        &with_stub(
            r#"
let one: Node<Unit, String> = source("one", "1")
compile_graph(nefor.workflow.sequence([one, source("two", "2"), source("three", "3")]))
"#,
        )
        .replacen("\nimport", "\nimport nefor.workflow.{}\nimport", 1),
    );
    assert_eq!(names(&program["actors"], "id"), ["one", "two", "three"]);
    let leaves = program["result"]["from"]["leaves"].as_array().unwrap();
    let slot = |leaf: &Value| leaf["steps"][0]["value"]["slot"].clone();
    assert_eq!(leaves.iter().map(slot).collect::<Vec<_>>(), [0, 1, 2]);
}

/// What a traverse can't add again for each item. Whether the factories of a
/// worker allow copies is asked of each program by the plugin (its tests of
/// workers are in `mag_plugin_full`).
#[test]
fn traverse_refuses_workers_it_cannot_copy() {
    for (name, worker, expected) in [
        (
            "stream-output",
            r#"stub("worker", type_tag<String>(), type_tag<nefor.dynamic.DynamicList<String>>())"#,
            "a worker cannot take or give a stream: nefor.dynamic.DynamicList<String>",
        ),
        (
            "traverse-inside",
            r#"compose("worker",
                compose("inner", source("items", nefor.dynamic.DynamicList<String> {items: []}),
                  traverse("inside", stub("one", type_tag<String>(), type_tag<String>()))),
                stub("last", type_tag<nefor.dynamic.DynamicList<String>>(), type_tag<String>()))"#,
            "a worker cannot have a traverse in it",
        ),
        (
            "two-definitions",
            r#"fanout("worker", source("same", "one"), source("same", "two"))"#,
            r#"identity conflict: actor "same" has different definitions"#,
        ),
        (
            "output-nothing-takes",
            r#"assoc(stub("worker", type_tag<String>(), type_tag<String>()), "actors", concat(
                stub("worker", type_tag<String>(), type_tag<String>()).actors,
                stub("idle", type_tag<String>(), type_tag<String>()).actors))"#,
            "nothing comes to the input idle.stub.In of type String",
        ),
    ] {
        let source = with_stub(&format!("artifact(traverse(\"bad\", {worker}))"));
        let error = run_error(
            &format!("traverse-refuses-{name}"),
            &format!("import nefor.dynamic.{{}}\n{source}"),
        )
        .replace("\\\"", "\"");
        assert!(error.contains(r#"traverse "bad": "#), "{name}: {error}");
        assert!(error.contains(expected), "{name}: {error}");
    }
}

#[test]
fn nefor_artifact_emits_exact_versioned_program_and_delta_envelopes() {
    let program = run(
        "program-envelope",
        r#"
type MessageContent {content: String}

import nefor.artifact.{}
import nefor.graph.{}
import nefor.contracts.{}
import core.map.{}
let start = nefor.graph.source("start", MessageContent {content: "hello"})
let result = nefor.graph.output<MessageContent>("result")
let close: fn(nefor.graph.Graph) -> nefor.graph.Graph = |graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, result)])
nefor.artifact.compile(close)
"#,
        json!({}),
    );
    assert_eq!(program["format"], "nefor.mag");
    assert_eq!(program["version"], 4);
    assert_eq!(program["kind"], "program");
    assert_eq!(program["program"]["operations"], json!([]));
    let initial = &program["program"]["initial"];
    assert!(initial.get("rules").is_none());
    assert!(initial.get("result").is_some());
    assert!(program.get("actors").is_none());

    let delta = run(
        "delta-envelope",
        r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.contracts.{}
import core.map.{}
nefor.artifact.delta(nefor.graph.delta([], [], [], []))
"#,
        json!({}),
    );
    assert_eq!(delta["format"], "nefor.mag");
    assert_eq!(delta["version"], 4);
    assert_eq!(delta["kind"], "delta");
    assert!(delta["delta"].get("result").is_none());
    assert!(delta["delta"].get("operations").is_none());
    assert!(delta["delta"].get("rules").is_none());
}

#[test]
fn compile_graph_closes_one_terminal_through_existing_graph_values() {
    let explicit = run(
        "compile-graph-explicit",
        r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.contracts.{}
import core.map.{}
let start = nefor.graph.source("start", "hello")
let result = nefor.graph.output_for("result", start)
let close: fn(nefor.graph.Graph) -> nefor.graph.Graph = |graph| =>
  nefor.graph.add_edges(graph, [nefor.graph.edge(start, result)])
nefor.artifact.compile(close)
"#,
        json!({}),
    );
    let convenient = run(
        "compile-graph-convenient",
        r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.contracts.{}
import core.map.{}
let start = nefor.graph.source("start", "hello")
nefor.artifact.compile_graph(start)
"#,
        json!({}),
    );

    assert_eq!(convenient, explicit);
    assert_eq!(convenient["format"], "nefor.mag");
    assert_eq!(convenient["version"], 4);
    assert_eq!(convenient["kind"], "program");
    assert_eq!(
        convenient["program"]["initial"]["actors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        convenient["program"]["initial"]["result"]["from"]["leaves"][0]["port"]["endpoint"]
            ["value"]["id"],
        "start"
    );
    assert!(convenient["program"]["initial"].get("junctions").is_none());

    let collision = run(
        "compile-graph-collision",
        r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.contracts.{}
import core.map.{}
let result = nefor.graph.source("result", "hello")
nefor.artifact.compile_graph(result)
"#,
        json!({}),
    );
    assert_eq!(
        collision["program"]["initial"]["result"]["from"]["leaves"][0]["port"]["endpoint"]["value"]
            ["id"],
        "result"
    );
}

#[test]
fn nefor_facade_supports_one_import_shell_and_map_error() {
    let artifact = run(
        "nefor-facade-shell",
        r#"
import nefor
compile_graph(script("hello", ShellScriptParams {script: "printf 'hello\\n'", cwd: ".", timeout: Timeout.Milliseconds(30000)}))
"#,
        json!({}),
    );

    assert_eq!(artifact["program"]["initial"]["actors"][0]["id"], "hello");
    assert_eq!(
        artifact["program"]["initial"]["actors"][0]["params"]["value"]["timeout"]["milliseconds"],
        30000
    );

    let mapped = run(
        "nefor-facade-map-error",
        r#"
import core.types.{}
import nefor
let input = identity<core.types.Result<String, Int>>("input")
let mapper = identity<String>("mapper")
artifact(map_error(input, mapper).id)
"#,
        json!({}),
    );
    assert_eq!(mapped, json!("input"));
}

#[test]
fn empty_sequence_is_an_anonymous_empty_list_transformation() {
    let artifact = run(
        "empty-structural-sequence",
        r#"
import nefor.graph.{}
import nefor.workflow.{}
let empty = nefor.workflow.sequence<String, Int>([])
artifact(empty)
"#,
        json!({}),
    );
    assert_eq!(artifact["actors"], json!([]));
    assert_eq!(artifact["nodes"], json!([]));
    assert_eq!(
        artifact["output"]["boundary"]["through"][0]["steps"][0]["constructor"],
        "EmptyList"
    );
}

#[test]
fn exact_unit_root_cache_preserves_actual_activation_evidence() {
    use mag::project_cache::{build, CachePolicy, CacheStatus};
    let root = workspace("exact-unit-cache");
    let roots = [
        crate::mag_checkout::root().join("lib"),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib"),
    ];
    fs::write(
        root.join("main.mag"),
        r#"
import nefor.graph.{}
import nefor.contracts.{}
import core.map.{}
import nefor.artifact.{}
type Arm {text: String}
let start = nefor.graph.identity<Unit>("start")
let result = nefor.graph.output_for("result", start)
let close: fn(nefor.graph.Graph) -> nefor.graph.Graph = |g| => nefor.graph.add_edges(g, [nefor.graph.edge(start, result)])
nefor.artifact.compile(close)
"#,
    )
    .unwrap();
    let compile = |policy| {
        build(
            mag::FileCompileRequest {
                source_dir: &root,
                entry: "main.mag",
                inputs: json!({}),
                module_roots: &roots,
                options: Default::default(),
            },
            1,
            policy,
            None,
        )
        .unwrap()
    };
    let miss = compile(CachePolicy::Use);
    let hit = compile(CachePolicy::Use);
    let bypass = compile(CachePolicy::Bypass);
    assert!(matches!(miss.cache.status, CacheStatus::Miss));
    assert!(matches!(hit.cache.status, CacheStatus::Hit));
    assert!(matches!(bypass.cache.status, CacheStatus::Bypass));
    assert_eq!(miss.bytes, hit.bytes);
    assert_eq!(miss.bytes, bypass.bytes);
    let artifact: Value = serde_json::from_slice(&hit.bytes).unwrap();
    let initial = &artifact["program"]["initial"];
    assert_eq!(initial["messages"], json!([]));
    assert_eq!(initial["result"]["from"]["leaves"], json!([]));
    assert_eq!(
        initial["result"]["from"]["through"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(initial["result"]["from"]["through"][0]["steps"], json!([]));
    assert_eq!(
        initial["result"]["from"]["type"],
        json!({"kind":"primitive","name":"Unit"})
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn core_nefor_api_uses_inferred_evidence_explicit_ids_and_unit_sequences() {
    let artifact = run(
        "core-nefor-api-reshape",
        r#"
import core.map.{}
import core.types.{}
import nefor.actors.{}
import nefor.contracts.{}
import nefor.dynamic.{}
import nefor.graph.{}
import nefor.workflow.{}
import nefor.retry.{}

type Input {value: Int}
type Output {value: String}

let source = nefor.graph.source("source", Input {value: 1})
let int_identity = nefor.graph.identity<Int>("int")
let int_identity_2 = nefor.graph.identity<Int>("int-2")
let string_identity = nefor.graph.identity<String>("string")
let unit_source = nefor.graph.source("unit-source", nil)
let explicit_compose = nefor.workflow.compose("compose", int_identity, int_identity_2)
let operator_compose = nefor.workflow.`>>>`(int_identity, int_identity_2)
let explicit_then = nefor.workflow.then("then", int_identity, unit_source)
let operator_then = nefor.workflow.`*>`(int_identity, unit_source)
let operator_before = nefor.workflow.`<*`(int_identity, unit_source)
let explicit_fanout = nefor.workflow.fanout("fanout", int_identity, int_identity_2)
let operator_fanout = nefor.workflow.`&&&`(int_identity, int_identity_2)
let explicit_parallel = nefor.workflow.parallel("parallel", int_identity, string_identity)
let operator_parallel = nefor.workflow.`***`(int_identity, string_identity)
let explicit_choose = nefor.workflow.choose("choose", int_identity, string_identity)
let operator_choose = nefor.workflow.`+++`(int_identity, string_identity)
let first_source = nefor.graph.source("first", 1)
let second_source = nefor.graph.source("second", 2)
let nonempty_sequence = nefor.workflow.sequence([first_source, second_source])
let repeated_sequence = nefor.workflow.sequence([first_source, second_source])
let reordered_sequence = nefor.workflow.sequence([second_source, first_source])
let collision_sequence_left = nefor.workflow.sequence([nefor.graph.source("a", 1), nefor.graph.source("bsequencec", 2)])
let collision_sequence_right = nefor.workflow.sequence([nefor.graph.source("asequenceb", 1), nefor.graph.source("c", 2)])

let result_input = nefor.graph.identity<core.types.Result<String, Int>>("result-input")
let result_value = nefor.graph.identity<Int>("result-value")
let lifted = nefor.workflow.lift<Int, String, Int>("lifted", result_value)
let mapped = nefor.workflow.result_map(result_input, result_value)
let error_mapper = nefor.workflow.discard<String>("error-mapper")
let mapped_error = nefor.workflow.map_error(result_input, error_mapper)
let bound = nefor.workflow.and_then("bound", result_input, lifted)
let operator_bound = nefor.workflow.`>=>`(result_input, lifted)
let policy = nefor.contracts.ToolApprovalPolicy.ReadOnly
let no_policy = nefor.contracts.ToolApprovalPolicy.Default
let resolve_model: fn(String) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "test", model: model, reasoning_effort: nefor.actors.no_reasoning_effort})
let agent = nefor.actors.agent<String, Input, Output>("agent", resolve_model, nefor.actors.AgentConfig<String> {model: "mock", system: "test", toolset: nefor.contracts.Toolset {policy: policy, tools: ["lookup"]}})
let dynamic_agent = nefor.actors.agent<String, Input, nefor.dynamic.DynamicList<Output>>("dynamic-agent", resolve_model, nefor.actors.AgentConfig<String> {model: "mock", system: "test", toolset: nefor.contracts.Toolset {policy: no_policy, tools: []}})
let retry = nefor.retry.retry_gate<Input>("retry", nefor.retry.RetryGateConfig {max_retries: 2})
let agent_actors: List<nefor.graph.Actor> = agent.actors
let run_tool_actor = first(filter(|candidate| => (=)(candidate.id, "agent.tools"), agent_actors))

artifact {
  source_type_matches: (=)(canonical(type_id(type_evidence(source.output.type))), canonical(type_id(type_evidence(type_tag<Input>())))),
  compose_ids: [explicit_compose.id, operator_compose.id],
  then_ids: [explicit_then.id, operator_then.id, operator_before.id],
  fanout_ids: [explicit_fanout.id, operator_fanout.id],
  parallel_ids: [explicit_parallel.id, operator_parallel.id],
  choose_ids: [explicit_choose.id, operator_choose.id],
  sequence_ids: [nonempty_sequence.id, repeated_sequence.id, reordered_sequence.id, collision_sequence_left.id, collision_sequence_right.id],
  result_ids: [lifted.id, mapped.id, mapped_error.id, bound.id, operator_bound.id],
  map_error_output_matches: (=)(canonical(type_id(type_evidence(mapped_error.output.type))), canonical(type_id(type_evidence(type_tag<core.types.Result<Unit, Int>>())))),
  actor_ids: [agent.id, dynamic_agent.id, retry.id],
  run_tool_params: run_tool_actor.params,
  policy: policy
}
"#,
        json!({}),
    );

    assert_eq!(artifact["source_type_matches"], json!(true));
    assert_eq!(artifact["compose_ids"], json!(["compose", "int"]));
    assert_eq!(artifact["then_ids"], json!(["then", "int", "int"]));
    assert_eq!(artifact["fanout_ids"], json!(["fanout", "int"]));
    assert_eq!(artifact["parallel_ids"], json!(["parallel", "int"]));
    assert_eq!(artifact["choose_ids"], json!(["choose", "int"]));
    assert_eq!(
        artifact["sequence_ids"],
        json!(["first", "first", "second", "a", "asequenceb"])
    );
    assert_eq!(
        artifact["result_ids"],
        json!([
            "lifted",
            "result-input",
            "result-input",
            "bound",
            "result-input"
        ])
    );
    assert_eq!(artifact["map_error_output_matches"], json!(true));
    assert_eq!(
        artifact["actor_ids"],
        json!(["agent", "dynamic-agent", "retry"])
    );
    assert_eq!(
        artifact["policy"],
        json!({"constructor": "ReadOnly", "value": null})
    );
    assert_eq!(
        artifact["run_tool_params"]["value"]["tool_approval_policy"],
        json!({"constructor": "ReadOnly", "value": null})
    );
}

#[test]
fn generic_list_inference_supports_unit_sequence_with_error_union() {
    for (name, nodes) in [
        ("inline", "[runtime, configs]"),
        ("bound", "workers"),
        ("annotated", "([runtime, configs]: List<nefor.graph.Node<Unit, core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>>)"),
    ] {
        let source = format!(r#"
type InvestigationInput {{prompt: String}}

import core.types.{{}}
import nefor.contracts.{{}}
import nefor.graph.{{}}
import nefor.workflow.{{}}
let agent_shaped: fn(String) -> nefor.graph.Node<Unit, core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>> = |id| =>
  nefor.graph.node(id, [], [],
    nefor.graph.port(id, type_tag<Unit>(), "mag.Unit"),
    nefor.graph.port(id, type_tag<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>(), "nefor.graph.Value"))
let runtime = agent_shaped("runtime")
let configs = agent_shaped("configs")
let workers = [runtime, configs]
let task = nefor.graph.source("task", InvestigationInput {{prompt: "Investigate"}})
let work = nefor.workflow.then("task-traces", task, nefor.workflow.sequence({nodes}))
let actual_id = str(type_id(type_evidence(work.output.type)))
let expected_id = str(type_id(type_evidence(type_tag<List<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>>())))
artifact((=)(actual_id, expected_id))
"#);
        let artifact = run(&format!("generic-list-{name}"), &source, json!({}));
        assert_eq!(artifact, json!(true), "{name}");
    }
}

#[test]
fn agent_output_contract_recognizes_only_nefor_dynamic_list_and_preserves_other_outputs() {
    let artifact = run(
        "agent-output-contracts",
        r#"
import core.types.{}
import nefor.actors.{}
import nefor.contracts.{}
import nefor.dynamic.{}
import nefor.graph.{}

type Nested {label: String}
type Record {nested: Nested}
type RecordAlias = Record
type DynamicList<T> {value: T}

let resolve: fn(String) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "test", model: model, reasoning_effort: nefor.actors.no_reasoning_effort})
let config = nefor.actors.AgentConfig<String> {model: "mock", system: "test", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}
let dynamic = nefor.actors.agent<String, Unit, nefor.dynamic.DynamicList<RecordAlias>>("dynamic", resolve, config)
let lookalike = nefor.actors.agent<String, Unit, DynamicList<Record>>("lookalike", resolve, config)
let ordinary = nefor.actors.agent<String, Unit, Record>("ordinary", resolve, config)
let text = nefor.actors.agent<String, Unit, nefor.contracts.TextAnswer>("text", resolve, config)
let actor_for: fn(nefor.graph.Node<Unit, core.types.Result<nefor.contracts.AgentError, nefor.dynamic.DynamicList<RecordAlias>>>, String) -> nefor.graph.Actor = |node, id| => first(filter(|actor| => (=)(actor.id, id), node.actors))
let dynamic_actor = actor_for(dynamic, "dynamic.llm")
let lookalike_actor = first(filter(|actor| => (=)(actor.id, "lookalike.llm"), lookalike.actors))
let ordinary_actor = first(filter(|actor| => (=)(actor.id, "ordinary.llm"), ordinary.actors))
let text_actor = first(filter(|actor| => (=)(actor.id, "text.llm"), text.actors))
artifact {
  dynamic_factory: dynamic_actor.factory,
  dynamic_params: dynamic_actor.params,
  lookalike_factory: lookalike_actor.factory,
  lookalike_params: lookalike_actor.params,
  ordinary_params: ordinary_actor.params,
  text_factory: text_actor.factory
}
"#,
        json!({}),
    );

    assert_eq!(artifact["dynamic_factory"], "nefor.factory.structured-turn");
    assert_eq!(artifact["dynamic_params"]["value"]["dynamic"], true);
    let schema = &artifact["dynamic_params"]["value"]["schema"];
    assert_eq!(schema["root"]["kind"], "list");
    assert_eq!(schema["root"]["item"]["kind"], "named");
    assert_eq!(schema["root"]["item"]["name"], "<program>.Record");
    assert_eq!(
        schema["root"]["item"]["body"]["fields"][0]["schema"]["name"],
        "<program>.Nested"
    );
    assert_eq!(
        artifact["dynamic_params"]["value"]["dynamic_item_descriptor"]["name"],
        "<program>.Record"
    );
    assert_eq!(
        artifact["lookalike_factory"],
        "nefor.factory.structured-turn"
    );
    assert_eq!(artifact["lookalike_params"]["value"]["dynamic"], false);
    assert_eq!(
        artifact["lookalike_params"]["value"]["schema"]["root"]["name"],
        "<program>.DynamicList"
    );
    assert_eq!(artifact["ordinary_params"]["value"]["dynamic"], false);
    assert_eq!(
        artifact["ordinary_params"]["value"]["schema"]["root"]["name"],
        "<program>.Record"
    );
    assert_eq!(artifact["text_factory"], "nefor.factory.model-turn");
}

#[test]
fn traverse_converts_ordinary_node_compositions_into_closed_templates() {
    let artifact = run(
        "traverse-ordinary-compositions",
        r#"
import nefor.actors.{}
import nefor.contracts.{}
import nefor.dynamic.{}
import nefor.graph.{}
import nefor.mag.{}
import nefor.workflow.{}

type Input {value: String}
type Output {value: String}
let resolve: fn(String) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "test", model: model, reasoning_effort: nefor.actors.no_reasoning_effort})
let config = nefor.actors.AgentConfig<String> {model: "mock", system: "test", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}
let identity = nefor.dynamic.traverse("identity-traverse", nefor.graph.identity<Input>("identity"))
let composition = nefor.dynamic.traverse("composition-traverse", nefor.workflow.compose("composition", nefor.graph.identity<Input>("composition-left"), nefor.graph.identity<Input>("composition-right")))
let fanout = nefor.dynamic.traverse("fanout-traverse", nefor.workflow.fanout("fanout", nefor.graph.identity<Input>("fanout-left"), nefor.graph.identity<Input>("fanout-right")))
let sequence = nefor.dynamic.traverse("sequence-traverse", nefor.workflow.sequence([nefor.graph.identity<Input>("sequence-left"), nefor.graph.identity<Input>("sequence-right")]))
let shared = nefor.graph.source("reuse-shared", Input {value: "shared"})
let reuse_left = nefor.workflow.compose("reuse-left", shared, nefor.graph.identity<Input>("reuse-left-value"))
let reuse_right = nefor.workflow.compose("reuse-right", shared, nefor.graph.identity<Input>("reuse-right-value"))
let reuse = nefor.dynamic.traverse("reuse-traverse", nefor.workflow.fanout("reuse-worker", reuse_left, reuse_right))
let agent = nefor.dynamic.traverse("agent-traverse", nefor.actors.agent<String, Input, Output>("agent", resolve, config))
let only_operation<I, O>: fn(nefor.graph.Node<nefor.dynamic.DynamicList<I>, nefor.dynamic.DynamicList<O>>) -> nefor.mag.ProgramOperation = |node| => first(node.operations)
artifact {
  identity: only_operation(identity),
  composition: only_operation(composition),
  fanout: only_operation(fanout),
  sequence: only_operation(sequence),
  reuse: only_operation(reuse),
  agent: only_operation(agent)
}
"#,
        json!({}),
    );

    for name in [
        "identity",
        "composition",
        "fanout",
        "sequence",
        "reuse",
        "agent",
    ] {
        let operation = &artifact[name];
        assert_eq!(operation["id"], format!("{name}-traverse.expand"));
        assert_eq!(operation["on"]["wire"], "nefor.dynamic.Indexed");
        assert!(!operation["template"]["messages"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(operation["template"].get("junctions").is_none());
        assert!(operation["expressions"].as_array().unwrap().len() >= 4);
    }

    let identity = &artifact["identity"]["template"];
    assert_eq!(identity["actors"].as_array().unwrap().len(), 1);
    assert_eq!(identity["actors"][0]["slot"], "traverse.result");
    assert_eq!(identity["messages"][0]["transforms"], json!([]));

    let composition = &artifact["composition"]["template"];
    assert_eq!(composition["actors"].as_array().unwrap().len(), 1);
    assert_eq!(composition["messages"][0]["transforms"], json!([]));

    let fanout = &artifact["fanout"]["template"];
    assert_eq!(fanout["actors"].as_array().unwrap().len(), 1);
    assert_eq!(fanout["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        fanout["messages"][0]["transforms"][0]["constructor"],
        "Assemble"
    );
    assert_eq!(fanout["messages"][0]["transforms"][0]["value"]["slot"], 0);
    assert_eq!(fanout["messages"][1]["transforms"][0]["value"]["slot"], 1);
    assert_eq!(fanout["actor_reference_relocations"], json!([]));

    let sequence = &artifact["sequence"]["template"];
    assert_eq!(sequence["actors"].as_array().unwrap().len(), 1);
    assert_eq!(sequence["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        sequence["messages"][0]["transforms"][0]["value"]["kind"],
        "list"
    );
    assert_eq!(sequence["messages"][0]["transforms"][0]["value"]["slot"], 0);
    assert_eq!(sequence["messages"][1]["transforms"][0]["value"]["slot"], 1);

    let reuse = &artifact["reuse"]["template"];
    let reuse_slots: Vec<&str> = reuse["actors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|actor| actor["slot"].as_str())
        .collect();
    assert_eq!(
        reuse_slots
            .iter()
            .filter(|slot| **slot == "reuse-shared")
            .count(),
        1
    );
    let unique_reuse_slots = reuse_slots
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(reuse_slots.len(), unique_reuse_slots.len());

    let agent = &artifact["agent"]["template"];
    assert_eq!(agent["actors"].as_array().unwrap().len(), 5);
    assert_eq!(agent["actor_reference_relocations"], json!([]));
    let inbox = agent["actors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|actor| actor["slot"] == "agent.inbox")
        .unwrap();
    assert_eq!(inbox["params"]["value"]["one_shot"], true);
}

#[test]
fn traverse_rejects_streaming_boundaries_inside_compound_types() {
    for ty in [
        "nefor.dynamic.DynamicList<String>",
        "List<nefor.dynamic.DynamicList<String>>",
        "Set<nefor.dynamic.DynamicList<String>>",
        "Map<String, nefor.dynamic.DynamicList<String>>",
        "(String, nefor.dynamic.DynamicList<String>)",
        "Wrapped",
        "Choice",
        "Distinct",
    ] {
        let error = run_error(
            "traverse-nested-streaming",
            &format!(
                r#"
import nefor.dynamic.{{}}
import nefor.graph.{{}}
type Wrapped {{values: nefor.dynamic.DynamicList<String>}}
type Choice = Value(Wrapped) | Empty
newtype Distinct = Wrapped
artifact(nefor.dynamic.traverse("bad", nefor.graph.identity<{ty}>("worker")))
"#
            ),
        );
        assert!(
            error.contains("a worker cannot take or give a stream"),
            "{ty}: {error}"
        );
    }
}

#[test]
fn authored_timeouts_normalize_at_both_node_boundaries() {
    for (index, (variant, payload, expected)) in [
        (
            "Unlimited",
            "",
            json!({"present": false, "milliseconds": 0}),
        ),
        (
            "Milliseconds",
            "1",
            json!({"present": true, "milliseconds": 1}),
        ),
        (
            "Seconds",
            "2",
            json!({"present": true, "milliseconds": 2000}),
        ),
        (
            "Minutes",
            "3",
            json!({"present": true, "milliseconds": 180000}),
        ),
        (
            "Milliseconds",
            "9223372036854775807",
            json!({"present": true, "milliseconds": i64::MAX}),
        ),
        (
            "Seconds",
            "9223372036854775",
            json!({"present": true, "milliseconds": 9223372036854775000_i64}),
        ),
        (
            "Minutes",
            "153722867280912",
            json!({"present": true, "milliseconds": 9223372036854720000_i64}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let construction = if payload.is_empty() {
            variant.to_owned()
        } else {
            format!("{variant}({payload})")
        };
        let result = run(
            &format!("timeout-{index}"),
            &format!(
                r#"
import nefor
let duration = Timeout.{construction}
let process = exec("process", ProcessExecParams {{argv: ["true"], cwd: ".", timeout: duration}})
let shell = script("shell", ShellScriptParams {{script: "true", cwd: ".", timeout: duration}})
artifact([first(process.actors).params, first(shell.actors).params])
"#
            ),
            json!({}),
        );
        for params in result.as_array().unwrap() {
            assert_eq!(params["value"]["timeout"], expected, "{variant}({payload})");
        }
    }
}

#[test]
fn authored_timeouts_reject_nonpositive_overflowing_and_wrong_payloads() {
    for (variant, payload, diagnostic) in [
        ("Milliseconds", "0", "strictly positive"),
        ("Milliseconds", "-1", "strictly positive"),
        ("Seconds", "0", "strictly positive"),
        ("Seconds", "-1", "strictly positive"),
        ("Minutes", "0", "strictly positive"),
        ("Minutes", "-1", "strictly positive"),
        ("Seconds", "9223372036854776", "int_mul overflow"),
        ("Minutes", "153722867280913", "int_mul overflow"),
        ("Milliseconds", "1.5", "Int"),
        ("Seconds", "\"2\"", "Int"),
        ("Unlimited", "1", "has no payload"),
    ] {
        for (module, function, params) in [
            (
                "process",
                "exec",
                "ProcessExecParams {argv: [\"true\"], cwd: \".\", timeout: duration}",
            ),
            (
                "shell",
                "script",
                "ShellScriptParams {script: \"true\", cwd: \".\", timeout: duration}",
            ),
        ] {
            let error = run_error(
                &format!("invalid-timeout-{module}-{variant}-{}", payload.len()),
                &format!(
                    r#"
import nefor
let duration = Timeout.{variant}({payload})
artifact({function}("operation", {params}))
"#
                ),
            );
            assert!(error.contains(diagnostic), "{variant}({payload}): {error}");
        }
    }
}

#[test]
fn file_input_timeout_values_cannot_bypass_node_normalization() {
    let root = workspace("timeout-file-input");
    let mag_lib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
    fs::write(root.join("main.mag"), r#"
import nefor.contracts.{}
import nefor.shell.{}
let duration = nefor.contracts.Timeout.Seconds((get(read_json("duration.json"), "seconds"): Int))
artifact(nefor.shell.script("script", nefor.shell.ShellScriptParams {script: "true", cwd: ".", timeout: duration}))
"#).unwrap();
    for (seconds, expected_error) in [
        (1_i64, None),
        (0, Some("strictly positive")),
        (-1, Some("strictly positive")),
        (9223372036854776, Some("int_mul overflow")),
    ] {
        fs::write(
            root.join("duration.json"),
            json!({"seconds": seconds}).to_string(),
        )
        .unwrap();
        let result = mag::compile_file(
            mag::FileCompileRequest {
                source_dir: &root,
                entry: "main.mag",
                inputs: json!({}),
                module_roots: &[
                    crate::mag_checkout::root().join("lib"),
                    root.clone(),
                    mag_lib.clone(),
                ],
                options: mag::CompilerOptions::default(),
            },
            None,
        );
        if let Some(expected) = expected_error {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        } else {
            let node = result.unwrap();
            assert_eq!(
                node["actors"][0]["params"]["value"]["timeout"],
                json!({"present": true, "milliseconds": 1000})
            );
        }
    }
}

#[test]
fn a_worker_whose_toolset_starts_workflows_gets_their_results() {
    let graph = run(
        "worker-workflow-results",
        r#"
import nefor.{AgentConfig, AuthoredModel, TextAnswer, Toolset, ToolApprovalPolicy, agent, model_profile}
let resolve: fn(Unit) -> AuthoredModel = |value| => AuthoredModel.ModelProfile(model_profile("test"))
let starter = agent<Unit, String, TextAnswer>("starter", resolve, AgentConfig<Unit> {
  model: nil, system: "", toolset: Toolset {tools: ["start-child"], policy: ToolApprovalPolicy.ReadOnly},
})
let other = agent<Unit, String, TextAnswer>("other", resolve, AgentConfig<Unit> {
  model: nil, system: "", toolset: Toolset {tools: ["mag-apply"], policy: ToolApprovalPolicy.ReadOnly},
})
artifact {starter: starter, other: other}
"#,
        json!({}),
    );
    let wire = "nefor.turn.WorkflowResult";
    for (name, tool, expected) in [("starter", "start-child", 1), ("other", "mag-apply", 0)] {
        let executor = graph[name]["actors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|actor| actor["factory"] == "nefor.factory.run-tool")
            .expect("the toolset still has an ordinary executor");
        let params = &executor["params"]["value"];
        assert_eq!(params["tools"], json!([tool]));
        assert_eq!(
            params.get("workflow_start_tool").and_then(Value::as_str),
            (expected != 0).then_some(tool)
        );
        let feedback: Vec<_> = graph[name]["routes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|route| route["from"]["wire"] == wire)
            .collect();
        assert_eq!(feedback.len(), expected, "{name}");
        for route in feedback {
            assert_eq!(
                route["from"]["endpoint"]["value"]["id"],
                format!("{name}.tools.workflow_results")
            );
            assert_eq!(
                route["to"]["endpoint"]["value"]["id"],
                format!("{name}.inbox")
            );
            assert_eq!(route["to"]["wire"], "nefor.nudges.Input");
        }
    }
}

#[test]
fn authored_tool_policies_lower_without_changing_agent_configuration() {
    let result = run("policy-alternatives", r#"
import nefor
import core.map.{}
let resolver: fn(String) -> AuthoredModel = |model| => AuthoredModel.ResolvedModel(ResolvedModel {compaction_policy: disabled_compaction, provider: "test", model: model, reasoning_effort: no_reasoning_effort})
let policies = [ToolApprovalPolicy.ReadOnly, ToolApprovalPolicy.Default]
let config: fn(ToolApprovalPolicy) -> AgentConfig<String> = |policy| => AgentConfig<String> {model: "test", system: "", toolset: Toolset {policy: policy, tools: ["lookup"]}}
let configs = map(config, policies)
let nodes = map(|settings| => agent<String, String, TextAnswer>("worker", resolver, settings), configs)
artifact {configs: configs, actors: map(|node| => node.actors, nodes)}
"#.replace("import core.map.{}", "import core.map.{}\nimport core.types.{}\nimport nefor.graph.{}").as_str(), json!({}));
    // The policy is one value from authoring to the actor that makes the
    // agent's tool calls: nothing normalizes or reinterprets it on the way.
    // Only an agent with tools has that run-tool actor.
    for (index, name) in ["ReadOnly", "Default"].into_iter().enumerate() {
        let policy = json!({"constructor": name, "value": null});
        assert_eq!(result["configs"][index]["toolset"]["policy"], policy);
        let run_tool = result["actors"][index]
            .as_array()
            .unwrap()
            .iter()
            .find(|actor| actor["factory"] == "nefor.factory.run-tool")
            .unwrap();
        assert_eq!(run_tool["params"]["value"]["tool_approval_policy"], policy);
    }
}

#[test]
fn nefor_facade_exports_exact_authoring_allowlist() {
    let source = fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib/nefor.mag"),
    )
    .unwrap();
    let actual: std::collections::BTreeSet<_> = source
        .lines()
        .filter_map(|line| {
            let declaration = line
                .strip_prefix("let ")
                .or_else(|| line.strip_prefix("type "))?;
            let name = if let Some(operator) = declaration.strip_prefix('`') {
                operator.split('`').next().unwrap()
            } else {
                declaration.split([' ', '<']).next().unwrap()
            };
            Some(name.to_owned())
        })
        .collect();
    let expected: std::collections::BTreeSet<_> = "Graph output add_edges compile_topology Node NodeType NamedNode PortSpec InputPort OutputPort port node_type node subgraph whole_input whole_output wire_output input_alternative input_port output_port edge edge_into source identity compile_graph Into AgentConfig agent llm ModelPorts Round Cancelled GenerationSelection options NudgeRelease NudgeTiming PersonNudge nudges nudges_until_completion edge_case round_edge prompt_projection AuthoredModel ResolvedModel CompactionPolicy CompactionThresholds disabled_compaction ModelProfile model_profile OptionalReasoningEffort reasoning_effort no_reasoning_effort read_only_tools general_tools ToolApprovalPolicy Toolset ToolCall ToolCalls ToolHandle tool_call tools ProviderInput TextAnswer ProviderError AgentErrorReason AgentError RetryGateConfig retry_gate RetryDecision node_named rename compose >>> discard then *> keep_left before <* fanout &&& parallel *** choose +++ sequence lift and_then >=> result_map_named result_map map_error_named map_error DynamicList traverse context Timeout ProcessExecParams exec ShellScriptParams script ProcessExited ProcessSignaled ProcessTermination ProcessResult cwd CreateSpec OpenSpec Worktree WorktreeError create open join".split_whitespace().map(str::to_owned).collect();
    assert_eq!(actual, expected);
    for name in [
        "Task",
        "Text",
        "ToolResult",
        "Approved",
        "ApprovalDecision",
        "SettledToolResult",
        "ToolsParams",
        "batch_node",
        "RuntimeTimeout",
        "ToolApprovalRuntimeRules",
        "OptionalIdentifier",
        "ProcessFailure",
        "timeout_ms",
        "no_timeout",
        "tool_approval_policy",
        "no_tool_approval_policy",
        "policy_named",
        "is_unknown_key",
        "is_policy_key",
        "is_tools_key",
        "pack_adt",
        "capture_ref",
        "manifest",
        "compile",
        "adapter_factory",
    ] {
        let error = run_error(
            &format!("facade-hidden-{name}"),
            &format!("import nefor.{{{name}}}\nartifact(nil)"),
        );
        assert!(error.contains(name), "{name}: {error}");
    }
}

#[test]
fn nefor_facade_imports_specialize_and_construct() {
    let lib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
    let facade = fs::read_to_string(lib.join("nefor.mag")).unwrap();
    let mut source =
        String::from("import nefor.graph.{}\nimport nefor.contracts.{}\nimport nefor.wire.{}\n");
    // Exercise every exported alias as an imported value or concrete type.
    // Calls below additionally check generic forwarding and constructor access.
    for (index, line) in facade.lines().enumerate() {
        if let Some(declaration) = line.strip_prefix("type ") {
            let name = declaration.split(" = ").next().unwrap();
            source.push_str(&format!(
                "import nefor.{{{}}}\n",
                name.split('<').next().unwrap()
            ));
            let concrete = if let Some((name, parameters)) = name.split_once('<') {
                format!(
                    "{name}<{}>",
                    vec!["Int"; parameters.split(',').count()].join(", ")
                )
            } else {
                name.to_owned()
            };
            source.push_str(&format!(
                "let witness_{index}: fn({concrete}) -> {concrete} = |value| => value\n"
            ));
        } else if let Some(declaration) = line.strip_prefix("let ") {
            let (name, _) = declaration.split_once(" = ").unwrap();
            source.push_str(&format!("import nefor.{{{name}}}\n"));
            source.push_str(&format!("let export_{index} = {name}\n"));
        }
    }
    source.push_str(r#"
let timeout = Timeout.Seconds(1)
let policy = ToolApprovalPolicy.Default
let retry = RetryDecision<Int>.Continue(1)
let process = exec("process", ProcessExecParams {argv: ["true"], cwd: ".", timeout: timeout})
let shell = script("shell", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Unlimited})
let value = source("value", 1)
let next = identity<Int>("next")
let composed = value >>> next
let lifted = lift<Unit, String, Int>("lifted", composed)
let mapped = result_map(lifted, identity<Int>("mapped"))
let direct = nefor.graph.identity<Int>("direct")
artifact(policy)
"#);
    assert_eq!(
        run("facade-import-smoke", &source, json!({})),
        json!({"constructor": "Default", "value": null})
    );
}

#[test]
fn every_fixed_operator_and_nonempty_sequence_add_no_runtime_or_logical_entity() {
    let artifact = run(
        "all-anonymous-fixed-combinators",
        r#"
import core.types.{}
import nefor.graph.{}
import nefor.workflow.{}

let composed = nefor.workflow.`>>>`(nefor.graph.source("compose-source", 7), nefor.graph.identity<Int>("compose-right"))
let parallel = nefor.workflow.`>>>`(
  nefor.graph.source("parallel-source", (7, "x")),
  nefor.workflow.`***`(nefor.graph.identity<Int>("parallel-left"), nefor.graph.identity<String>("parallel-right")),
)
let then = nefor.workflow.`*>`(nefor.graph.source("then-source", 7), nefor.graph.identity<Unit>("then-right"))
let before = nefor.workflow.`<*`(nefor.graph.source("before-source", 7), nefor.graph.identity<Unit>("before-right"))
let chosen = nefor.workflow.`>>>`(
  nefor.graph.source("choice-source", core.types.Either<Int, String>.Left(7)),
  nefor.workflow.`+++`(nefor.graph.identity<Int>("choice-left"), nefor.graph.identity<String>("choice-right")),
)
let sequenced = nefor.workflow.`>>>`(
  nefor.graph.source("sequence-source", 7),
  nefor.workflow.sequence([nefor.graph.identity<Int>("sequence-first"), nefor.graph.identity<Int>("sequence-second")]),
)
artifact {compose: composed, parallel: parallel, then: then, before: before, choice: chosen, sequence: sequenced}
"#,
        json!({}),
    );

    for (name, source) in [
        ("compose", "compose-source"),
        ("parallel", "parallel-source"),
        ("then", "then-source"),
        ("before", "before-source"),
        ("choice", "choice-source"),
        ("sequence", "sequence-source"),
    ] {
        let node = &artifact[name];
        assert!(node.get("junctions").is_none(), "{name}: {node:#?}");
        assert_eq!(node["actors"].as_array().unwrap().len(), 1, "{name}");
        assert_eq!(node["actors"][0]["id"], source, "{name}");
        assert_eq!(node["nodes"].as_array().unwrap().len(), 1, "{name}");
        assert_eq!(node["nodes"][0]["path"], json!([source]), "{name}");
        assert_eq!(node["nodes"][0]["members"], json!([source]), "{name}");
        assert!(
            serde_json::to_string(node)
                .unwrap()
                .find("nefor.node.composite")
                .is_none(),
            "{name}"
        );
    }

    assert_eq!(
        artifact["compose"]["output"]["boundary"]["type"]["name"],
        "Int"
    );
    assert_eq!(
        artifact["parallel"]["output"]["boundary"]["type"]["kind"],
        "product"
    );
    assert_eq!(
        artifact["then"]["output"]["boundary"]["type"]["name"],
        "Unit"
    );
    assert_eq!(
        artifact["before"]["output"]["boundary"]["type"]["name"],
        "Int"
    );
    assert_eq!(
        artifact["choice"]["output"]["boundary"]["type"]["kind"],
        "adt"
    );
    assert_eq!(
        artifact["sequence"]["output"]["boundary"]["type"]["kind"],
        "list"
    );
}

#[test]
fn compile_graph_emits_a_direct_transformed_result_without_synthetic_entities() {
    let artifact = run(
        "direct-transformed-result",
        r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.workflow.{}

let shared = nefor.graph.source("shared", 7)
let terminal = nefor.workflow.node_named("terminal", nefor.workflow.compose(
  "anonymous-container",
  shared,
  nefor.workflow.`&&&`(nefor.graph.identity<Int>("left"), nefor.graph.identity<Int>("right")),
))
nefor.artifact.compile_graph(terminal)
"#,
        json!({}),
    );

    let initial = &artifact["program"]["initial"];
    assert!(initial.get("junctions").is_none());
    assert_eq!(initial["actors"].as_array().unwrap().len(), 1);
    assert_eq!(initial["actors"][0]["id"], "shared");
    assert_eq!(initial["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(initial["nodes"][0]["path"], json!(["terminal"]));
    assert_eq!(initial["nodes"][0]["members"], json!([]));
    assert_eq!(initial["nodes"][1]["path"], json!(["terminal", "shared"]));
    assert!(serde_json::to_string(initial)
        .unwrap()
        .find("nefor.node.composite")
        .is_none());

    let result = &initial["result"]["from"];
    assert_eq!(result["leaves"].as_array().unwrap().len(), 2);
    assert_eq!(result["leaves"][0]["port"], result["leaves"][1]["port"]);
    assert_eq!(result["leaves"][0]["steps"][0]["constructor"], "Assemble");
    assert_eq!(result["leaves"][0]["steps"][0]["value"]["slot"], 0);
    assert_eq!(result["leaves"][1]["steps"][0]["value"]["slot"], 1);
    assert_eq!(result["through"], json!([]));
}

#[test]
fn traverse_templates_embed_anonymous_transform_metadata_without_junctions() {
    let artifact = run(
        "transformed-traverse-template",
        r#"
import nefor.dynamic.{}
import nefor.graph.{}
import nefor.workflow.{}

type Input {value: String}
let fanout = nefor.dynamic.traverse("fanout", nefor.workflow.fanout("worker", nefor.graph.identity<Input>("left"), nefor.graph.identity<Input>("right")))
let sequence = nefor.dynamic.traverse("sequence", nefor.workflow.sequence([nefor.graph.identity<Input>("first"), nefor.graph.identity<Input>("second")]))
artifact {
  fanout: first(fanout.operations).template,
  sequence: first(sequence.operations).template,
}
"#,
        json!({}),
    );

    for name in ["fanout", "sequence"] {
        let template = &artifact[name];
        assert!(template.get("junctions").is_none());
        assert_eq!(template["actors"].as_array().unwrap().len(), 1);
        assert_eq!(template["actors"][0]["slot"], "traverse.result");
        assert_eq!(template["messages"].as_array().unwrap().len(), 2);
        assert_eq!(
            template["messages"][0]["transforms"][0]["constructor"],
            "Assemble"
        );
        assert_eq!(template["messages"][0]["transforms"][0]["value"]["slot"], 0);
        assert_eq!(template["messages"][1]["transforms"][0]["value"]["slot"], 1);
        assert!(template["routes"].as_array().unwrap().iter().all(|route| {
            matches!(
                route["from"]["endpoint"]["constructor"].as_str(),
                Some("LocalActorRef")
            ) && matches!(
                route["to"]["endpoint"]["constructor"].as_str(),
                Some("LocalActorRef") | Some("ExistingActorRef")
            )
        }));
    }
}

#[test]
fn facade_type_and_open_contracts_import_are_one_binding() {
    let artifact = run(
        "facade-and-contracts-type",
        r#"
import nefor.{Timeout}
import nefor.contracts
let bounded: Timeout = Timeout.Seconds(3)
artifact([bounded, Timeout.Unlimited])
"#,
        json!({}),
    );
    assert_eq!(
        artifact,
        json!([
            {"constructor": "Seconds", "value": 3},
            {"constructor": "Unlimited", "value": null}
        ])
    );
}

#[test]
fn compaction_policy_propagates_to_ordinary_structured_and_dynamic_agents() {
    let value = run(
        "compaction-authoring",
        r#"
import nefor
import nefor.graph.{}
import core.types.{}
type Answer {answer: String}
let thresholds = CompactionThresholds {soft_percent: 60.0, step_percent: 10.0, hard_percent: 90.0}
let policy = CompactionPolicy.Thresholds(thresholds)
let resolve: fn(String) -> AuthoredModel = |model| => AuthoredModel.ResolvedModel(ResolvedModel {provider: "p", model: model, reasoning_effort: no_reasoning_effort, compaction_policy: policy})
let config = AgentConfig<String> {model: "m", system: "", toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["lookup"]}}
let ordinary = agent<String, String, TextAnswer>("ordinary", resolve, config)
let structured = agent<String, String, Answer>("structured", resolve, config)
let dynamic = agent<String, String, DynamicList<Answer>>("dynamic", resolve, config)
let relocated = traverse("relocated", ordinary)
artifact {ordinary: ordinary, structured: structured, dynamic: dynamic, relocated: relocated}
"#,
        json!({}),
    );
    let policy = json!({"constructor":"Thresholds","value":{"soft_percent":60.0,"step_percent":10.0,"hard_percent":90.0}});
    for key in ["ordinary", "structured", "dynamic"] {
        let actors = value[key]["actors"].as_array().unwrap();
        let model = actors
            .iter()
            .find(|actor| actor["id"] == format!("{key}.llm"))
            .unwrap();
        assert_eq!(model["params"]["value"]["compaction_policy"], policy);
        let tools = actors
            .iter()
            .find(|actor| actor["id"] == format!("{key}.tools"))
            .unwrap();
        assert!(tools["params"]["value"].get("compaction_policy").is_none());
    }
    fn policies(value: &serde_json::Value, found: &mut Vec<serde_json::Value>) {
        match value {
            serde_json::Value::Object(fields) => {
                if let Some(policy) = fields.get("compaction_policy") {
                    found.push(policy.clone());
                }
                for value in fields.values() {
                    policies(value, found);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    policies(value, found);
                }
            }
            _ => {}
        }
    }
    let mut relocated_policies = Vec::new();
    policies(&value["relocated"], &mut relocated_policies);
    assert!(!relocated_policies.is_empty());
    assert!(relocated_policies.iter().all(|actual| actual == &policy));
}

#[test]
fn profile_models_lower_disabled_placeholders_with_canonical_policy_identity() {
    let value = run(
        "compaction-profile-placeholders",
        r#"
import nefor
import nefor.actors.{}
import nefor.contracts.{}
import core.types.{}
type Answer {answer: String}
let resolve: fn(String) -> AuthoredModel = |name| => AuthoredModel.ModelProfile(model_profile(name))
let config = AgentConfig<String> {model: "current", system: "", toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}}
let ordinary = agent<String, Unit, TextAnswer>("ordinary", resolve, config)
let structured = agent<String, Unit, Answer>("structured", resolve, config)
let dynamic = agent<String, Unit, DynamicList<Answer>>("dynamic", resolve, config)
let aliases: nefor.contracts.CompactionPolicy = CompactionPolicy.Thresholds(nefor.actors.CompactionThresholds {soft_percent: 60.0, step_percent: 10.0, hard_percent: 90.0})
artifact {ordinary: ordinary, structured: structured, dynamic: dynamic, aliases: aliases}
"#,
        json!({}),
    );
    for key in ["ordinary", "structured", "dynamic"] {
        let actors = value[key]["actors"].as_array().unwrap();
        let actor = actors
            .iter()
            .find(|actor| actor["id"] == format!("{key}.llm"))
            .unwrap();
        let params = &actor["params"]["value"];
        assert_eq!(
            params["compaction_policy"],
            json!({"constructor":"Disabled","value":null})
        );
        assert_eq!(
            params["model_profile"],
            json!({"present":true,"value":"current"})
        );
        assert_eq!(params["provider"], "");
        assert_eq!(params["model"], "");
    }
}

/// A toolset is its tools together with its approval policy, and the manifest
/// states both, and once which tool starts workflows. A toolset without a
/// policy, with an unknown policy, without tools, or with any other key does
/// not load, and neither does a manifest that leaves that tool out.
#[test]
fn toolsets_carry_their_policy_and_a_malformed_manifest_does_not_load() {
    let source = r#"
import nefor.{general_tools, read_only_tools}
artifact {read_only: read_only_tools, general: general_tools}
"#;
    let loaded = run("toolsets-typed", source, json!({}));
    assert_eq!(
        loaded["read_only"],
        json!({"policy": {"constructor": "ReadOnly", "value": null}, "tools": ["read_file"]})
    );
    assert_eq!(
        loaded["general"]["policy"],
        json!({"constructor": "Default", "value": null})
    );

    let starts = r#""starts_workflows":null,"#;
    for (name, starts, read_only, expected) in [
        (
            "no-workflow-tool",
            "",
            r#"{"policy":"ReadOnly","tools":[]}"#,
            "nefor/toolsets.json does not state 'starts_workflows'",
        ),
        (
            "no-policy",
            starts,
            r#"{"tools":["read_file"]}"#,
            "toolset 'read_only' needs a 'policy' of ReadOnly or Default, not null",
        ),
        (
            "unknown-policy",
            starts,
            r#"{"policy":"Yolo","tools":[]}"#,
            r#"toolset 'read_only' needs a 'policy' of ReadOnly or Default, not \"Yolo\""#,
        ),
        (
            "no-tools",
            starts,
            r#"{"policy":"ReadOnly"}"#,
            "toolset 'read_only' does not list its 'tools'",
        ),
        (
            "unknown-key",
            starts,
            r#"{"policy":"ReadOnly","tools":[],"gate":"auto"}"#,
            "toolset 'read_only' has unknown key 'gate'; a toolset has exactly 'policy' and 'tools'",
        ),
        ("bare-list", starts, r#"["read_file"]"#, "get expects a JSON object"),
    ] {
        let root = workspace(&format!("toolsets-{name}"));
        fs::create_dir_all(root.join("nefor")).unwrap();
        fs::write(
            root.join("nefor/toolsets.json"),
            format!(
                r#"{{{starts}"read_only":{read_only},"general":{{"policy":"Default","tools":[]}}}}"#
            ),
        )
        .unwrap();
        fs::write(root.join("main.mag"), source).unwrap();
        let mag_lib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
        let error = mag::compile_file(
            mag::FileCompileRequest {
                source_dir: &root,
                entry: "main.mag",
                inputs: json!({}),
                module_roots: &[crate::mag_checkout::root().join("lib"), root.clone(), mag_lib],
                options: mag::CompilerOptions::default(),
            },
            None,
        )
        .expect_err(name)
        .to_string();
        assert!(error.contains(expected), "{name}: {error}");
    }
}

#[test]
fn fallible_nodes_compose_with_kleisli_semantics() {
    let root = workspace("node-kleisli-composition");
    let mag_lib = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
    fs::write(
        root.join("main.mag"),
        r#"
          import core.types.{}
import nefor.graph.{}
import nefor.workflow.{}
type Success {value: Int}
type Failure {message: String}
let fallible = nefor.graph.identity<core.types.Result<Failure, Success>>("fallible")
let continuation = nefor.workflow.lift<Success, Failure, Success>("continuation-result", nefor.graph.identity<Success>("continuation"))
let composed = nefor.workflow.`>=>`(fallible, continuation)
artifact(composed)
        "#,
    )
    .unwrap();

    let program = mag::compile_file(
        mag::FileCompileRequest {
            source_dir: &root,
            entry: "main.mag",
            inputs: json!({}),
            module_roots: &[crate::mag_checkout::root().join("lib"), mag_lib],
            options: mag::CompilerOptions::default(),
        },
        None,
    )
    .unwrap();

    assert_eq!(program["id"], "fallible");
    assert_eq!(program["actors"], json!([]));
    assert!(program.get("junctions").is_none());
    assert_eq!(
        program["nodes"],
        json!([{"path": ["continuation-result"], "members": []}])
    );
    let flows = program["output"]["boundary"]["through"].as_array().unwrap();
    assert_eq!(flows.len(), 2);
    for flow in flows {
        assert_eq!(flow["steps"][0]["constructor"], "Unpack");
        assert_eq!(flow["steps"][1]["constructor"], "Pack");
    }
}
