//! Every value that a step gives must have an edge that takes it.

use crate::program::compile;

const NAMES: &str = r#"
import nefor.{>>>, Node, compile_topology, discard, output, source}
import nefor.basics.{flatten}
import nefor.graph as graphs
import nefor.graph.named as named
import nefor.host as host
import nefor.node as nodes
type Inner = Red(Int) | Blue(String) | Dark
type Outer = Plain(Int) | Nested(Inner) | Pair((Int, Inner))
let outer: Outer = Outer.Plain(1)
let given = source("start", outer)
let of<T, C>: fn(String, String) -> Node<T, C> = |id, constructor| =>
  nodes.unpack_adt<T, C>(id, constructor)
let end = output<Unit>("result")
// The value goes through 'step', and the end of the graph takes what comes of it.
let through<T>: fn(String, Node<Outer, T>) -> List<graphs.Edge> = |name, step| => {
  let done = discard<T>(str(name, "-done"))
  [graphs.edge(given, step), graphs.edge(step, done), graphs.edge(done, end)]
}
let plain = through("plain", of<Outer, Int>("plain", "Plain"))
let nested = through("nested", of<Outer, Inner>("nested", "Nested"))
let pair = of<Outer, (Int, Inner)>("pair", "Pair")
let first_of_pair = pair >>> nodes.project<(Int, Inner), Int>("first", 0)
let second_of_pair = pair >>> nodes.project<(Int, Inner), Inner>("second", 1)
"#;

/// What is wrong with a graph of these edges.
fn problem(edges: &str) -> Option<String> {
    let graph = "compile_topology(|graph| => graphs.add_edges(graph, flatten([";
    compile(&format!("{NAMES}\n{graph}{edges}])))")).err()
}

#[test]
fn a_graph_takes_every_constructor_or_does_not_compile() {
    let whole_pair = r#"plain, nested, through("pair", pair)"#;
    assert_eq!(problem(whole_pair), None);
    let one_part = r#"plain, nested, through("pair", first_of_pair)"#;
    assert_eq!(problem(one_part), None, "a part of a pair can be left");

    let only_red = r#"plain, through("pair", pair),
      through("nested", of<Outer, Inner>("nested", "Nested") >>> of<Inner, Int>("red", "Red"))"#;
    let only_dark = r#"plain, nested,
      through("pair", second_of_pair >>> of<Inner, Unit>("dark", "Dark"))"#;
    for (edges, untaken) in [
        ("plain, nested", "Pair"),
        ("plain", "Nested, Pair"),
        (only_red, "Nested.Blue, Nested.Dark"),
        (only_dark, "Pair.Blue, Pair.Red"),
    ] {
        let expected = "step \\\"start\\\" gives <program>.Outer, but no edge takes";
        let expected = format!("{expected} {untaken}\"");
        let error = problem(edges).unwrap();
        assert!(error.contains(&expected), "{expected}: {error}");
    }
}

#[test]
fn a_mapping_to_nothing_still_has_to_lead_to_the_end() {
    let error = problem(
        r#"plain, nested,
        [graphs.edge(given, pair), graphs.edge(pair, discard<(Int, Inner)>("nowhere"))]"#,
    );
    let expected = r#"node \"nowhere\" does not lead to the output node"#;
    let error = error.unwrap();
    assert!(error.contains(expected), "{error}");
}

#[test]
fn what_the_host_is_told_is_taken() {
    let program = |takes: &str| {
        format!(
            r#"{NAMES}
let said = host.input<Outer>("said", "person")
let content = nodes.project<host.Packet<Outer>, Outer>("content", 1)
let heard = named.subgraph(said, [], [named.whole_output("packet", said)])
let rest: List<graphs.Edge> = {takes}
compile_topology(|graph| => graphs.add_edges(graph, concat([
  graphs.edge(said, content),
  graphs.edge(content, of<Outer, Int>("plain", "Plain")),
  graphs.edge(of<Outer, Int>("plain", "Plain"), discard<Int>("done")),
  graphs.edge(discard<Int>("done"), end),
], rest)))"#
        )
    };
    let told = r#"[named.edge(heard, "packet", host.outcome<Outer>("told", "host"), "packet")]"#;
    compile(&program(told)).unwrap();
    let error = compile(&program("[]")).unwrap_err();
    let expected = "but no edge takes Nested, Pair";
    assert!(error.contains(expected), "{error}");
}
