//! Whether a program can run, asked before anyone approves or starts it: its logical
//! nodes cover its actors, each actor is one its node type allows, and each value
//! arrives with the type its input has. A run relies on all of that.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::host_ports::HostPorts;
use crate::nodes::NodeTypes;
use crate::program::{
    read_program, ActorSpec, InitialMessage, Port, Program, ResultBoundary, Route, Transform,
};
use crate::transform::transformed_type;
use crate::types::Type;

/// The program in `artifact`, once nothing in it can keep it from running.
pub(crate) fn checked_program(artifact: &Value, types: &NodeTypes) -> Result<Program, String> {
    let program = read_program(artifact)?;
    check_logical_nodes(&program)?;
    let mut checker = Checker::new(&program)?;
    for route in &program.routes {
        checker.check_route(route)?;
    }
    for message in &program.messages {
        checker.check_message(message)?;
    }
    check_actors(types, &program.actors)?;
    checker.check_result(&program.result)?;
    HostPorts::of(&program)?;
    Ok(program)
}

fn check_logical_nodes(program: &Program) -> Result<(), String> {
    let mut paths: HashSet<&[String]> = HashSet::new();
    let mut homeless: HashSet<&str> = HashSet::new();
    for actor in &program.actors {
        if !homeless.insert(&actor.id) {
            return Err(format!("id collision: actor {:?} already exists", actor.id));
        }
    }
    for node in &program.nodes {
        let path = node.path.join("/");
        if node.path.is_empty() || node.path.iter().any(String::is_empty) {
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
    if let Some(actor) = homeless.iter().min() {
        return Err(format!("actor {actor:?} has no logical node"));
    }
    for node in &program.nodes {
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
    fn new(program: &'a Program) -> Result<Self, String> {
        let mut checker = Self {
            actors: HashMap::new(),
            known: HashMap::new(),
        };
        for actor in &program.actors {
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
