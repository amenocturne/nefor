//! The graph of a run: which actors it has ever had, and what feeds what.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::nodes::NodeTypes;
use crate::program::{ActorSpec, Modification, Port, ResultBoundary, Route, Transform};
use crate::transform::transformed_type;
use crate::types::Type;

#[derive(Debug, Default)]
pub(crate) struct Graph {
    /// Those that were killed too: an id is used once in a run.
    actors: HashMap<String, Arc<ActorSpec>>,
    routes: Vec<Arc<Route>>,
    /// The logical nodes, and which one each actor belongs to.
    paths: HashSet<Vec<String>>,
    homes: HashMap<String, Vec<String>>,
}

impl Graph {
    pub(crate) fn add(&mut self, change: &Modification) {
        for actor in &change.actors {
            self.actors.insert(actor.id.clone(), actor.clone());
        }
        self.routes.extend(change.routes.iter().cloned());
        for node in &change.nodes {
            self.paths.insert(node.path.clone());
            for actor in &node.members {
                self.homes.insert(actor.clone(), node.path.clone());
            }
        }
    }

    /// The routes from one output, in the order they were added.
    pub(crate) fn routes_from(&self, actor: &str, wire: &str) -> Vec<Arc<Route>> {
        let from_here = |route: &&Arc<Route>| route.from.actor == actor && route.from.wire == wire;
        self.routes.iter().filter(from_here).cloned().collect()
    }

    /// The path of the logical node an actor belongs to.
    pub(crate) fn home_of(&self, actor: &str) -> Option<&Vec<String>> {
        self.homes.get(actor)
    }

    /// Whether the graph can take `change`: each new actor is one its node type
    /// allows, each value arrives with the type its input has, and the logical
    /// nodes cover the new actors.
    pub(crate) fn check(&self, types: &NodeTypes, change: &Modification) -> Result<(), String> {
        self.check_logical_nodes(change)?;
        let mut checker = Checker::new(self, change)?;
        for route in &change.routes {
            checker.check_route(route)?;
        }
        for message in &change.messages {
            let to = &message.to;
            checker.check_type(&message.ty)?;
            checker.check_input(to)?;
            checker.check_steps(&message.ty, &message.transforms, &to.ty, &describe(to))?;
        }
        check_actors(types, &change.actors)
    }

    /// Whether the outputs the result comes from exist, and give its type.
    pub(crate) fn check_result(&self, result: &ResultBoundary) -> Result<(), String> {
        let nothing = Modification::default();
        let mut checker = Checker::new(self, &nothing)?;
        checker.check_type(&result.ty)?;
        for leaf in &result.leaves {
            checker.check_output(&leaf.port)?;
            checker.check_steps(&leaf.port.ty, &leaf.steps, &result.ty, "the result")?;
        }
        for flow in &result.through {
            checker.check_steps(
                &Type::primitive("Unit"),
                &flow.steps,
                &result.ty,
                "the result",
            )?;
        }
        Ok(())
    }

    fn check_logical_nodes(&self, change: &Modification) -> Result<(), String> {
        let mut paths = self.paths.clone();
        let mut homeless: HashSet<&str> = HashSet::new();
        for actor in &change.actors {
            if self.actors.contains_key(&actor.id) || !homeless.insert(&actor.id) {
                return Err(format!("id collision: actor {:?} already exists", actor.id));
            }
        }
        for node in &change.nodes {
            let path = node.path.join("/");
            if node.path.is_empty() || node.path.iter().any(String::is_empty) {
                return Err("a logical node needs a path of non-empty names".into());
            }
            if !paths.insert(node.path.clone()) {
                return Err(format!(
                    "duplicate logical node path {path}: nodes in one node need different ids"
                ));
            }
            for actor in &node.members {
                if !homeless.remove(actor.as_str()) {
                    return Err(format!(
                        "logical node {path} has actor {actor:?}, which is not new or belongs to another"
                    ));
                }
            }
        }
        if let Some(actor) = homeless.iter().min() {
            return Err(format!("actor {actor:?} has no logical node"));
        }
        for node in &change.nodes {
            if let Some((_, parent)) = node.path.split_last() {
                if !parent.is_empty() && !paths.contains(parent) {
                    let path = node.path.join("/");
                    return Err(format!("logical node parent is missing for {path}"));
                }
            }
        }
        Ok(())
    }
}

fn describe(port: &Port) -> String {
    format!("{:?} of actor {:?}", port.wire, port.actor)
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

/// Checks ports and steps against a graph and what is added to it.
struct Checker<'a> {
    graph: &'a Graph,
    new: HashMap<&'a str, &'a ActorSpec>,
    /// The types whose id is known to be theirs, by that id.
    known: HashMap<&'a str, &'a Type>,
}

impl<'a> Checker<'a> {
    fn new(graph: &'a Graph, change: &'a Modification) -> Result<Self, String> {
        let mut checker = Self {
            graph,
            new: HashMap::new(),
            known: HashMap::new(),
        };
        for actor in &change.actors {
            checker.new.insert(&actor.id, actor);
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

    fn actor(&self, id: &str) -> Result<&'a ActorSpec, String> {
        let old = || self.graph.actors.get(id).map(Arc::as_ref);
        let actor = self.new.get(id).copied().or_else(old);
        actor.ok_or_else(|| format!("unknown actor {id:?}"))
    }

    fn check_route(&self, route: &Route) -> Result<(), String> {
        self.check_output(&route.from)?;
        self.check_input(&route.to)?;
        self.check_steps(
            &route.from.ty,
            &route.transforms,
            &route.to.ty,
            &describe(&route.to),
        )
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

    fn check_steps(
        &self,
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
