//! The node types workflows are made of: those the config declares in the file
//! given with `--nodes`, and the structural ones this program runs itself.
//!
//! A declaration is data. The compiler gets part of it as the type's contract,
//! whoever approves a workflow gets its `approval`, and an actor in a program
//! has to match it.

mod approval;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

use crate::program::{ActorSpec, RelocationShape};
use crate::structural::{self, Structural};
use crate::types::Type;

#[derive(Debug)]
pub(crate) struct NodeTypes {
    by_name: BTreeMap<String, Arc<NodeType>>,
    /// Programs name a type by its identity.
    by_identity: HashMap<String, Arc<NodeType>>,
}

#[derive(Debug)]
pub(crate) struct NodeType {
    pub(crate) work: Work,
    declaration: Declaration,
    identity: String,
    contract: Value,
}

/// Who does the work of a node.
#[derive(Debug)]
pub(crate) enum Work {
    /// Whoever in the config takes messages of this kind.
    Config(String),
    Structural(Structural),
}

#[derive(Debug, Deserialize)]
struct Declaration {
    name: String,
    identity: Option<String>,
    run: Option<RunBy>,
    #[serde(default = "no_params")]
    params: Value,
    inputs: BTreeMap<String, InputShape>,
    outputs: Vec<String>,
    #[serde(default, deserialize_with = "list")]
    type_variables: Vec<String>,
    #[serde(default, deserialize_with = "list")]
    signals: Vec<String>,
    semantic: Option<Ports>,
    template: Option<TemplateRules>,
    approval: approval::Approval,
}

#[derive(Debug, Deserialize)]
struct RunBy {
    send: String,
}

/// The wires an input takes. How often it fires is a matter of its type alone.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum InputShape {
    One(String),
    Any(Vec<String>),
    All { product: Vec<String> },
}

impl InputShape {
    fn wires(&self) -> &[String] {
        match self {
            Self::One(wire) => std::slice::from_ref(wire),
            Self::Any(wires) | Self::All { product: wires } => wires,
        }
    }
}

/// The type on each wire: MAG's JSON for types, where
/// `{"kind": "variable", "name": ...}` stands for a type argument.
#[derive(Debug, Deserialize)]
struct Ports {
    inputs: Vec<DeclaredPort>,
    outputs: Vec<DeclaredPort>,
}

#[derive(Debug, Deserialize)]
struct DeclaredPort {
    wire: String,
    r#type: Value,
    #[serde(default = "yes")]
    required: bool,
}

/// What an operation may do with a node type in its template.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TemplateRules {
    /// The params that name other actors.
    #[serde(deserialize_with = "list")]
    pub(crate) relocations: Vec<RelocationRule>,
    /// Params that must have this value.
    #[serde(default)]
    pub(crate) parameter_equals: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RelocationRule {
    pub(crate) path: Vec<String>,
    pub(crate) shape: RelocationShape,
    #[serde(default)]
    pub(crate) optional: bool,
}

fn yes() -> bool {
    true
}

fn no_params() -> Value {
    json!({})
}

/// A list. An empty one may also be `{}`, as Lua writes it.
fn list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(input: D) -> Result<Vec<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum List<T> {
        Items(Vec<T>),
        Empty {},
    }
    Ok(match List::deserialize(input)? {
        List::Items(items) => items,
        List::Empty {} => Vec::new(),
    })
}

impl NodeTypes {
    /// The structural node types, then each declaration in `json`.
    pub(crate) fn read(json: &str) -> Result<Self, String> {
        let mut types = Self {
            by_name: BTreeMap::new(),
            by_identity: HashMap::new(),
        };
        types.declare_all(structural::DECLARATIONS)?;
        types.declare_all(json)?;
        Ok(types)
    }

    fn declare_all(&mut self, json: &str) -> Result<(), String> {
        let declarations: Vec<Value> = serde_json::from_str(json)
            .map_err(|error| format!("expected a list of declarations: {error}"))?;
        for declaration in declarations {
            let name = declaration["name"].as_str().unwrap_or("nil").to_owned();
            self.declare(declaration)
                .map_err(|error| format!("failed to register factory '{name}': {error}"))?;
        }
        Ok(())
    }

    fn declare(&mut self, declaration: Value) -> Result<(), String> {
        let node = Arc::new(NodeType::read(declaration)?);
        let (name, identity) = (&node.declaration.name, &node.identity);
        if self.by_name.contains_key(name) {
            return Err(format!("factory {name:?} already registered"));
        }
        if self.by_identity.contains_key(identity) {
            return Err(format!("factory identity {identity:?} already registered"));
        }
        self.by_identity.insert(identity.clone(), node.clone());
        self.by_name.insert(name.clone(), node);
        Ok(())
    }

    pub(crate) fn get(&self, identity: &str) -> Option<&Arc<NodeType>> {
        self.by_identity.get(identity)
    }

    /// What the compiler is told about the node types. The key of its cache has
    /// these bytes in it, so equal declarations must give equal ones.
    pub(crate) fn contracts(&self) -> Value {
        let contracts = self.by_name.values().map(|node| node.contract.clone());
        let mut contracts = Value::Array(contracts.collect());
        contracts.sort_all_objects();
        contracts
    }

    /// What the nodes of each type mean for whoever approves a workflow.
    pub(crate) fn approvals(&self) -> Value {
        let approvals: BTreeMap<_, _> = self
            .by_name
            .values()
            .map(|node| (&node.identity, &node.declaration.approval))
            .collect();
        json!(approvals)
    }
}

impl NodeType {
    fn read(json: Value) -> Result<Self, String> {
        let declaration: Declaration =
            serde_path_to_error::deserialize(&json).map_err(|error| error.to_string())?;
        declaration.check()?;
        let identity = match &declaration.identity {
            Some(identity) => identity.clone(),
            None => format!("nefor.factory.{}", declaration.name),
        };
        let work = match (&declaration.run, Structural::named(&declaration.name)) {
            (Some(run), _) if !run.send.is_empty() => Work::Config(run.send.clone()),
            (None, Some(structural)) => Work::Structural(structural),
            _ => return Err("must declare run.send".into()),
        };
        Ok(Self {
            contract: contract(&declaration, &identity, &json),
            work,
            declaration,
            identity,
        })
    }

    /// The input that takes values from `wire`.
    pub(crate) fn input_port(&self, wire: &str) -> Option<&str> {
        let mut inputs = self.declaration.inputs.iter();
        inputs
            .find(|(_, shape)| shape.wires().iter().any(|taken| taken == wire))
            .map(|(port, _)| port.as_str())
    }

    pub(crate) fn takes_signal(&self, name: &str) -> bool {
        self.declaration.signals.iter().any(|signal| signal == name)
    }

    pub(crate) fn template_rules(&self) -> Option<&TemplateRules> {
        self.declaration.template.as_ref()
    }

    /// Whether an actor's ports have the types that this node type gives them
    /// for the actor's type arguments.
    pub(crate) fn check_actor(&self, actor: &ActorSpec, errors: &mut Vec<String>) {
        let id = &actor.id;
        let variables = &self.declaration.type_variables;
        let arguments = &actor.type_arguments;
        if arguments.len() != variables.len() {
            errors.push(format!(
                "actor {id:?}: factory {:?} expects {} type argument(s), got {}",
                actor.factory,
                variables.len(),
                arguments.len()
            ));
            return;
        }
        if self.input_port(&actor.input.wire).is_none() {
            errors.push(format!(
                "actor {id:?}: no input of factory {:?} takes wire {:?}; its wires are {:?}",
                actor.factory,
                actor.input.wire,
                (self.declaration.inputs.values())
                    .flat_map(InputShape::wires)
                    .collect::<Vec<_>>()
            ));
        }
        let Some(ports) = &self.declaration.semantic else {
            return;
        };
        let bound: HashMap<&str, &Type> = variables
            .iter()
            .map(String::as_str)
            .zip(arguments)
            .collect();
        let fits = |declared: &DeclaredPort, wire: &str, ty: &Type| {
            declared.wire == wire && matches(&declared.r#type, ty.json(), &bound)
        };
        let input = &actor.input;
        if !(ports.inputs.iter()).any(|declared| fits(declared, &input.wire, &input.ty)) {
            errors.push(format!(
                "actor {id:?}: semantic input wire has the wrong type"
            ));
        }
        for output in &actor.outputs {
            if !(ports.outputs.iter()).any(|declared| fits(declared, &output.wire, &output.ty)) {
                errors.push(format!(
                    "actor {id:?}: undeclared semantic output wire {:?}",
                    output.wire
                ));
            }
        }
        for declared in ports.outputs.iter().filter(|declared| declared.required) {
            if actor.output(&declared.wire).is_none() {
                errors.push(format!(
                    "actor {id:?}: semantic output for wire {:?} is missing",
                    declared.wire
                ));
            }
        }
    }
}

impl Declaration {
    fn check(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("name must be a non-empty string".into());
        }
        if (self.identity.as_ref()).is_some_and(|identity| !identity.contains('.')) {
            return Err("identity must be a qualified symbol".into());
        }
        self.approval
            .check(&self.params)
            .map_err(|problem| format!("approval: {problem}"))?;
        if let Some(rules) = &self.template {
            let declared = |param: &String| self.params.get(param).is_some();
            if !rules.parameter_equals.keys().all(declared) {
                return Err("template.parameter_equals must name declared parameters".into());
            }
        }
        match &self.semantic {
            Some(ports) => self.check_ports(ports),
            None if self.type_variables.is_empty() => Ok(()),
            None => Err("generic declaration requires a semantic endpoint scheme".into()),
        }
    }

    fn check_ports(&self, ports: &Ports) -> Result<(), String> {
        let inputs = self.inputs.values().flat_map(InputShape::wires);
        if !same_wires(inputs, &ports.inputs) {
            return Err("semantic input wires must exactly match runtime input tags".into());
        }
        if !same_wires(&self.outputs, &ports.outputs) {
            return Err("semantic output wires must exactly match runtime output tags".into());
        }
        for port in ports.inputs.iter().chain(&ports.outputs) {
            if let Some(name) = unbound_variable(&port.r#type, &self.type_variables) {
                return Err(format!(
                    "the type of wire {} has an unresolved variable {name}",
                    port.wire
                ));
            }
        }
        Ok(())
    }
}

fn same_wires<'a>(
    wires: impl IntoIterator<Item = &'a String>,
    declared: &'a [DeclaredPort],
) -> bool {
    let wires: HashSet<&String> = wires.into_iter().collect();
    let typed: HashSet<&String> = declared.iter().map(|port| &port.wire).collect();
    wires == typed && typed.len() == declared.len()
}

fn unbound_variable(scheme: &Value, variables: &[String]) -> Option<String> {
    let inner = |value| unbound_variable(value, variables);
    match scheme {
        Value::Object(fields) if scheme["kind"] == "variable" => {
            let name = fields.get("name").and_then(Value::as_str)?;
            (!variables.iter().any(|variable| variable == name)).then(|| name.to_owned())
        }
        Value::Object(fields) => fields.values().find_map(inner),
        Value::Array(items) => items.iter().find_map(inner),
        _ => None,
    }
}

/// Whether `ty` is what `scheme` says, with each variable standing for the type
/// bound to it. Two nominal types are the same when their names and arguments are.
fn matches(scheme: &Value, ty: &Value, bound: &HashMap<&str, &Type>) -> bool {
    if scheme["kind"] == "variable" {
        let name = scheme["name"].as_str().unwrap_or_default();
        return bound
            .get(name)
            .is_some_and(|argument| argument.json() == ty);
    }
    if scheme["kind"] == "named" || scheme["kind"] == "adt" {
        return scheme["kind"] == ty["kind"]
            && scheme["name"] == ty["name"]
            && matches(&scheme["arguments"], &ty["arguments"], bound);
    }
    match (scheme, ty) {
        (Value::Object(scheme), Value::Object(ty)) => {
            scheme.len() == ty.len()
                && scheme
                    .iter()
                    .all(|(key, inner)| ty.get(key).is_some_and(|ty| matches(inner, ty, bound)))
        }
        (Value::Array(scheme), Value::Array(ty)) => {
            scheme.len() == ty.len()
                && (scheme.iter().zip(ty)).all(|(scheme, ty)| matches(scheme, ty, bound))
        }
        (Value::Object(empty), Value::Array(ty)) => empty.is_empty() && ty.is_empty(),
        _ => scheme == ty,
    }
}

/// The part of a declaration that the compiler gets.
fn contract(declaration: &Declaration, identity: &str, json: &Value) -> Value {
    let input_wires: BTreeSet<&String> = declaration
        .inputs
        .values()
        .flat_map(InputShape::wires)
        .collect();
    let mut type_scheme = json!({
        "variables": declaration.type_variables,
        "inputs": json["inputs"],
        "input_tags": input_wires,
        "outputs": declaration.outputs,
    });
    if let Some(semantic) = json.get("semantic") {
        type_scheme["semantic"] = semantic.clone();
    }
    let mut contract = json!({
        "identity": identity,
        "implementation": declaration.name,
        "params": declaration.params,
        "type_scheme": type_scheme,
        "signals": declaration.signals,
    });
    if let Some(template) = json.get("template") {
        contract["template"] = template.clone();
    }
    contract
}
