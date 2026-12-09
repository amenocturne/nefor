//! Applying one modification to a run: logical-node validation, topology
//! preflight and install, the actor fold with its lifecycle events, and the
//! modification's initial messages.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::super::host_ports;
use super::super::inventory::{ActorRecord, Inventory, InventoryHooks, Lifecycle, LogLevel};
use super::super::plain::{items, quote};
use super::super::run::RunError;
use super::super::semantic;
use super::super::topology::{ActorPorts, InitialMessage, Port};
use super::super::work::WorkRun;
use super::feedback::TOOL_HANDLE;
use super::services::RunServices;
use super::settle::log;
use super::RunContext;
use crate::kernel::ApplyOutcome;

fn rejected(error: impl Into<String>) -> ApplyOutcome {
    ApplyOutcome {
        ok: false,
        error: Some(error.into()),
    }
}

fn accepted() -> ApplyOutcome {
    ApplyOutcome {
        ok: true,
        error: None,
    }
}

/// A list as the Lua kernel's event bodies carry it: an empty Lua table
/// decodes as an empty object.
pub(crate) fn lua_list(values: Vec<Value>) -> Value {
    if values.is_empty() {
        Value::Object(Map::new())
    } else {
        Value::Array(values)
    }
}

pub(crate) fn event(kind: &str, fields: Value) -> Map<String, Value> {
    let mut body = match fields {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    body.insert("kind".into(), json!(kind));
    body
}

/// `len:name/len:name`: a key no two different paths share.
pub(crate) fn logical_path_key(path: &[Value]) -> String {
    path.iter()
        .map(|name| {
            let name = name.as_str().unwrap_or_default();
            format!("{}:{name}", name.len())
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn joined(path: &[Value]) -> String {
    path.iter()
        .map(|name| name.as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("/")
}

/// Every actor of the modification belongs to exactly one logical node, every
/// path is new and every nested path's parent exists.
pub(crate) fn validate_logical_nodes(
    paths: &HashSet<String>,
    logical_actors: &HashMap<String, Vec<Value>>,
    modification: &Value,
) -> Result<(), String> {
    let Some(nodes) = modification.get("nodes") else {
        return Ok(());
    };
    if !nodes.is_array() && !nodes.is_object() {
        return Err("nodes must be a list".into());
    }
    let mut actors: Vec<(String, usize)> = Vec::new();
    for actor in items(modification.get("actors")) {
        if let Some(id) = actor.get("id").and_then(Value::as_str) {
            if !actors.iter().any(|(known, _)| known == id) {
                actors.push((id.to_owned(), 0));
            }
        }
    }
    let mut paths = paths.clone();
    let nodes = items(Some(nodes));
    for (index, node) in nodes.iter().enumerate() {
        let number = index + 1;
        let path = node.get("path").and_then(Value::as_array);
        let members = node
            .get("members")
            .filter(|members| members.is_array() || members.is_object());
        let (Some(path), Some(members)) = (path.filter(|path| !path.is_empty()), members) else {
            return Err(format!(
                "nodes[{number}] needs a non-empty path and members list"
            ));
        };
        for (segment_index, name) in path.iter().enumerate() {
            if name.as_str().is_none_or(str::is_empty) {
                return Err(format!(
                    "nodes[{number}].path[{}] must be a non-empty string",
                    segment_index + 1
                ));
            }
        }
        if !paths.insert(logical_path_key(path)) {
            return Err(format!("duplicate logical node path {}", joined(path)));
        }
        for (member_index, actor_id) in items(Some(members)).iter().enumerate() {
            let Some(actor_id) = actor_id.as_str().filter(|id| !id.is_empty()) else {
                return Err(format!(
                    "nodes[{number}].members[{}] must be a non-empty string",
                    member_index + 1
                ));
            };
            if let Some(owner) = logical_actors.get(actor_id) {
                return Err(format!(
                    "actor {} already belongs to logical node {}",
                    quote(actor_id),
                    joined(owner)
                ));
            }
            let Some((_, owners)) = actors.iter_mut().find(|(known, _)| known == actor_id) else {
                return Err(format!(
                    "logical node {} references unknown actor {}",
                    joined(path),
                    quote(actor_id)
                ));
            };
            *owners += 1;
            if *owners > 1 {
                return Err(format!(
                    "actor {} belongs to more than one logical node",
                    quote(actor_id)
                ));
            }
        }
    }
    if let Some((actor_id, _)) = actors.iter().find(|(_, owners)| *owners == 0) {
        return Err(format!("actor {} has no logical node", quote(actor_id)));
    }
    for node in nodes {
        let path = items(node.get("path"));
        if path.len() > 1 && !paths.contains(&logical_path_key(&path[..path.len() - 1])) {
            return Err(format!(
                "logical node parent is missing for {}",
                joined(path)
            ));
        }
    }
    Ok(())
}

/// The ports of every actor the inventory knows, tombstones included.
pub(crate) fn inventory_ports(inventory: &Inventory<'_>) -> Vec<ActorPorts> {
    inventory
        .records()
        .filter_map(|record| {
            ActorPorts::from_json(
                &json!({"id": record.id, "input": record.input, "outputs": record.outputs}),
            )
        })
        .collect()
}

/// Each id the modification touches, with its state before the fold.
fn snapshot(inventory: &Inventory<'_>, modification: &Value) -> Vec<(String, Lifecycle)> {
    let actors = items(modification.get("actors"))
        .iter()
        .filter_map(|actor| actor.get("id").and_then(Value::as_str));
    let kills = items(modification.get("kills"))
        .iter()
        .filter_map(Value::as_str);
    actors
        .chain(kills)
        .map(|id| (id.to_owned(), inventory.state_of(id)))
        .collect()
}

fn state_before(pre: &[(String, Lifecycle)], id: &str) -> Lifecycle {
    pre.iter()
        .find(|(known, _)| known == id)
        .map_or(Lifecycle::NeverExisted, |(_, state)| *state)
}

/// Classifies an applied modification from the lifecycle states around the
/// fold: `mag.actor_killed` per real kill, then one of
/// `mag.modification_applied` or `mag.modification_noop`.
fn observe_applied(
    services: &RunServices,
    inventory: &Inventory<'_>,
    modification: &Value,
    pre: &[(String, Lifecycle)],
    kill_reason: &str,
) {
    let (mut spawned, mut killed, mut noops) = (Vec::new(), Vec::new(), Vec::new());
    for id in items(modification.get("actors"))
        .iter()
        .filter_map(|actor| actor.get("id").and_then(Value::as_str))
    {
        let before = state_before(pre, id);
        if before == Lifecycle::NeverExisted && inventory.state_of(id) == Lifecycle::Alive {
            spawned.push(json!(id));
        } else {
            let flavor = if before == Lifecycle::Alive {
                "duplicate-alive"
            } else {
                "spawn-on-dead"
            };
            noops.push(json!({"op": "spawn", "id": id, "flavor": flavor}));
        }
    }
    for id in items(modification.get("kills"))
        .iter()
        .filter_map(Value::as_str)
    {
        let before = state_before(pre, id);
        if before == Lifecycle::Alive && inventory.state_of(id) == Lifecycle::Dead {
            killed.push(json!(id));
            services.observe(event(
                "mag.actor_killed",
                json!({"id": id, "reason": kill_reason}),
            ));
        } else {
            let flavor = if before == Lifecycle::Dead {
                "already-dead"
            } else {
                "never-existed"
            };
            noops.push(json!({"op": "kill", "id": id, "flavor": flavor}));
        }
    }
    if spawned.is_empty() && killed.is_empty() {
        services.observe(event(
            "mag.modification_noop",
            json!({"noops": lua_list(noops)}),
        ));
    } else {
        services.observe(event(
            "mag.modification_applied",
            json!({"spawned": lua_list(spawned), "killed": lua_list(killed)}),
        ));
    }
}

fn observe_rejected(services: &RunServices, modification: &Value, error: &str) {
    services.observe(event(
        "mag.modification_rejected",
        json!({"modification": modification, "error": error}),
    ));
}

/// The fold's hooks: spawns are published as they register, before anything
/// can fire them.
struct Observing<'a> {
    services: &'a RunServices,
    scope: &'a str,
}

impl InventoryHooks for Observing<'_> {
    fn log(&mut self, level: LogLevel, message: &str) {
        log(self.scope, level, message);
    }

    fn spawned(&mut self, record: &ActorRecord) {
        self.services.observe(event(
            "mag.actor_spawned",
            json!({"id": record.id, "factory": record.factory, "spec": record.spec()}),
        ));
    }
}

impl<W: WorkRun + 'static> RunContext<'_, W> {
    /// Applies a modification of actors and kills only, with lifecycle
    /// events. `nodes` are published before the first lifecycle change.
    pub(super) fn fold(
        &mut self,
        modification: &Value,
        index_sequences: &HashMap<String, u64>,
        nodes: Option<&Value>,
        kill_reason: &str,
    ) -> Result<(), String> {
        let pre = snapshot(self.run.inventory(), modification);
        let services = &self.services;
        let mut hooks = Observing {
            services,
            scope: &self.meta.scope,
        };
        let applied = self
            .run
            .apply_actors(modification, index_sequences, &mut hooks, || {
                if let Some(nodes) = nodes.filter(|nodes| !items(Some(nodes)).is_empty()) {
                    services.observe(event("mag.nodes_declared", json!({"nodes": nodes})));
                }
            });
        match applied {
            Err(error) => {
                observe_rejected(services, modification, &error.0);
                Err(error.0)
            }
            Ok(_) => {
                observe_applied(
                    services,
                    self.run.inventory(),
                    modification,
                    &pre,
                    kill_reason,
                );
                Ok(())
            }
        }
    }

    /// Whether each live run-tool's ToolHandle output is consumed, by a route,
    /// the result boundary or an operation.
    fn tool_handles(&self) -> BTreeMap<String, bool> {
        let operations = self.services.state.borrow().operations.clone();
        self.run
            .inventory()
            .records()
            .filter(|record| {
                record.state() == Lifecycle::Alive
                    && matches!(
                        record.factory.as_str(),
                        "run-tool" | "nefor.factory.run-tool"
                    )
            })
            .map(|record| {
                let routed = self
                    .run
                    .topology()
                    .output_port(&record.id, TOOL_HANDLE)
                    .is_some()
                    || operations.iter().any(|operation| {
                        let on = &operation["on"];
                        on.pointer("/endpoint/value/id").and_then(Value::as_str)
                            == Some(record.id.as_str())
                            && on.get("wire").and_then(Value::as_str) == Some(TOOL_HANDLE)
                    });
                (record.id.clone(), routed)
            })
            .collect()
    }

    /// Validates logical nodes and topology, installs the routes, folds the
    /// actors and kills, then sends the modification's initial messages.
    pub(super) fn apply_with_logical_nodes(
        &mut self,
        modification: &Value,
        index_sequences: &HashMap<String, u64>,
        types: Option<&Map<String, Value>>,
    ) -> Result<ApplyOutcome, RunError> {
        if let Err(error) =
            validate_logical_nodes(&self.logical_paths, &self.logical_actors, modification)
        {
            observe_rejected(&self.services, modification, &error);
            return Ok(rejected(error));
        }
        let existing = inventory_ports(self.run.inventory());
        let prospective = match self.run.topology().preflight(modification, &existing) {
            Ok(prospective) => prospective,
            Err(error) => {
                let error = error.to_string();
                observe_rejected(&self.services, modification, &error);
                return Ok(rejected(error));
            }
        };
        let snapshot = self.run.topology().snapshot();
        self.run.topology_mut().install(&prospective);
        let mut actors = modification.clone();
        if let Some(fields) = actors.as_object_mut() {
            fields.remove("routes");
            fields.remove("messages");
        }
        if let Err(error) = self.fold(
            &actors,
            index_sequences,
            modification.get("nodes"),
            "modification",
        ) {
            self.run.topology_mut().restore(snapshot);
            return Ok(rejected(error));
        }
        // Nothing routes between the fold and here, so registering after the
        // fold is the same as registering before its first lifecycle change.
        if let Some(types) = types {
            self.run.register_type_declarations(types);
        }
        let handles = self.tool_handles();
        if !handles.is_empty() {
            self.host.borrow_mut().tool_handles_routed(&handles);
        }
        for message in &prospective.messages {
            self.run.initial(message)?;
            self.settle_pending()?;
        }
        for node in items(modification.get("nodes")) {
            let path = items(node.get("path")).to_vec();
            self.logical_paths.insert(logical_path_key(&path));
            for actor_id in items(node.get("members")).iter().filter_map(Value::as_str) {
                self.logical_actors
                    .insert(actor_id.to_owned(), path.clone());
            }
        }
        Ok(accepted())
    }

    /// A program delta: typed, declaring every message type, never touching
    /// the result boundary or host ports.
    pub(super) fn apply_typed_delta(
        &mut self,
        delta: &Value,
        collection_seq: Option<u64>,
    ) -> Result<ApplyOutcome, RunError> {
        if !delta.is_object() {
            return Ok(rejected("a typed run requires a delta object"));
        }
        if delta.get("result").is_some() {
            return Ok(rejected(
                "a delta cannot define or replace the result boundary",
            ));
        }
        let empty = Map::new();
        let types = match delta.get("types") {
            Some(Value::Object(types)) => types,
            Some(Value::Array(list)) if list.is_empty() => &empty,
            _ => return Ok(rejected("a typed run requires delta semantic declarations")),
        };
        if let Err(error) = semantic::validate_declarations(&Value::Object(types.clone())) {
            return Ok(rejected(format!(
                "delta semantic declarations are invalid: {error}"
            )));
        }
        let declared = |descriptor: Option<&Value>, id: Option<&Value>| {
            let (Some(descriptor), Some(id)) = (
                descriptor.filter(|d| d.is_object() || d.is_array()),
                id.and_then(Value::as_str),
            ) else {
                return false;
            };
            types.contains_key(id) && semantic::id(descriptor).is_ok_and(|actual| actual == id)
        };
        for message in items(delta.get("messages")) {
            let to = message.get("to");
            if !declared(
                message.get("semantic_type"),
                message.get("semantic_type_id"),
            ) || !declared(
                to.and_then(|to| to.get("type")),
                to.and_then(|to| to.get("type_id")),
            ) {
                return Ok(rejected("message requires delta semantic declarations"));
            }
        }
        let mut prepared = delta.clone();
        let mut index_sequences = HashMap::new();
        let members_host_port = |id: Option<&str>| {
            let state = self.services.state.borrow();
            id.is_some_and(|id| {
                state
                    .host_ports
                    .as_ref()
                    .is_some_and(|ports| ports.is_member(id))
            })
        };
        if let Some(actors) = prepared.get_mut("actors").and_then(Value::as_array_mut) {
            for spec in actors.iter_mut() {
                if host_ports::is_port(spec)
                    || members_host_port(spec.get("id").and_then(Value::as_str))
                {
                    return Ok(rejected(
                        "host ports must be declared in the initial program and cannot be replaced",
                    ));
                }
                let factory = spec.get("factory").and_then(Value::as_str);
                let dynamic_index = matches!(
                    factory,
                    Some("nefor.factory.dynamic-index" | "dynamic-index")
                );
                if let (true, Some(id), Some(sequence)) = (
                    dynamic_index,
                    spec.get("id").and_then(Value::as_str),
                    collection_seq,
                ) {
                    index_sequences.insert(id.to_owned(), sequence);
                }
                if let Some(fields) = spec.as_object_mut() {
                    fields.insert("semantic_strict".into(), Value::Bool(true));
                }
            }
        }
        let types = types.clone();
        self.apply_with_logical_nodes(&prepared, &index_sequences, Some(&types))
    }

    /// Admits a value through an outside-fed input node, as an initial
    /// message. False when the node is gone or the value does not conform.
    pub(super) fn admit(&mut self, actor: &str, value: &Value) -> Result<bool, RunError> {
        let input = match self.run.inventory().get(actor) {
            Some(record) if record.state() != Lifecycle::Dead => record.input.clone(),
            _ => None,
        };
        let Some(input) = input.filter(|input| input.is_object() || input.is_array()) else {
            return Ok(false);
        };
        let conforms = input
            .get("type")
            .is_some_and(|descriptor| matches!(semantic::violation(descriptor, value), Ok(None)));
        let Some(to) = Port::from_json(&input).filter(|_| conforms) else {
            return Ok(false);
        };
        let message = InitialMessage {
            semantic_type: to.r#type.clone(),
            semantic_type_id: to.type_id.clone(),
            content: json!({"kind": to.wire, "value": value}),
            to,
            transforms: Vec::new(),
        };
        self.run.initial(&message)?;
        self.settle_pending()?;
        Ok(true)
    }
}
