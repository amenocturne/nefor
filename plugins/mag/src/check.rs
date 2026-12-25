//! Whether a program can run, asked before anyone approves or starts it.

use serde_json::Value;

use crate::graph::Graph;
use crate::host_ports::HostPorts;
use crate::nodes::NodeTypes;
use crate::operation;
use crate::program::{read_program, Program};

/// The program in `artifact`, once nothing in it can keep it from running.
pub(crate) fn checked_program(artifact: &Value, types: &NodeTypes) -> Result<Program, String> {
    let program = read_program(artifact)?;
    let mut graph = Graph::default();
    graph.check(types, &program.initial)?;
    graph.add(&program.initial);
    graph.check_result(&program.result)?;
    HostPorts::of(&program.initial)?;
    for (index, operation) in program.operations.iter().enumerate() {
        operation::check(operation, &program, &graph, types).map_err(|error| {
            let id = &operation.id;
            format!("program.operations[{}] {id:?}: {error}", index + 1)
        })?;
    }
    Ok(program)
}
