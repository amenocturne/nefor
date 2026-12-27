//! Whether a program can run, asked before anyone approves or starts it: its logical
//! nodes cover its actors, each actor is one its node type allows, and each value
//! arrives with the type its input has. A run relies on all of that.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::nodes::NodeTypes;
use crate::program::{
    read_program, ActorSpec, InitialMessage, LogicalNode, Port, Program, ResultBoundary, Route,
    Transform, Traversal,
};
use crate::transform::transformed_type;
use crate::types::Type;

/// The program in `artifact`, once nothing in it can keep it from running.
pub(crate) fn checked_program(artifact: &Value, types: &NodeTypes) -> Result<Program, String> {
    let mut program = read_program(artifact)?;
    resolve_references(types, &mut program.actors)?;
    for worker in &mut program.operations {
        resolve_references(types, &mut worker.actors)?;
    }
    check_logical_nodes(&program.actors, &program.nodes, false)?;
    let mut checker = Checker::new(&program.actors)?;
    for route in &program.routes {
        checker.check_route(route)?;
    }
    for message in &program.messages {
        checker.check_message(message)?;
    }
    check_actors(types, &program.actors)?;
    checker.check_result(&program.result)?;
    let mut triggers = HashSet::new();
    let mut ids = HashSet::new();
    for traversal in &program.operations {
        if traversal.id.is_empty()
            || !ids.insert(&traversal.id)
            || !triggers.insert(&traversal.on.actor)
        {
            return Err("each traversal needs a unique name and trigger".into());
        }
        checker
            .check_worker(types, traversal, &program.routes)
            .map_err(|why| format!("traverse {:?}: {why}", traversal.id))?;
    }
    for actor in &program.actors {
        if actor.factory == "nefor.factory.dynamic-each" && !triggers.contains(&actor.id) {
            return Err(format!("traversal {:?} has no worker", actor.id));
        }
    }
    Ok(program)
}

// MAG cannot look inside packed parameters. Resolve local references once
// we have unpacked them, using the same segments as nefor.graph.
fn resolve_references(types: &NodeTypes, actors: &mut [Arc<ActorSpec>]) -> Result<(), String> {
    for actor in actors {
        let Some(fields) = types
            .get(&actor.factory)
            .and_then(|node| node.relocations())
        else {
            continue;
        };
        if fields.is_empty() {
            continue;
        }
        let prefix = actor
            .id
            .rsplit_once('/')
            .map_or(String::new(), |(path, _)| format!("{path}/"));
        Arc::make_mut(actor).relocate(fields, |name| {
            let segment = name.replace('~', "~0").replace('/', "~1");
            format!("{prefix}{segment}")
        })?;
    }
    Ok(())
}

fn check_logical_nodes(
    actors: &[Arc<ActorSpec>],
    nodes: &[LogicalNode],
    worker: bool,
) -> Result<(), String> {
    let mut paths: HashSet<&[String]> = HashSet::new();
    let mut homeless: HashSet<&str> = HashSet::new();
    for actor in actors {
        if !homeless.insert(&actor.id) {
            return Err(format!("id collision: actor {:?} already exists", actor.id));
        }
    }
    for node in nodes {
        let path = node.path.join("/");
        if (!worker && node.path.is_empty()) || node.path.iter().any(String::is_empty) {
            return Err("a logical node needs a path of non-empty names".into());
        }
        if !paths.insert(&node.path) {
            return Err(format!(
                "duplicate logical node path {path}: nodes in one node need different ids"
            ));
        }
        for actor in &node.members {
            if !homeless.remove(actor.as_str()) {
                return Err(format!(
                    "logical node {path} has actor {actor:?}, which belongs to another node already"
                ));
            }
        }
    }
    if worker && !paths.contains(&[][..]) {
        return Err("a worker needs a root logical node".into());
    }
    if let Some(actor) = homeless.iter().min() {
        return Err(format!("actor {actor:?} has no logical node"));
    }
    for node in nodes {
        if let Some((_, parent)) = node.path.split_last() {
            if !parent.is_empty() && !paths.contains(parent) {
                let path = node.path.join("/");
                return Err(format!("logical node parent is missing for {path}"));
            }
        }
    }
    Ok(())
}

fn check_actors(types: &NodeTypes, actors: &[Arc<ActorSpec>]) -> Result<(), String> {
    let mut errors = Vec::new();
    for actor in actors {
        match types.get(&actor.factory) {
            Some(node) => node.check_actor(actor, &mut errors),
            None => errors.push(format!(
                "actor {:?}: unknown factory {:?}",
                actor.id, actor.factory
            )),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Checks ports and steps against the actors of a program.
struct Checker<'a> {
    actors: HashMap<&'a str, &'a ActorSpec>,
    /// The types whose id is known to be theirs, by that id.
    known: HashMap<&'a str, &'a Type>,
}

impl<'a> Checker<'a> {
    fn new(actors: &'a [Arc<ActorSpec>]) -> Result<Self, String> {
        let mut checker = Self {
            actors: HashMap::new(),
            known: HashMap::new(),
        };
        for actor in actors {
            checker.actors.insert(&actor.id, actor);
            for port in actor.outputs.iter().chain([&actor.input]) {
                if port.actor != actor.id {
                    return Err(format!(
                        "a port of actor {:?} must belong to it, not to {:?}",
                        actor.id, port.actor
                    ));
                }
                checker.check_type(&port.ty)?;
            }
        }
        Ok(checker)
    }

    /// Only the trigger and the collector belong to the outer graph. Check
    /// all other references in the worker's own namespace before approval.
    fn check_worker(
        &self,
        types: &NodeTypes,
        worker: &Traversal,
        routes: &[Arc<Route>],
    ) -> Result<(), String> {
        self.check_output(&worker.on)?;
        self.check_input(&worker.collect)?;
        let each = self.actor(&worker.on.actor)?;
        let collect = self.actor(&worker.collect.actor)?;
        if each.factory != "nefor.factory.dynamic-each"
            || worker.on.wire != "nefor.dynamic.Indexed"
            || collect.factory != "nefor.factory.dynamic-output"
            || !routes.iter().any(|route| {
                route.from.is(&each.id, "nefor.dynamic.Complete") && route.to == worker.collect
            })
        {
            return Err("expected the item and collector of one traversal".into());
        }
        check_logical_nodes(&worker.actors, &worker.nodes, true)?;
        check_actors(types, &worker.actors)?;
        let local = Checker::new(&worker.actors)?;
        let mut indexes = worker
            .actors
            .iter()
            .filter(|actor| actor.factory == "nefor.factory.dynamic-index");
        let index = indexes.next().ok_or("no index for worker result")?;
        if indexes.next().is_some()
            || index.outputs.first().map(|port| &port.ty) != Some(&worker.collect.ty)
        {
            return Err("expected one index matching the collector".into());
        }
        for actor in &worker.actors {
            let fields = types
                .get(&actor.factory)
                .and_then(|node| node.relocations())
                .ok_or_else(|| format!("factory {:?} cannot be copied", actor.factory))?;
            for field in fields {
                let name = actor.params[field]
                    .as_str()
                    .ok_or_else(|| format!("expected actor id in {field}"))?;
                local.actor(name)?;
            }
        }
        for route in &worker.routes {
            local.check_route(route)?;
            if route.from.actor == index.id {
                return Err("the index can only feed the collector".into());
            }
        }
        if worker.inputs.is_empty() {
            return Err("a worker needs an input".into());
        }
        let item = each.type_arguments.first().ok_or("missing item type")?;
        for input in &worker.inputs {
            local.check_input(&input.port)?;
            check_steps(item, &input.steps, &input.port.ty, &describe(&input.port))?;
        }
        Ok(())
    }

    fn check_route(&self, route: &Route) -> Result<(), String> {
        self.check_output(&route.from)?;
        self.check_input(&route.to)?;
        check_steps(
            &route.from.ty,
            &route.transforms,
            &route.to.ty,
            &describe(&route.to),
        )
    }

    fn check_message(&mut self, message: &'a InitialMessage) -> Result<(), String> {
        let to = &message.to;
        self.check_type(&message.ty)?;
        self.check_input(to)?;
        check_steps(&message.ty, &message.transforms, &to.ty, &describe(to))
    }

    /// Whether the outputs the result comes from exist, and give its type.
    fn check_result(&mut self, result: &'a ResultBoundary) -> Result<(), String> {
        self.check_type(&result.ty)?;
        for leaf in &result.leaves {
            self.check_output(&leaf.port)?;
            check_steps(&leaf.port.ty, &leaf.steps, &result.ty, "the result")?;
        }
        let unit = Type::primitive("Unit");
        for flow in &result.through {
            check_steps(&unit, &flow.steps, &result.ty, "the result")?;
        }
        Ok(())
    }

    fn check_output(&self, port: &Port) -> Result<(), String> {
        if self.actor(&port.actor)?.output(&port.wire) == Some(port) {
            return Ok(());
        }
        Err(format!("{} is not a declared actor output", describe(port)))
    }

    fn check_input(&self, port: &Port) -> Result<(), String> {
        if self.actor(&port.actor)?.input == *port {
            return Ok(());
        }
        Err(format!("{} is not a declared actor input", describe(port)))
    }

    fn actor(&self, id: &str) -> Result<&'a ActorSpec, String> {
        let actor = self.actors.get(id).copied();
        actor.ok_or_else(|| format!("unknown actor {id:?}"))
    }

    /// Types repeat in every port, so each is read only once.
    fn check_type(&mut self, ty: &'a Type) -> Result<(), String> {
        if self.known.get(ty.id()) == Some(&ty) {
            return Ok(());
        }
        if ty.true_id().map_err(str::to_owned)? != ty.id() {
            return Err("a type has the id of another".into());
        }
        self.known.insert(ty.id(), ty);
        Ok(())
    }
}

fn check_steps(
    from: &Type,
    steps: &[Transform],
    to: &Type,
    destination: &str,
) -> Result<(), String> {
    let ty = transformed_type(from, steps)
        .map_err(|error| format!("a step on the way to {destination} {error}"))?;
    if ty == *to {
        return Ok(());
    }
    Err(format!(
        "what comes to {destination} has an incompatible type: {}",
        ty.json()
    ))
}

fn describe(port: &Port) -> String {
    format!("{:?} of actor {:?}", port.wire, port.actor)
}
