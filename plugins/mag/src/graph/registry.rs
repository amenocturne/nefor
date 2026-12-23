//! Node declarations: their validation, the contracts the compiler consumes,
//! and the check that a compiled actor specializes its factory.
//!
//! A declaration is plain data: its name, params schema, input shapes, output
//! tags, type scheme, template rules and approval meaning. Nothing here runs a
//! node. The registry maps each name, and each qualified identity
//! (`nefor.factory.<name>` unless the declaration names one), to its
//! declaration.
//!
//! Input shapes are kept as declared: a tag string fires per message, a list
//! of tags fires on any of them, and `{product = [...]}` fires when every part
//! is in.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value};

use super::plain::{dense, is_table, items, lua_tostring, quote, text};
use super::semantic;
use super::type_node;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RegistryError {
    #[error("{0}")]
    Declaration(String),
    #[error("expected a list of declarations: {0}")]
    Nodes(String),
    #[error("failed to register factory '{name}': {error}")]
    Registration { name: String, error: String },
}

#[derive(Debug, Default)]
pub(crate) struct Registry {
    factories: BTreeMap<String, Value>,
    identities: HashMap<String, String>,
}

impl Registry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The registry the plugin serves with the example config.
    #[cfg(test)]
    pub(crate) fn example() -> Result<Self, RegistryError> {
        Self::from_json(include_str!(
            "../../../../examples/nefor-agent/nodes/declarations.json"
        ))
    }

    /// The example registry plus the nodes only tests use.
    #[cfg(test)]
    pub(crate) fn testing() -> Result<Self, RegistryError> {
        let mut registry = Self::example()?;
        registry.extend(include_str!("../../tests/fixtures/test-nodes.json"))?;
        Ok(registry)
    }

    /// The structural nodes the runtime runs itself, then each declaration
    /// of `json`.
    pub(crate) fn from_json(json: &str) -> Result<Self, RegistryError> {
        let mut registry = Self::new();
        registry.extend(super::structural::DECLARATIONS)?;
        registry.extend(json)?;
        Ok(registry)
    }

    /// Registers each declaration of a JSON list.
    fn extend(&mut self, json: &str) -> Result<(), RegistryError> {
        let declarations: Vec<Value> =
            serde_json::from_str(json).map_err(|error| RegistryError::Nodes(error.to_string()))?;
        for declaration in declarations {
            let name = lua_tostring(declaration.get("name"));
            self.register(declaration)
                .map_err(|error| RegistryError::Registration {
                    name,
                    error: error.to_string(),
                })?;
        }
        Ok(())
    }

    /// Registers a declaration. A name and an identity are each claimed once.
    /// Returns the registered declaration, identity filled in.
    pub(crate) fn register(&mut self, declaration: Value) -> Result<Value, RegistryError> {
        validate_declaration(&declaration).map_err(RegistryError::Declaration)?;
        let Value::Object(mut declaration) = declaration else {
            return Err(RegistryError::Declaration(
                "declaration must be a table".into(),
            ));
        };
        let name = lua_tostring(declaration.get("name"));
        if self.factories.contains_key(&name) {
            return Err(RegistryError::Declaration(format!(
                "factory {} already registered",
                quote(&name)
            )));
        }
        let identity = match declaration.get("identity") {
            Some(identity) => identity.clone(),
            None => Value::String(format!("nefor.factory.{name}")),
        };
        let Some(identity) = identity
            .as_str()
            .filter(|identity| !identity.is_empty() && identity.contains('.'))
        else {
            return Err(RegistryError::Declaration(format!(
                "factory {}: identity must be a qualified symbol",
                quote(&name)
            )));
        };
        if self.identities.contains_key(identity) {
            return Err(RegistryError::Declaration(format!(
                "factory identity {} already registered",
                quote(identity)
            )));
        }
        let identity = identity.to_owned();
        declaration.insert("identity".into(), Value::String(identity.clone()));
        let declaration = Value::Object(declaration);
        self.factories.insert(name.clone(), declaration.clone());
        self.identities.insert(identity, name);
        Ok(declaration)
    }

    /// The declaration registered under `name`, or under the identity `name`.
    pub(crate) fn declaration(&self, name: &str) -> Option<&Value> {
        self.factories.get(name).or_else(|| {
            self.identities
                .get(name)
                .and_then(|name| self.factories.get(name))
        })
    }

    /// The event kind for work performed outside the embedded host.
    pub(crate) fn send(&self, factory: &str) -> Option<&str> {
        self.declaration(factory)?.get("run")?.get("send")?.as_str()
    }

    pub(crate) fn accepts_signal(&self, factory: &str, name: &str) -> bool {
        items(self.declaration(factory).and_then(|d| d.get("signals")))
            .iter()
            .any(|signal| signal == name)
    }

    /// The registered names, sorted.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.factories.keys().map(String::as_str)
    }

    /// The serializable contracts the compiler consumes, one per factory in
    /// name order, with every object's keys sorted. Compile-cache identity
    /// includes these bytes, so their shape must not drift.
    pub(crate) fn contracts(&self) -> Value {
        let mut out = Vec::new();
        for (name, declaration) in &self.factories {
            let mut input_tags = BTreeSet::new();
            for input_shape in object_values(declaration.get("inputs")) {
                input_tags.extend(shape_tags(input_shape).into_iter().map(str::to_owned));
            }
            let mut type_scheme = Map::new();
            type_scheme.insert(
                "variables".into(),
                array_copy(declaration.get("type_variables")),
            );
            type_scheme.insert(
                "inputs".into(),
                declaration.get("inputs").cloned().unwrap_or(Value::Null),
            );
            type_scheme.insert(
                "input_tags".into(),
                Value::Array(input_tags.into_iter().map(Value::String).collect()),
            );
            type_scheme.insert("outputs".into(), array_copy(declaration.get("outputs")));
            if let Some(semantic) = declaration.get("semantic") {
                type_scheme.insert("semantic".into(), semantic.clone());
            }
            let mut contract = Map::new();
            contract.insert(
                "identity".into(),
                declaration.get("identity").cloned().unwrap_or(Value::Null),
            );
            contract.insert("implementation".into(), Value::String(name.clone()));
            contract.insert(
                "params".into(),
                declaration
                    .get("params")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new())),
            );
            if let Some(template) = declaration.get("template") {
                contract.insert("template".into(), template.clone());
            }
            contract.insert("type_scheme".into(), Value::Object(type_scheme));
            contract.insert("signals".into(), array_copy(declaration.get("signals")));
            out.push(Value::Object(contract));
        }
        let mut contracts = Value::Array(out);
        contracts.sort_all_objects();
        contracts
    }

    /// What each factory's nodes mean for approval, keyed by identity: the
    /// declarations' own `approval` data, for whoever approves a workflow
    /// before it runs.
    pub(crate) fn approvals(&self) -> Value {
        let mut out = Map::new();
        for declaration in self.factories.values() {
            if let (Some(identity), Some(approval)) = (
                declaration.get("identity").and_then(Value::as_str),
                declaration.get("approval"),
            ) {
                out.insert(identity.to_owned(), approval.clone());
            }
        }
        let mut approvals = Value::Object(out);
        approvals.sort_all_objects();
        approvals
    }

    /// Checks each actor of `modification` against its factory: the factory
    /// exists, the type arguments specialize it, and the actor's semantic
    /// input, outputs and typed params are the specialized ones. With `types`,
    /// every endpoint must also name a declared descriptor. Routes, transforms
    /// and input coverage are topology's to check.
    pub(crate) fn validate_modification(&self, modification: &Value) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let actors = items(modification.get("actors"));
        if let Some(declarations) = modification.get("types") {
            if let Err(error) = semantic::validate_declarations(declarations) {
                errors.push(format!(
                    "modification semantic declarations are invalid: {error}"
                ));
            }
            let mut reference = |kind: Option<&Value>, id: Option<&Value>, label: String| {
                let declared = id
                    .and_then(Value::as_str)
                    .and_then(|id| declarations.as_object().and_then(|types| types.get(id)));
                let valid = kind.is_some_and(is_table)
                    && declared.is_some_and(|declared| type_node::equal(Some(declared), kind));
                if !valid {
                    errors.push(format!(
                        "{label}: semantic descriptor identity is absent or mismatched"
                    ));
                }
            };
            for actor in actors {
                let label = quote(&lua_tostring(actor.get("id")));
                let input = actor.get("input").filter(|input| is_table(input));
                reference(
                    input.and_then(|input| input.get("type")),
                    input.and_then(|input| input.get("type_id")),
                    format!("actor {label} input"),
                );
                for (index, output) in items(actor.get("outputs")).iter().enumerate() {
                    let output = Some(output).filter(|output| is_table(output));
                    reference(
                        output.and_then(|output| output.get("type")),
                        output.and_then(|output| output.get("type_id")),
                        format!("actor {label} output {}", index + 1),
                    );
                }
            }
            for (index, message) in items(modification.get("messages")).iter().enumerate() {
                reference(
                    message.get("semantic_type"),
                    message.get("semantic_type_id"),
                    format!("message {}", index + 1),
                );
            }
        }
        for spec in actors {
            self.validate_actor(spec, &mut errors);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn validate_actor(&self, spec: &Value, errors: &mut Vec<String>) {
        let id = quote(&lua_tostring(spec.get("id")));
        let factory = spec.get("factory").and_then(Value::as_str);
        let Some(declaration) = factory.and_then(|factory| self.declaration(factory)) else {
            errors.push(format!(
                "actor {id}: unknown factory {}",
                quote(&lua_tostring(spec.get("factory")))
            ));
            return;
        };
        let factory = factory.unwrap_or_default();
        let variables = string_items(declaration.get("type_variables"));
        let type_arguments = spec.get("type_arguments").unwrap_or(&Value::Null);
        if !dense(type_arguments) {
            errors.push(format!("actor {id}: type_arguments must be a dense list"));
            return;
        }
        let arguments = items(Some(type_arguments));
        if arguments.len() != variables.len() {
            errors.push(format!(
                "actor {id}: factory {} expects {} type argument(s), got {}",
                quote(factory),
                variables.len(),
                arguments.len()
            ));
            return;
        }
        let mut bindings = Map::new();
        for (index, (variable, argument)) in variables.iter().zip(arguments).enumerate() {
            bindings.insert((*variable).to_owned(), argument.clone());
            if let Err(error) = type_node::validate(argument, None) {
                errors.push(format!("actor {id}: type argument {}: {error}", index + 1));
            }
        }
        let Some(semantic) = declaration.get("semantic") else {
            return;
        };
        let input = spec.get("input").filter(|input| is_table(input));
        let mut expected_input = None;
        for declared in items(semantic.get("inputs")) {
            if let Some(input) = input {
                if declared.get("wire") == input.get("wire") {
                    expected_input = declared
                        .get("type")
                        .and_then(|scheme| type_node::substitute(scheme, &bindings));
                }
            }
        }
        let input_matches = expected_input.as_ref().is_some_and(|expected| {
            type_node::equal(input.and_then(|input| input.get("type")), Some(expected))
        });
        if !input_matches {
            errors.push(format!(
                "actor {id}: semantic input wire has the wrong type"
            ));
        }
        let mut expected: Vec<(String, Option<Value>, bool)> = Vec::new();
        for declared in items(semantic.get("outputs")) {
            let wire = lua_tostring(declared.get("wire"));
            let scheme = declared
                .get("type")
                .and_then(|scheme| type_node::substitute(scheme, &bindings));
            let required = declared.get("required") != Some(&Value::Bool(false));
            match expected.iter_mut().find(|(known, _, _)| *known == wire) {
                Some(entry) => *entry = (wire, scheme, required),
                None => expected.push((wire, scheme, required)),
            }
        }
        for output in items(spec.get("outputs")) {
            let wire = output.get("wire").and_then(Value::as_str);
            let position = wire.and_then(|wire| {
                expected.iter().position(|(known, scheme, _)| {
                    known == wire && type_node::equal(scheme.as_ref(), output.get("type"))
                })
            });
            match position {
                Some(position) => {
                    expected.remove(position);
                }
                None => errors.push(format!(
                    "actor {id}: undeclared semantic output wire {}",
                    quote(&lua_tostring(output.get("wire")))
                )),
            }
        }
        for (wire, _, required) in &expected {
            if *required {
                errors.push(format!(
                    "actor {id}: semantic output for wire {} is missing",
                    quote(wire)
                ));
            }
        }
        for (name, scheme) in object_entries(semantic.get("params")) {
            let expected_type = type_node::substitute(scheme, &bindings);
            let params = spec.get("params").filter(|params| is_table(params));
            let matches = params
                .is_some_and(|params| type_node::equal(params.get(name), expected_type.as_ref()));
            if !matches {
                errors.push(format!(
                    "actor {id}: semantic param {} has the wrong type descriptor",
                    quote(name)
                ));
            }
        }
    }
}

fn object_values(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    object_entries(value).map(|(_, value)| value)
}

fn object_entries(value: Option<&Value>) -> impl Iterator<Item = (&str, &Value)> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(key, value)| (key.as_str(), value))
}

fn string_items(value: Option<&Value>) -> Vec<&str> {
    items(value).iter().filter_map(Value::as_str).collect()
}

/// A list's items as a JSON array, empty for anything else.
fn array_copy(value: Option<&Value>) -> Value {
    Value::Array(items(value).to_vec())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapeKind {
    Single,
    Union,
    Product,
}

fn classify(shape: &Value) -> Result<ShapeKind, &'static str> {
    match shape {
        Value::String(_) => Ok(ShapeKind::Single),
        Value::Object(fields) if fields.contains_key("product") => match fields.get("product") {
            Some(Value::Array(parts)) if !parts.is_empty() => Ok(ShapeKind::Product),
            _ => Err("product shape must carry a non-empty component list"),
        },
        Value::Array(tags) if !tags.is_empty() => Ok(ShapeKind::Union),
        Value::Array(_) | Value::Object(_) => {
            Err("empty table is neither a union nor a product shape")
        }
        _ => Err("shape must be a string (single), a list (union), or { product = {...} }"),
    }
}

/// The tags a shape mentions: the tag of a single, the variants of a union,
/// the parts of a product.
fn shape_tags(shape: &Value) -> Vec<&str> {
    match classify(shape) {
        Ok(ShapeKind::Single) => shape.as_str().into_iter().collect(),
        Ok(ShapeKind::Union) => string_items(Some(shape)),
        Ok(ShapeKind::Product) => string_items(shape.get("product")),
        Err(_) => Vec::new(),
    }
}

fn validate_declaration(declaration: &Value) -> Result<(), String> {
    if !is_table(declaration) {
        return Err("declaration must be a table".into());
    }
    if text(declaration.get("name")).is_none() {
        return Err("declaration.name must be a non-empty string".into());
    }
    if declaration
        .get("run")
        .is_some_and(|run| text(run.get("send")).is_none())
    {
        return Err("declaration.run.send must be a non-empty string".into());
    }
    let params = declaration.get("params");
    if params.is_some_and(|params| !is_table(params)) {
        return Err("declaration.params must be a table (params schema)".into());
    }
    let empty = Value::Object(Map::new());
    let params = params.unwrap_or(&empty);
    if let Some(problem) = approval_problem(declaration.get("approval"), params) {
        return Err(format!("declaration.approval: {problem}"));
    }
    if let Some(template) = declaration.get("template") {
        validate_template(template, params)?;
    }

    let Some(inputs) = declaration.get("inputs").filter(|inputs| is_table(inputs)) else {
        return Err("declaration.inputs must be a table of named input shapes".into());
    };
    for (port, shape) in table_entries(inputs) {
        classify(shape).map_err(|error| format!("input port {}: {error}", quote(&port)))?;
        let non_string = match shape {
            Value::Array(tags) => tags.iter().any(|tag| !tag.is_string()),
            Value::Object(fields) => items(fields.get("product"))
                .iter()
                .any(|tag| !tag.is_string()),
            _ => false,
        };
        if non_string {
            return Err(format!(
                "input port {}: shape tags must be strings",
                quote(&port)
            ));
        }
    }

    let Some(outputs) = declaration
        .get("outputs")
        .filter(|outputs| is_table(outputs))
    else {
        return Err("declaration.outputs must be a list of output tags".into());
    };
    if items(Some(outputs))
        .iter()
        .any(|tag| text(Some(tag)).is_none())
    {
        return Err("declaration.outputs entries must be non-empty tag strings".into());
    }

    let type_variables = declaration.get("type_variables");
    if let Some(variables) = type_variables {
        if !is_table(variables) {
            return Err("declaration.type_variables must be a list of names".into());
        }
        let mut seen = HashSet::new();
        for variable in items(Some(variables)) {
            let Some(variable) = text(Some(variable)) else {
                return Err("declaration.type_variables entries must be non-empty strings".into());
            };
            if !seen.insert(variable) {
                return Err(format!("duplicate type variable {}", quote(variable)));
            }
        }
    }

    if let Some(semantic) = declaration.get("semantic") {
        validate_semantic(declaration, semantic, params)?;
    } else if !items(type_variables).is_empty() {
        return Err("generic declaration requires a semantic endpoint scheme".into());
    }

    if let Some(signals) = declaration.get("signals") {
        if !is_table(signals) {
            return Err("declaration.signals must be a list of signal names".into());
        }
        if items(Some(signals))
            .iter()
            .any(|signal| text(Some(signal)).is_none())
        {
            return Err("declaration.signals entries must be non-empty strings".into());
        }
    }
    Ok(())
}

/// A table's entries with Lua keys: object fields by name, list items by
/// their 1-based index.
fn table_entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.clone(), value))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, value)| ((index + 1).to_string(), value))
            .collect(),
        _ => Vec::new(),
    }
}

fn validate_template(template: &Value, params: &Value) -> Result<(), String> {
    let relocations = template.get("relocations");
    if !is_table(template) || !relocations.is_some_and(dense) {
        return Err("declaration.template must contain a dense relocations list".into());
    }
    for (index, relocation) in items(relocations).iter().enumerate() {
        let index = index + 1;
        let path = relocation.get("path");
        let optional = relocation.get("optional");
        let shape = relocation.get("shape").and_then(Value::as_str);
        let well_formed = is_table(relocation)
            && path.is_some_and(dense)
            && !items(path).is_empty()
            && optional.is_none_or(Value::is_boolean)
            && matches!(shape, Some("actor_id" | "actor_id_list"));
        if !well_formed {
            return Err(format!(
                "declaration.template.relocations[{index}] is malformed"
            ));
        }
        if items(path).iter().any(|part| text(Some(part)).is_none()) {
            return Err(format!(
                "declaration.template.relocations[{index}] path is malformed"
            ));
        }
        for (key, _) in table_entries(relocation) {
            if !matches!(key.as_str(), "path" | "shape" | "optional") {
                return Err(format!(
                    "declaration.template.relocations[{index}] has unknown field {key}"
                ));
            }
        }
    }
    if let Some(equals) = template.get("parameter_equals") {
        if !is_table(equals) {
            return Err("declaration.template.parameter_equals must be an object".into());
        }
        for (key, value) in table_entries(equals) {
            let declared = !key.is_empty() && params.get(&key).is_some_and(lua_truthy);
            let scalar = matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_));
            if !declared || !scalar || equals.is_array() {
                return Err(
                    "declaration.template.parameter_equals must name declared scalar parameters"
                        .into(),
                );
            }
        }
    }
    for (key, _) in table_entries(template) {
        if key != "relocations" && key != "parameter_equals" {
            return Err(format!("declaration.template has unknown field {key}"));
        }
    }
    Ok(())
}

fn lua_truthy(value: &Value) -> bool {
    !matches!(value, Value::Bool(false))
}

fn validate_semantic(declaration: &Value, semantic: &Value, params: &Value) -> Result<(), String> {
    let variables = string_items(declaration.get("type_variables"));
    let tables = ["input", "output", "inputs", "outputs"]
        .iter()
        .all(|key| semantic.get(key).is_some_and(is_table));
    if !is_table(semantic) || !tables {
        return Err(
            "declaration.semantic must contain input/output schemes and endpoint pairs".into(),
        );
    }
    type_node::validate(&semantic["input"], Some(&variables))
        .map_err(|error| format!("semantic input scheme: {error}"))?;
    type_node::validate(&semantic["output"], Some(&variables))
        .map_err(|error| format!("semantic output scheme: {error}"))?;
    let semantic_inputs = endpoint_wires(&semantic["inputs"], &variables, "input")?;
    let semantic_outputs = endpoint_wires(&semantic["outputs"], &variables, "output")?;
    if let Some(typed_params) = semantic.get("params") {
        if !is_table(typed_params) {
            return Err("semantic params must map parameter names to type schemes".into());
        }
        for (name, scheme) in table_entries(typed_params) {
            let declared = typed_params.is_object() && params.get(&name).is_some_and(lua_truthy);
            if !declared {
                return Err("semantic param names must identify declared factory params".into());
            }
            type_node::validate(scheme, Some(&variables))
                .map_err(|error| format!("semantic param {name}: {error}"))?;
        }
    }

    let mut runtime_inputs = HashSet::new();
    for input_shape in object_values(declaration.get("inputs")) {
        runtime_inputs.extend(shape_tags(input_shape));
    }
    let mut runtime_outputs = HashSet::new();
    for wire in string_items(declaration.get("outputs")) {
        if !runtime_outputs.insert(wire) {
            return Err(format!("duplicate runtime wire {wire}"));
        }
    }
    if runtime_inputs != semantic_inputs {
        return Err("semantic input wires must exactly match runtime input tags".into());
    }
    if runtime_outputs != semantic_outputs {
        return Err("semantic output wires must exactly match runtime output tags".into());
    }
    Ok(())
}

fn endpoint_wires<'a>(
    endpoints: &'a Value,
    variables: &[&str],
    direction: &str,
) -> Result<HashSet<&'a str>, String> {
    let mut seen = HashSet::new();
    for (index, endpoint) in items(Some(endpoints)).iter().enumerate() {
        let wire = endpoint.get("wire").and_then(Value::as_str);
        let Some(wire) = wire.filter(|wire| !seen.contains(wire)) else {
            return Err(format!(
                "semantic {direction}s need unique {{wire,type}} entries"
            ));
        };
        seen.insert(wire);
        type_node::validate(
            endpoint.get("type").unwrap_or(&Value::Null),
            Some(variables),
        )
        .map_err(|error| format!("semantic {direction} {}: {error}", index + 1))?;
    }
    Ok(seen)
}

fn exact(value: &Value, fields: &[&str]) -> bool {
    match value {
        Value::Object(object) => {
            object.keys().all(|key| fields.contains(&key.as_str()))
                && fields.iter().all(|field| object.contains_key(*field))
        }
        Value::Array(items) => items.is_empty() && fields.is_empty(),
        _ => false,
    }
}

fn noop(value: Option<&Value>) -> bool {
    value.is_some_and(|value| {
        exact(value, &["kind"]) && value.get("kind").and_then(Value::as_str) == Some("noop")
    })
}

fn is_policy(value: Option<&Value>) -> bool {
    matches!(value.and_then(Value::as_str), Some("ReadOnly" | "Default"))
}

/// Whether `[result, reason?]` is a valid tool-approval decision.
fn decision(value: &Value) -> bool {
    let Value::Array(parts) = value else {
        return false;
    };
    if parts.is_empty() || parts.len() > 2 {
        return false;
    }
    let result = parts[0].as_str();
    let reason = parts.get(1);
    match result {
        Some("safe") => reason.is_none_or(Value::is_string),
        Some("unsure" | "denied") => text(reason).is_some(),
        _ => false,
    }
}

/// The problem with a factory's approval contract, or `None` when it is
/// well formed. Every parameter the contract names must be declared.
fn approval_problem(contract: Option<&Value>, params: &Value) -> Option<String> {
    let well_formed = contract.is_some_and(|contract| {
        exact(contract, &["noun", "permission", "judge", "cancel"])
            && text(contract.get("noun")).is_some()
    });
    let Some(contract) = contract.filter(|_| well_formed) else {
        return Some("must contain noun, permission, judge and cancel".into());
    };
    let declared = |name: Option<&Value>| text(name).is_some_and(|name| params.get(name).is_some());
    let permission = &contract["permission"];
    if !noop(Some(permission)) {
        if !is_table(permission) {
            return Some("permission must be an object".into());
        }
        match permission.get("kind").and_then(Value::as_str) {
            Some("minimum") => {
                if !exact(permission, &["kind", "policy", "reason"])
                    || !is_policy(permission.get("policy"))
                    || text(permission.get("reason")).is_none()
                {
                    return Some("minimum permission needs a valid policy and reason".into());
                }
            }
            Some("agent") => {
                if !exact(permission, &["kind", "parameter"])
                    || !declared(permission.get("parameter"))
                {
                    return Some("agent permission needs a declared policy parameter".into());
                }
            }
            _ => return Some("permission must be noop, minimum or agent".into()),
        }
    }
    let judge = &contract["judge"];
    if !noop(Some(judge)) {
        let arguments = judge.get("arguments");
        let runtime_bound = judge.get("runtime_bound");
        let well_formed = exact(
            judge,
            &["kind", "tool", "arguments", "shown", "runtime_bound"],
        ) && judge.get("kind").and_then(Value::as_str) == Some("capability")
            && text(judge.get("tool")).is_some()
            && declared(judge.get("shown"))
            && arguments.is_some_and(dense)
            && !items(arguments).is_empty()
            && runtime_bound.is_some_and(is_table);
        if !well_formed {
            return Some(
                "judge must be noop or a capability with tool, arguments, shown and runtime_bound"
                    .into(),
            );
        }
        let bound = |name: &str| runtime_bound.and_then(|bound| bound.get(name));
        let mut seen = HashSet::new();
        for name in items(arguments) {
            let distinct = name.as_str().is_some_and(|name| seen.insert(name));
            if !declared(Some(name)) || !distinct || name.as_str().and_then(bound).is_none() {
                return Some(
                    "judge.arguments must list distinct declared parameters with runtime_bound meanings"
                        .into(),
                );
            }
        }
        for (name, meaning) in runtime_bound.map(table_entries).unwrap_or_default() {
            let declared_name = runtime_bound.is_some_and(Value::is_object)
                && !name.is_empty()
                && params.get(&name).is_some();
            if !declared_name || (meaning.as_str() != Some("ignored") && !decision(meaning)) {
                return Some(
                    "judge.runtime_bound must map declared parameters to ignored or a valid decision"
                        .into(),
                );
            }
        }
        for (name, _) in table_entries(params) {
            if bound(&name).is_none() {
                return Some(format!("judge.runtime_bound does not define param {name}"));
            }
        }
    }
    if !noop(contract.get("cancel")) {
        return Some("cancel must be an explicit noop; routing owns wire cancel".into());
    }
    None
}

#[cfg(test)]
mod tests;
