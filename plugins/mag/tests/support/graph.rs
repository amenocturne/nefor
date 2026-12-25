//! Programs put together by hand, for graphs no workflow of the library has.

use serde_json::{json, Value};

pub(crate) const IN: &str = "work.In";
pub(crate) const OUT: &str = "work.Out";
pub(crate) const MID: &str = "work.Mid";

/// Node types that take and say values of any type. The test does their work,
/// which comes as `test.work`.
pub(crate) fn workers() -> Vec<Value> {
    vec![json!({
        "name": "worker", "run": {"send": "test.work"}, "signals": ["update"],
        "params": {"label": "string?"},
        "inputs": {"input": IN}, "outputs": [OUT, MID],
        "approval": {"noun": "test node", "permission": {"kind": "noop"},
            "judge": {"kind": "noop"}, "cancel": {"kind": "noop"}},
    })]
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
    json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": actor}},
        "wire": wire, "type": ty, "type_id": type_id(ty)})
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
    json!({"from": from, "to": to, "transforms": steps})
}

pub(crate) fn message(to: &Value, value: Value) -> Value {
    message_through(to, &to["type"], json!([]), value)
}

pub(crate) fn message_through(to: &Value, ty: &Value, steps: Value, value: Value) -> Value {
    json!({"to": to, "semantic_type": ty, "transforms": steps,
        "content": packed(json!({"value": value}))})
}

/// A graph whose result comes from the first output of its first actor. Every
/// actor has a logical node of its own.
pub(crate) fn program(actors: &[Value], routes: &[Value], messages: &[Value]) -> Value {
    let home = |actor: &Value| json!({"path": [actor["id"]], "members": [actor["id"]]});
    let output = &actors[0]["outputs"][0];
    json!({"format": "nefor.mag", "version": 5, "program": {
        "actors": actors, "routes": routes, "messages": messages,
        "nodes": actors.iter().map(home).collect::<Vec<_>>(),
        "result": result(&output["type"], &[(output, json!([]))])}})
}

/// A result of type `ty`, from outputs that take these steps to it.
pub(crate) fn result(ty: &Value, leaves: &[(&Value, Value)]) -> Value {
    let leaves = leaves
        .iter()
        .map(|(port, steps)| json!({"port": port, "steps": steps}));
    json!({"type": ty, "type_id": type_id(ty), "leaves": leaves.collect::<Vec<_>>(), "through": []})
}

pub(crate) fn with_result(mut program: Value, result: Value) -> Value {
    program["program"]["result"] = result;
    program
}
