//! Lists that a run makes: several can be on their way through one node.

use serde_json::{json, Value};

use crate::graph::message;
use crate::program::{answer, compile, example_nodes, Event, Mag};

/// `planner` answers with lists. Each item has a command, and what the commands of
/// a list have printed goes to `reader` as the input of a model.
const SOURCE: &str = r#"
import core.map.{}
import core.types.{Result}
import nefor.artifact.{}
import nefor.contracts.{AgentError, ProcessResult, ProviderInput}
import nefor.dynamic.{Draft, DynamicList}
import nefor.graph.{}
import nefor.llm
import nefor.node.{}
import nefor.result.{}
import nefor.shell

let stub<I, O>: fn(String) -> nefor.graph.Node<I, O> = |id| => {
  let input = nefor.graph.port(id, type_tag<I>(), "stub.In")
  let output = nefor.graph.port(id, type_tag<O>(), "stub.Out")
  let actor = nefor.graph.actor(id, "nefor.factory.stub", [], core.map.empty<String, String>(), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
  nefor.graph.node(id, "ordinary", [actor], [], [], input, output)
}
type Items = DynamicList<Unit>
let planner = stub<Unit, Result<AgentError, Draft<Items>>>("planner")
let publication = nefor.llm.publish_collection<Items>("publish").backing
let published = nefor.graph.node("published", "composite", publication.actors, publication.routes, [],
  nefor.graph.Port<Result<AgentError, Draft<Items>>> {`type`: type_tag<Result<AgentError, Draft<Items>>>(), boundary: publication.input},
  nefor.graph.Port<Result<AgentError, Items>> {`type`: type_tag<Result<AgentError, Items>>(), boundary: publication.output})
let worked = nefor.dynamic.traverse("worked", nefor.shell.script("worker", nefor.shell.ShellScriptParams {script: "true", cwd: ".", timeout: nefor.contracts.Timeout.Seconds(30)}))
let read = nefor.node.`>>>`(worked, nefor.dynamic.context<ProcessResult>("context"))
let read = nefor.result.map(nefor.node.`>>>`(planner, published), read)
nefor.artifact.compile_graph(nefor.node.`>>>`(read, stub<Result<AgentError, ProviderInput>, Unit>("reader")))
"#;

fn asked(mag: &Mag, kind: &str) -> Vec<Event> {
    let mut events = mag.said.borrow_mut();
    let asked = events.extract_if(.., |event| event["kind"] == kind);
    asked.collect()
}

#[test]
fn lists_that_overlap_come_out_apart_and_in_order() {
    let tests: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/test-nodes.json")).unwrap();
    let mag = Mag::with(&[example_nodes(), tests].concat(), &[]);
    let mut program = compile(&mag, SOURCE).unwrap_or_else(|error| panic!("{error}"));
    let initial = &mut program["program"]["initial"];
    let mut actors = initial["actors"].as_array().unwrap().iter();
    let planner = actors.find(|actor| actor["id"] == "planner").unwrap();
    let ask = message(&planner["input"], json!(null));
    initial["messages"] = json!([ask, ask, ask]);
    mag.execute("test", "run", &program, json!({})).unwrap();

    let lists = [json!([null, null]), json!([null, null]), json!([])];
    for (planner, items) in asked(&mag, "test.stub").iter().zip(lists) {
        let list = json!({"constructor": "Ok", "value": {"collection": {"items": items}}});
        mag.done(&answer(planner, "stub.Out", list));
    }
    let printed = |text: &str| {
        json!({"stdout": text, "stderr": "",
        "termination": {"constructor": "ProcessExited", "value": {"code": 0}}})
    };
    let commands = asked(&mag, "graph.node.shell_script");
    for (command, text) in [(3, "2b"), (1, "1b"), (2, "2a"), (0, "1a")] {
        let command = &commands[command];
        mag.done(&answer(command, "nefor.process.Result", printed(text)));
    }

    let mut lists = Vec::new();
    for reader in asked(&mag, "test.stub") {
        let content = &reader["input"]["value"]["content"];
        let ty = &content["mag_type"]["root"];
        assert_eq!(ty["kind"], "list");
        assert_eq!(ty["item"]["name"], "nefor.contracts.ProcessResult");
        lists.push(content["value"].clone());
    }
    assert_eq!(
        lists,
        [
            json!([]),
            json!([printed("2a"), printed("2b")]),
            json!([printed("1a"), printed("1b")]),
        ]
    );

    // A list that has come out takes nothing more.
    let marking = asked(&mag, "mag.actor_spawned")
        .into_iter()
        .find(|spawned| spawned["factory"] == "nefor.factory.dynamic-index")
        .unwrap();
    let again = json!({"kind": "mag.resume_actor", "run_id": "run", "actor_id": marking["id"],
        "message": {"value": printed("again")}});
    mag.step("test", &again);
    let error = format!(
        "actor '{}' failed with mag.Failed",
        marking["id"].as_str().unwrap()
    );
    assert_eq!(mag.failure("run"), error);
}
