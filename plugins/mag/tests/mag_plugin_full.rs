//! Workflows of the library, run by the program with the nodes of the example config.

#[path = "support/example_nodes.rs"]
mod example_nodes;
#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
#[path = "support/program.rs"]
mod program;
#[path = "support/stage.rs"]
mod stage;

#[path = "full/branches.rs"]
mod branches;
#[path = "full/commands.rs"]
mod commands;
#[path = "full/derive.rs"]
mod derive;
#[path = "full/graphs.rs"]
mod graphs;
#[path = "full/models.rs"]
mod models;
#[path = "full/origins.rs"]
mod origins;
#[path = "support/runs.rs"]
mod runs;
#[path = "full/taken.rs"]
mod taken;
#[path = "full/traversal.rs"]
mod traversal;
#[path = "full/turns.rs"]
mod turns;
