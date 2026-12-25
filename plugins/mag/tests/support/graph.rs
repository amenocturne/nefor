//! Programs put together by hand, for graphs no workflow of the library has.

use serde_json::{json, Map, Value};

pub(crate) const IN: &str = "work.In";
pub(crate) const OUT: &str = "work.Out";
pub(crate) const MID: &str = "work.Mid";

/// Node types that take and say values of any type. The test does their work,
/// which comes as `test.work`.
pub(crate) fn workers() -> Vec<Value> {
    let worker = |name: &str, template: Value| {
        let mut declaration = json!({
            "name": name, "run": {"send": "test.work"}, "signals": ["update"],
            "params": {"label": "string?", "fixed": "bool?", "peer": "string?", "peers": "table?"},
            "inputs": {"input": IN}, "outputs": [OUT, MID, "mag.Unit"],
            "approval": {"noun": "test node", "permission": {"kind": "noop"},
                "judge": {"kind": "noop"}, "cancel": {"kind": "noop"}},
        });
        if !template.is_null() {
            declaration["template"] = template;
        }
        declaration
    };
    let peers = json!({"relocations": [
        {"path": ["peer"], "shape": "actor_id"},
        {"path": ["peers"], "shape": "actor_id_list", "optional": true},
    ]});
    let fixed = json!({"relocations": [], "parameter_equals": {"fixed": false}});
    vec![
        worker("worker", Value::Null),
        worker("grown", json!({"relocations": []})),
        worker("linked", peers),
        worker("fixed", fixed),
    ]
}

pub(crate) fn primitive(name: &str) -> Value {
    json!({"kind": "primitive", "name": name})
}

pub(crate) fn string() -> Value {
    primitive("String")
}

pub(crate) fn int() -> Value {
    primitive("Int")
}

pub(crate) fn product(items: &[Value]) -> Value {
    json!({"kind": "product", "items": items})
}

/// `Left(String) | Right(Int)`.
pub(crate) fn either() -> Value {
    json!({"kind": "adt", "name": "test.Either", "arguments": [], "constructors": [
        {"name": "Left", "payload": string()}, {"name": "Right", "payload": int()}]})
}

pub(crate) fn type_id(ty: &Value) -> String {
    let ty = mag::json::concrete_type_from_json(ty).unwrap();
    ty.stable_id().to_string()
}

pub(crate) fn port(actor: &str, wire: &str, ty: &Value) -> Value {
    port_at(
        json!({"constructor": "ActorEndpoint", "value": {"id": actor}}),
        wire,
        ty,
    )
}

/// The port of an actor a template makes.
pub(crate) fn slot_port(slot: &str, wire: &str, ty: &Value) -> Value {
    port_at(
        json!({"constructor": "LocalActorRef", "value": {"slot": slot}}),
        wire,
        ty,
    )
}

fn port_at(endpoint: Value, wire: &str, ty: &Value) -> Value {
    json!({"endpoint": endpoint, "wire": wire, "type": ty, "type_id": type_id(ty)})
}

/// An actor with an input and an output for each of `outputs`.
pub(crate) fn actor(id: &str, factory: &str, input: &Value, outputs: &[(&str, Value)]) -> Value {
    let outputs = outputs.iter().map(|(wire, ty)| port(id, wire, ty));
    json!({"id": id, "factory": format!("nefor.factory.{factory}"), "type_arguments": [],
        "params": packed(json!({})), "input": port(id, IN, input),
        "outputs": outputs.collect::<Vec<_>>()})
}

/// An actor from a string to a string.
pub(crate) fn worker(id: &str) -> Value {
    actor(id, "worker", &string(), &[(OUT, string()), (MID, string())])
}

/// A source of a string.
pub(crate) fn source(id: &str, value: Value) -> Value {
    json!({"id": id, "factory": "nefor.factory.source", "type_arguments": [string()],
        "params": packed(json!({"value": value, "value_type": type_id(&string())})),
        "input": port(id, "mag.Unit", &primitive("Unit")),
        "outputs": [port(id, "nefor.graph.Value", &string())]})
}

/// A value the compiler has wrapped, as it does with those of the author.
pub(crate) fn packed(value: Value) -> Value {
    json!({"$mag": "packed-value", "value": value})
}

pub(crate) fn step(constructor: &str, value: Value) -> Value {
    json!({"constructor": constructor, "value": value})
}

pub(crate) fn assemble(inputs: &[Value], slot: usize, path: Value) -> Value {
    let fields = json!({"inputs": inputs, "output": product(inputs), "slot": slot,
        "path": path, "kind": "product"});
    step("Assemble", fields)
}

pub(crate) fn alternative(step_name: &str, constructor: &str, payload: &Value) -> Value {
    let fields = json!({"owner": either(), "payload": payload, "constructor": constructor});
    step(step_name, fields)
}

pub(crate) fn route(from: &Value, to: &Value, steps: Value) -> Value {
    json!({"id": format!("{from}{to}{steps}"), "from": from, "to": to, "transforms": steps})
}

pub(crate) fn message(to: &Value, value: Value) -> Value {
    message_through(to, &to["type"], json!([]), value)
}

pub(crate) fn message_through(to: &Value, ty: &Value, steps: Value, value: Value) -> Value {
    json!({"to": to, "semantic_type": ty, "semantic_type_id": type_id(ty), "transforms": steps,
        "content": packed(json!({"kind": to["wire"], "value": value}))})
}

/// A graph whose result comes from the first output of its first actor. Every
/// actor has a logical node of its own.
pub(crate) fn program(actors: &[Value], routes: &[Value], messages: &[Value]) -> Value {
    let mut initial = change(actors, routes, messages);
    initial["result"] = result(
        &actors[0]["outputs"][0]["type"],
        &[(&actors[0]["outputs"][0], json!([]))],
    );
    let mut program = json!({"format": "nefor.mag", "version": 4, "kind": "program",
        "program": {"initial": initial, "operations": []}});
    collect_types(&mut program["program"]["initial"]);
    program
}

pub(crate) fn delta(
    actors: &[Value],
    routes: &[Value],
    messages: &[Value],
    kills: &[&str],
) -> Value {
    let mut delta = change(actors, routes, messages);
    delta["kills"] = json!(kills);
    collect_types(&mut delta);
    json!({"format": "nefor.mag", "version": 4, "kind": "delta", "delta": delta})
}

fn change(actors: &[Value], routes: &[Value], messages: &[Value]) -> Value {
    let home = |actor: &Value| json!({"path": [actor["id"]], "members": [actor["id"]]});
    json!({"actors": actors, "routes": routes, "messages": messages, "kills": [],
        "nodes": actors.iter().map(home).collect::<Vec<_>>()})
}

/// A result of type `ty`, from outputs that take these steps to it.
pub(crate) fn result(ty: &Value, leaves: &[(&Value, Value)]) -> Value {
    let leaves = leaves
        .iter()
        .map(|(port, steps)| json!({"port": port, "steps": steps}));
    json!({"from": {"type": ty, "type_id": type_id(ty), "leaves": leaves.collect::<Vec<_>>(),
        "through": []}})
}

pub(crate) fn with_result(mut program: Value, result: Value) -> Value {
    program["program"]["initial"]["result"] = result;
    collect_types(&mut program["program"]["initial"]);
    program
}

pub(crate) fn with_operation(mut program: Value, operation: Value) -> Value {
    let operations = program["program"]["operations"].as_array_mut().unwrap();
    operations.push(operation);
    program
}

/// An operation that has each value of `on` make one actor of the type `factory`
/// from a string to a string, called like the value and fed with it.
pub(crate) fn growing(on: &Value, factory: &str) -> Value {
    let string = string();
    let input = slot_port("slot", IN, &string);
    let expression = |name: &str, fields: Value| step(name, fields);
    let mut template = json!({
        "actors": [{"slot": "slot", "id": "it", "factory": format!("nefor.factory.{factory}"),
            "type_arguments": [], "params": packed(json!({"label": "authored"})),
            "input": input, "outputs": [slot_port("slot", OUT, &string)],
            "parameter_bindings": []}],
        "routes": [],
        "messages": [{"to": input, "transforms": [], "semantic_type": string,
            "semantic_type_id": type_id(&string), "content": step("Expression", json!("it"))}],
        "nodes": [{"path": [step("BoundPathSegment", json!({"value": "it"}))],
            "members": [{"slot": "slot"}]}],
        "actor_reference_relocations": [],
    });
    collect_types(&mut template);
    json!({"id": "grow", "on": on, "captures": {}, "template": template, "expressions": [
        expression("Trigger", json!({"id": "it", "result_type": type_id(&string)}))]})
}

/// Lists the types that ports, messages and steps have, by their ids.
fn collect_types(graph: &mut Value) {
    fn collect(value: &Value, types: &mut Map<String, Value>) {
        if let (Some(id), ty @ Value::Object(_)) = (value["type_id"].as_str(), &value["type"]) {
            types.insert(id.to_owned(), ty.clone());
        }
        if let ty @ Value::Object(_) = &value["semantic_type"] {
            types.insert(type_id(ty), ty.clone());
        }
        match value {
            Value::Object(fields) => fields.values().for_each(|inner| collect(inner, types)),
            Value::Array(items) => items.iter().for_each(|inner| collect(inner, types)),
            _ => {}
        }
    }
    let mut types = Map::new();
    collect(graph, &mut types);
    graph["types"] = Value::Object(types);
}
