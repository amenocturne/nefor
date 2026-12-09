//! The generic graph runtime: readiness, routing, the inventory fold,
//! operations and the node registry. It schedules a compiled artifact and
//! passes values between nodes; what a node does is the work host's business.

// Not wired into the host yet; removed when the runtime drives graphs.
#![allow(dead_code)]

pub(crate) mod firing;
pub(crate) mod host_ports;
pub(crate) mod inventory;
pub(crate) mod kernel;
pub(crate) mod operations;
pub(crate) mod plain;
pub(crate) mod registry;
pub(crate) mod run;
pub(crate) mod semantic;
pub(crate) mod shape;
pub(crate) mod topology;
pub(crate) mod type_node;
pub(crate) mod value;
pub(crate) mod work;
