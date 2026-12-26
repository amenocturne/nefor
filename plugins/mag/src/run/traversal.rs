//! A traversal copies one checked worker per list item. All references are
//! local to that copy except its single route to the enclosing collector.

use std::sync::Arc;

use serde_json::{json, Value};

use super::Run;
use crate::program::{InitialMessage, Route, Traversal};

impl Run {
    pub(super) fn start_worker(&mut self, worker: &Traversal, item: &Value) -> Result<(), String> {
        let collection = item["collection"].as_str().ok_or("missing collection")?;
        let index = item["index"].as_u64().ok_or("missing index")?;
        let position = format!("{collection}:{index}");
        // Lengths separate names even when they contain the punctuation we use.
        let id = |slot: &str| {
            format!(
                "traverse:{}:{}{}:{slot}{position}",
                worker.id.len(),
                worker.id,
                slot.len()
            )
        };
        let mut home = self
            .program
            .nodes
            .iter()
            .find(|node| node.members.contains(&worker.on.actor))
            .ok_or("missing traversal node")?
            .path
            .clone();
        home.push(position.clone());
        if self.program.nodes.iter().any(|node| node.path == home) {
            return Err(format!("worker path already exists: {}", home.join("/")));
        }
        for actor in &worker.actors {
            let name = id(&actor.id);
            if self.actors.contains_key(&name) {
                return Err(format!("worker actor already exists: {name}"));
            }
        }
        let mut nodes = worker.nodes.clone();
        for node in &mut nodes {
            node.path.splice(..0, home.clone());
            for member in &mut node.members {
                *member = id(member);
            }
        }
        self.observe("mag.nodes_declared", json!({"nodes": nodes}));
        for original in &worker.actors {
            let mut actor = original.as_ref().clone();
            actor.id = id(&original.id);

            actor.input.actor.clone_from(&actor.id);
            for port in &mut actor.outputs {
                port.actor.clone_from(&actor.id);
            }
            let fields = self
                .types
                .get(&actor.factory)
                .and_then(|node| node.relocations())
                .ok_or("factory cannot be copied")?;
            for field in fields {
                let slot = actor.params[field]
                    .as_str()
                    .ok_or("missing actor reference")?;
                actor.params[field] = Value::String(id(slot));
            }
            if actor.factory == "nefor.factory.dynamic-index" {
                actor.params = json!({"collection": collection, "index": index});
                let from = actor
                    .output("nefor.dynamic.Event")
                    .ok_or("missing index output")?
                    .clone();
                self.spawn(&Arc::new(actor));
                self.connect(Arc::new(Route {
                    from,
                    to: worker.collect.clone(),
                    transforms: Vec::new(),
                }));
            } else {
                self.spawn(&Arc::new(actor));
            }
        }
        for mut route in worker.routes.iter().cloned() {
            route.from.actor = id(&route.from.actor);
            route.to.actor = id(&route.to.actor);
            self.connect(Arc::new(route));
        }
        let item_type = self
            .actors
            .get(&worker.on.actor)
            .and_then(|each| each.spec.type_arguments.first())
            .ok_or("missing item type")?
            .clone();
        for input in &worker.inputs {
            let mut message = InitialMessage::plain(input.port.clone(), item["value"].clone());
            message.to.actor = id(&input.port.actor);
            message.ty = item_type.clone();
            message.transforms.clone_from(&input.steps);
            self.send_initial(&message);
        }
        Ok(())
    }
}
