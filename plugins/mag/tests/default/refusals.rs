//! Programs that cannot run are refused before anything of them does.

use serde_json::{json, Value};

use crate::graph::*;
use crate::graphs::mag;
use crate::program::{compile, example_nodes, Mag};

/// `agent` feeds `next` with a string.
fn good() -> Value {
    let agent = worker("agent");
    let next = worker("next");
    program(
        &[agent.clone(), next.clone()],
        &[route(&agent["outputs"][1], &next["input"], json!([]))],
        &[message(&agent["input"], json!("go"))],
    )
}

fn refused(mag: &Mag, program: &Value, reason: &str) {
    let refusal = mag.execute("test", "run", program, json!({}));
    let error = refusal.expect_err(reason);
    assert!(error.contains(reason), "{reason}: {error}");
    let events = mag.take_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["kind"], "mag.error");
    assert_eq!(events[0]["in_reply_to"], "run");
}

#[test]
fn a_graph_that_does_not_fit_together_is_refused() {
    let mag = mag();
    let case = |change: &dyn Fn(&mut Value), reason: &str| {
        let mut program = good();
        change(&mut program["program"]["initial"]);
        refused(&mag, &program, reason);
    };
    let agent = worker("agent");
    let next = worker("next");
    let nobody = worker("nobody");
    let route = |from: &Value, to: &Value, steps: Value| json!([route(from, to, steps)]);
    let (out, input) = (&agent["outputs"][1], &next["input"]);

    case(
        &|it| it["routes"] = route(&nobody["outputs"][1], input, json!([])),
        "nobody",
    );
    case(
        &|it| it["routes"] = route(out, &nobody["input"], json!([])),
        "nobody",
    );
    case(
        &|it| it["routes"] = route(input, input, json!([])),
        "declared actor output",
    );
    case(
        &|it| it["routes"] = route(out, out, json!([])),
        "declared actor input",
    );
    let other_type = port("next", IN, &int());
    case(
        &|it| it["routes"] = route(out, &other_type, json!([])),
        "declared actor input",
    );
    let to_int = |it: &mut Value| {
        it["actors"][1] = actor("next", "worker", &int(), &[(OUT, string())]);
        it["types"][type_id(&int())] = int();
    };
    case(
        &|it| {
            to_int(it);
            it["routes"] = route(out, &other_type, json!([]));
        },
        "incompatible",
    );
    case(
        &|it| it["routes"] = route(out, input, json!([step("Unit", int())])),
        "cannot take a value",
    );
    case(
        &|it| it["routes"] = route(out, input, json!([step("Bogus", json!({}))])),
        "Bogus",
    );
    let wrong_pack = json!([alternative("Pack", "Up", &string())]);
    case(
        &|it| it["routes"] = route(out, input, wrong_pack.clone()),
        "unknown constructor",
    );

    case(
        &|it| it["messages"] = json!([message(&nobody["input"], json!("x"))]),
        "nobody",
    );
    let typed = message_through(input, &int(), json!([]), json!(7));
    case(
        &|it| {
            it["types"][type_id(&int())] = int();
            it["messages"] = json!([typed]);
        },
        "incompatible",
    );

    case(
        &|it| it["result"] = result(&string(), &[(input, json!([]))]),
        "declared actor output",
    );
    case(
        &|it| {
            it["types"][type_id(&int())] = int();
            it["result"] = result(&int(), &[(out, json!([]))]);
        },
        "incompatible",
    );

    case(&|it| it["actors"][1] = agent.clone(), "agent");
    case(
        &|it| it["actors"][1]["input"] = agent["input"].clone(),
        "must belong to",
    );
    case(
        &|it| it["actors"][0]["factory"] = json!("nefor.factory.nobody"),
        "unknown factory",
    );
    case(
        &|it| it["actors"][0]["type_arguments"] = json!([string()]),
        "type argument",
    );
    case(
        &|it| {
            it["messages"] = json!([]);
            it["actors"][0]["input"] = port("agent", "work.Elsewhere", &string());
        },
        "work.Elsewhere",
    );
}

#[test]
fn every_actor_has_one_place_in_the_workflow() {
    let mag = mag();
    let node = |path: Value, members: &Value| json!({"path": path, "members": members});
    let case = |nodes: Value, reason: &str| {
        let mut program = good();
        program["program"]["initial"]["nodes"] = nodes;
        refused(&mag, &program, reason);
    };
    let agent = node(json!(["agent"]), &json!(["agent"]));
    case(json!([agent]), "\"next\" has no logical node");
    let both = json!(["agent", "next"]);
    case(json!([node(json!([]), &both)]), "path");
    case(json!([node(json!(["all", ""]), &both)]), "path");
    case(
        json!([agent, node(json!(["agent"]), &json!(["next"]))]),
        "duplicate logical node path",
    );
    case(json!([node(json!(["a"]), &both), agent]), "\"agent\"");
    case(
        json!([
            node(json!(["a"]), &both),
            node(json!(["b"]), &json!(["nobody"]))
        ]),
        "\"nobody\"",
    );
    case(
        json!([node(json!(["parent", "all"]), &both)]),
        "parent is missing",
    );
    let mut nested = good();
    nested["program"]["initial"]["nodes"] = json!([
        node(json!(["parent", "all"]), &both),
        node(json!(["parent"]), &json!([]))
    ]);
    mag.start("run", &nested);
}

/// A type goes by its id, so another type under the same one would pass for it.
#[test]
fn a_type_with_the_id_of_another_is_refused() {
    let mag = mag();
    let text = good().to_string();
    let forged = text.replace(&type_id(&string()), &type_id(&int()));
    refused(&mag, &serde_json::from_str(&forged).unwrap(), "type");
}

#[test]
fn an_actor_has_the_ports_its_node_type_gives_it() {
    let shell = |name: &str| {
        example_nodes()
            .into_iter()
            .find(|node| node["name"] == name)
            .unwrap()
    };
    let mut generic = workers().remove(0);
    let variable = json!({"kind": "variable", "name": "T"});
    let list = |item: &Value| json!({"kind": "list", "item": item});
    generic["name"] = json!("generic");
    generic["outputs"] = json!([OUT, MID]);
    generic["type_variables"] = json!(["T"]);
    generic["semantic"] = json!({
        "input": variable, "output": list(&variable),
        "inputs": [{"wire": IN, "type": variable}],
        "outputs": [{"wire": OUT, "type": list(&variable)}, {"wire": MID, "type": string(), "required": false}],
    });
    let mag = Mag::with(&[generic, shell("shell-script")], &[]);
    let agent = |argument: &Value, input: &Value, outputs: &[(&str, Value)]| {
        let mut agent = actor("agent", "generic", input, outputs);
        agent["type_arguments"] = json!([argument]);
        program(&[agent], &[], &[])
    };
    let pair = product(&[int(), string()]);
    for (run, argument) in [("of strings", string()), ("of products", pair.clone())] {
        mag.start(run, &agent(&argument, &argument, &[(OUT, list(&argument))]));
    }
    mag.start(
        "with both",
        &agent(&int(), &int(), &[(OUT, list(&int())), (MID, string())]),
    );
    mag.take_events();
    refused(
        &mag,
        &agent(&string(), &int(), &[(OUT, list(&string()))]),
        "semantic input",
    );
    refused(
        &mag,
        &agent(&string(), &string(), &[(OUT, list(&int()))]),
        "semantic output",
    );
    refused(
        &mag,
        &agent(
            &string(),
            &string(),
            &[(OUT, list(&string())), (MID, int())],
        ),
        "semantic output",
    );
    refused(
        &mag,
        &agent(&string(), &string(), &[(MID, string())]),
        "is missing",
    );
    let mut bare = agent(&string(), &string(), &[(OUT, list(&string()))]);
    bare["program"]["initial"]["actors"][0]["type_arguments"] = json!([]);
    refused(&mag, &bare, "type argument");
}

/// A workflow is refused whole, before its first node runs.
#[test]
fn a_workflow_with_a_node_type_nobody_declares_is_refused() {
    let source = r#"import nefor.{compile_graph, exec, script, ProcessExecParams, ShellScriptParams, Timeout, *>}
let first = script("first", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(30)})
compile_graph(first *> exec("last", ProcessExecParams {argv: ["true"], cwd: ".", timeout: Timeout.Seconds(30)}))"#;
    let mut nodes = example_nodes();
    let program = compile(&Mag::with(&nodes, &[]), source).unwrap();
    nodes.retain(|node| node["name"] != "process-exec");
    refused(
        &Mag::with(&nodes, &[]),
        &program,
        "nefor.factory.process-exec",
    );
}
