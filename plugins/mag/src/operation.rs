//! What an operation adds to the graph when it is triggered: its template, with
//! ids and values that come of the trigger.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use crate::graph::Graph;
use crate::nodes::{NodeType, NodeTypes};
use crate::program::{
    ActorRef, ActorSpec, Expression, InitialMessage, LogicalNode, MessageContent, Modification,
    Operation, PathSegment, Port, Program, RelocationShape, Route, TemplateActor, TemplatePayload,
    TemplatePort,
};
use crate::types::Type;

/// The value of each expression, by its id.
type Values<'a> = HashMap<&'a str, Value>;

/// Whether `operation` can do its work in the graph its program starts with. The
/// template is tried with made-up values of the right types.
pub(crate) fn check(
    operation: &Operation,
    program: &Program,
    graph: &Graph,
    types: &NodeTypes,
) -> Result<(), String> {
    let on = &operation.on;
    let mut outputs = program
        .initial
        .actors
        .iter()
        .flat_map(|actor| &actor.outputs);
    if !outputs.any(|output| output == on) {
        return Err("trigger is not an initial endpoint output".into());
    }
    if program.result.leaves.iter().any(|leaf| leaf.port == *on) {
        return Err("may not bind the result boundary".into());
    }
    let change = instantiate(operation, &sample_values(operation), graph, types)?;
    graph.check(types, &change)
}

fn sample_values(operation: &Operation) -> Values<'_> {
    let (string, int) = (Type::primitive("String"), Type::primitive("Int"));
    let sample = |expression: &Expression| {
        if expression.result_type() == string.id() {
            Value::from(format!("template:{}", expression.id()))
        } else if expression.result_type() == int.id() {
            Value::from(0)
        } else {
            Value::Null
        }
    };
    let expressions = operation.expressions.iter();
    expressions
        .map(|expression| (expression.id(), sample(expression)))
        .collect()
}

/// What `operation` adds for one value of the output it waits for.
pub(crate) fn materialize(
    operation: &Operation,
    trigger: &Value,
    graph: &Graph,
    types: &NodeTypes,
) -> Result<Modification, String> {
    let values = evaluate(operation, trigger)?;
    instantiate(operation, &values, graph, types)
}

fn evaluate<'a>(operation: &'a Operation, trigger: &Value) -> Result<Values<'a>, String> {
    let mut values = Values::new();
    for expression in &operation.expressions {
        let value = match expression {
            Expression::Trigger { .. } => trigger.clone(),
            Expression::Capture { capture, .. } => match operation.captures.get(capture) {
                Some(capture) => capture.value.clone(),
                None => return Err(format!("no captured value {capture}")),
            },
            Expression::Field { record, field, .. } => value_of(&values, record)?
                .get(field)
                .cloned()
                .unwrap_or_default(),
            Expression::IntToDecimalString { value, .. } => {
                value_of(&values, value)?.to_string().into()
            }
            Expression::ConcatStrings { values: parts, .. } => parts
                .iter()
                .map(|part| string_of(&values, part))
                .collect::<Result<String, _>>()?
                .into(),
        };
        values.insert(expression.id(), value);
    }
    Ok(values)
}

fn value_of<'v>(values: &'v Values<'_>, id: &str) -> Result<&'v Value, String> {
    values
        .get(id)
        .ok_or_else(|| format!("no expression {id} before its use"))
}

fn string_of<'v>(values: &'v Values<'_>, id: &str) -> Result<&'v str, String> {
    value_of(values, id)?
        .as_str()
        .ok_or_else(|| format!("expression {id} is not a string"))
}

fn instantiate(
    operation: &Operation,
    values: &Values<'_>,
    graph: &Graph,
    types: &NodeTypes,
) -> Result<Modification, String> {
    let template = &operation.template;
    let mut ids = SlotIds::default();
    for actor in &template.actors {
        ids.add(&actor.slot, string_of(values, &actor.id)?)?;
    }
    let mut change = Modification::default();
    for actor in &template.actors {
        let params = actor_params(operation, actor, values, &ids, types)?;
        change.actors.push(Arc::new(ActorSpec {
            id: ids.of(&actor.slot)?,
            factory: actor.factory.clone(),
            type_arguments: actor.type_arguments.clone(),
            params,
            input: ids.port(&actor.input)?,
            outputs: ids.ports(&actor.outputs)?,
        }));
    }
    for route in &template.routes {
        change.routes.push(Arc::new(Route {
            from: ids.port(&route.from)?,
            to: ids.port(&route.to)?,
            transforms: route.transforms.clone(),
        }));
    }
    for message in &template.messages {
        let content = match &message.content {
            TemplatePayload::Static(content) => content.clone(),
            TemplatePayload::Expression(id) => MessageContent {
                value: value_of(values, id)?.clone(),
            },
        };
        change.messages.push(InitialMessage {
            to: ids.port(&message.to)?,
            transforms: message.transforms.clone(),
            ty: message.ty.clone(),
            content,
        });
    }
    for node in &template.nodes {
        let mut path = Vec::new();
        for segment in &node.path {
            match segment {
                PathSegment::Trigger {} => {
                    let home = graph.home_of(&operation.on.actor);
                    path.extend(home.into_iter().flatten().cloned());
                }
                PathSegment::Fixed { value } => path.push(value.clone()),
                PathSegment::Bound { value } => path.push(string_of(values, value)?.to_owned()),
            }
        }
        let members = node.members.iter().map(|member| ids.of(&member.slot));
        change.nodes.push(LogicalNode {
            path,
            members: members.collect::<Result<_, _>>()?,
        });
    }
    Ok(change)
}

/// The ids the actors of a template got.
#[derive(Default)]
struct SlotIds<'a> {
    by_slot: HashMap<&'a str, String>,
    taken: HashSet<String>,
}

impl<'a> SlotIds<'a> {
    fn add(&mut self, slot: &'a str, id: &str) -> Result<(), String> {
        if id.is_empty() || !self.taken.insert(id.to_owned()) {
            return Err(format!(
                "materialized endpoint id is absent or duplicate {id}"
            ));
        }
        match self.by_slot.insert(slot, id.to_owned()) {
            Some(_) => Err(format!("slot {slot} is duplicate")),
            None => Ok(()),
        }
    }

    fn of(&self, slot: &str) -> Result<String, String> {
        let id = self.by_slot.get(slot).cloned();
        id.ok_or_else(|| format!("names an unknown slot {slot}"))
    }

    fn port(&self, port: &TemplatePort) -> Result<Port, String> {
        Ok(Port {
            actor: match &port.actor {
                ActorRef::Slot(slot) => self.of(slot)?,
                ActorRef::Existing(id) => id.clone(),
            },
            wire: port.wire.clone(),
            ty: port.ty.clone(),
        })
    }

    fn ports(&self, ports: &[TemplatePort]) -> Result<Vec<Port>, String> {
        ports.iter().map(|port| self.port(port)).collect()
    }
}

/// The params of one actor of a template, with the values bound to them and with
/// ids in place of slots. Its node type says which params may name actors, and
/// which ones no template may change.
fn actor_params(
    operation: &Operation,
    actor: &TemplateActor,
    values: &Values<'_>,
    ids: &SlotIds<'_>,
    types: &NodeTypes,
) -> Result<Value, String> {
    let node: &NodeType = types
        .get(&actor.factory)
        .ok_or_else(|| format!("unknown factory {}", actor.factory))?;
    let Some(rules) = node.template_rules() else {
        return Err(format!(
            "actor factory {} does not support templates",
            actor.factory
        ));
    };
    let mut params = actor.params.clone();
    for binding in &actor.parameter_bindings {
        let bound = value_of(values, &binding.value)?;
        let scalar =
            at_path(&mut params, &binding.path).ok_or("invalid scalar parameter binding")?;
        if !(scalar.is_string() && bound.is_string() || scalar.is_i64() && bound.is_i64()) {
            return Err("scalar parameter binding type differs".into());
        }
        *scalar = bound.clone();
    }
    if !(rules.parameter_equals.iter()).all(|(name, value)| params.get(name) == Some(value)) {
        return Err("factory template parameter constraint differs".into());
    }
    let relocations = operation.template.relocations.iter();
    let mut relocations: Vec<_> = relocations
        .filter(|relocation| relocation.actor.slot == actor.slot)
        .collect();
    for rule in &rules.relocations {
        let is_ruled = |relocation: &&crate::program::Relocation| {
            relocation.path == rule.path && relocation.shape == rule.shape
        };
        let listed = relocations.iter().position(is_ruled);
        match (at_path(&mut params, &rule.path), listed) {
            (Some(slots), Some(index)) => {
                relocations.remove(index);
                relocate(slots, rule.shape, ids)?;
            }
            (None, None) if rule.optional => {}
            (None, Some(_)) => return Err("relocation path is absent".into()),
            _ => return Err("missing required factory relocation".into()),
        }
    }
    if !relocations.is_empty() {
        return Err("undeclared or duplicate relocation".into());
    }
    Ok(params)
}

fn at_path<'v>(params: &'v mut Value, path: &[String]) -> Option<&'v mut Value> {
    path.iter()
        .try_fold(params, |value, name| value.get_mut(name))
}

fn relocate(slots: &mut Value, shape: RelocationShape, ids: &SlotIds<'_>) -> Result<(), String> {
    let id_of = |slot: &Value| ids.of(slot.as_str().unwrap_or_default()).map(Value::from);
    let relocated = match (shape, &*slots) {
        (RelocationShape::ActorId, slot) => id_of(slot)?,
        (RelocationShape::ActorIdList, Value::Array(slots)) => {
            slots.iter().map(id_of).collect::<Result<_, _>>()?
        }
        _ => return Err("relocation references are malformed".into()),
    };
    *slots = relocated;
    Ok(())
}
