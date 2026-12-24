use super::*;
use serde_json::json;

fn inert(noun: &str) -> Value {
    json!({"noun": noun, "permission": {"kind": "noop"}, "judge": {"kind": "noop"}, "cancel": {"kind": "noop"}})
}

fn p(name: &str) -> Value {
    json!({"kind": "primitive", "name": name})
}

fn v(name: &str) -> Value {
    json!({"kind": "variable", "name": name})
}

fn n(name: &str) -> Value {
    json!({"kind": "named", "name": name, "arguments": []})
}

fn list(item: Value) -> Value {
    json!({"kind": "list", "item": item})
}

fn errors(result: Result<(), Vec<String>>) -> String {
    result.err().unwrap_or_default().join("; ")
}

#[test]
fn registry_exposes_qualified_serializable_contracts() {
    let mut registry = Registry::new();
    registry
        .register(json!({
            "approval": inert("test node"),
            "name": "example",
            "params": {"count": "int", "owner": "string"},
            "template": {"relocations": [{"path": ["owner"], "shape": "actor_id"}]},
            "inputs": {"value": "core.String"},
            "outputs": ["core.String"],
            "semantic": {
                "input": p("String"), "output": p("String"),
                "inputs": [{"wire": "core.String", "type": p("String")}],
                "outputs": [{"wire": "core.String", "type": p("String")}],
            },
            "signals": [],
        }))
        .unwrap();
    assert_eq!(
        registry.declaration("example").unwrap()["name"],
        registry.declaration("nefor.factory.example").unwrap()["name"]
    );
    let contracts = registry.contracts();
    let contracts = contracts.as_array().unwrap();
    assert_eq!(contracts.len(), 1);
    let contract = &contracts[0];
    assert_eq!(contract["identity"], "nefor.factory.example");
    assert_eq!(contract["implementation"], "example");
    assert_eq!(contract["params"]["count"], "int");
    assert_eq!(contract["template"]["relocations"][0]["shape"], "actor_id");
    assert_eq!(contract["template"]["relocations"][0]["path"][0], "owner");
    assert_eq!(contract["type_scheme"]["inputs"]["value"], "core.String");
    assert_eq!(contract["type_scheme"]["input_tags"][0], "core.String");
    assert_eq!(contract["type_scheme"]["outputs"][0], "core.String");
    assert_eq!(
        contract["type_scheme"]["semantic"]["input"]["name"],
        "String"
    );
    assert_eq!(
        contract["type_scheme"]["semantic"]["inputs"][0]["wire"],
        "core.String"
    );
}

#[test]
fn test_declarations_keep_the_stub_and_drop_the_sink() {
    let registry = Registry::testing().unwrap();
    assert!(registry.declaration("stub").is_some());
    assert!(registry.declaration("sink").is_none());
    assert!(registry.declaration("nefor.factory.sink").is_none());
}

#[test]
fn template_factory_contract_is_closed_to_single_result_workers() {
    let registry = Registry::testing().unwrap();
    for name in [
        "adapter",
        "dynamic-index",
        "llm",
        "process-exec",
        "shell-script",
        "run-tool",
        "source",
        "structured-output",
        "stub",
        "tool-result",
        "worktree-create",
        "worktree-open",
    ] {
        let declaration = registry
            .declaration(name)
            .unwrap_or_else(|| panic!("{name}"));
        assert!(declaration["template"].is_object(), "{name}");
        assert!(is_table(&declaration["template"]["relocations"]), "{name}");
    }
    for name in [
        "dynamic-all",
        "dynamic-each",
        "dynamic-output",
        "retry-gate",
    ] {
        let declaration = registry
            .declaration(name)
            .unwrap_or_else(|| panic!("{name}"));
        assert!(declaration.get("template").is_none(), "{name}");
    }
    assert_eq!(
        registry.declaration("structured-output").unwrap()["template"]["parameter_equals"]
            ["dynamic"],
        false
    );
    let relocations = registry.declaration("run-tool").unwrap()["template"]["relocations"]
        .as_array()
        .unwrap();
    assert_eq!(relocations.len(), 2);
    assert_eq!(relocations[0]["shape"], "actor_id");
    assert_eq!(relocations[0]["path"], json!(["conversation_peer"]));
    assert_eq!(relocations[1]["shape"], "actor_id");
    assert_eq!(relocations[1]["path"], json!(["workflow_results"]));
}

#[test]
fn registry_requires_compiler_specialization_for_generic_factories() {
    let mut registry = Registry::new();
    registry
        .register(json!({
            "approval": inert("test node"), "name": "generic", "type_variables": ["T"],
            "semantic": {"input": v("T"), "output": list(v("T")),
                "inputs": [{"wire": "In", "type": v("T")}],
                "outputs": [{"wire": "Out", "type": list(v("T"))}]},
            "params": {}, "inputs": {"input": "In"}, "outputs": ["Out"],
        }))
        .unwrap();
    let valid = |registry: &Registry, argument: Value, input: Value, output: Value| {
        registry.validate_modification(&json!({"actors": [{"id": "a", "factory": "generic",
            "type_arguments": [argument], "input": {"type": input, "wire": "In"},
            "outputs": [{"type": output, "wire": "Out"}], "routes": []}]}))
    };
    let task = n("<program>.Task");
    let good = valid(&registry, task.clone(), task.clone(), list(task.clone()));
    assert!(good.is_ok(), "{}", errors(good));
    let structural = json!({"kind": "record", "fields": [
        {"name": "description", "type": p("String")},
        {"name": "metadata", "type": {"kind": "map", "key": p("String"),
            "value": list(json!({"kind": "record", "fields": [{"name": "value", "type": p("Int")}]}))}},
    ]});
    let structural_good = valid(
        &registry,
        structural.clone(),
        structural.clone(),
        list(structural),
    );
    assert!(structural_good.is_ok(), "{}", errors(structural_good));
    assert!(registry
        .validate_modification(
            &json!({"actors": [{"id": "m", "factory": "nefor.factory.generic", "routes": []}]})
        )
        .is_err());
    assert!(valid(&registry, task.clone(), p("Int"), list(task.clone())).is_err());
    assert!(valid(&registry, task.clone(), task.clone(), list(p("Int"))).is_err());
    assert!(valid(
        &registry,
        json!({"kind": "named", "name": "Task", "arguments": []}),
        task.clone(),
        list(task.clone())
    )
    .is_err());

    registry
        .register(
            json!({"approval": inert("test node"), "name": "plain", "params": {},
            "inputs": {"input": "In"}, "outputs": ["Out"]}),
        )
        .unwrap();
    let plain = registry.validate_modification(
        &json!({"actors": [{"id": "p", "factory": "plain", "type_arguments": [], "routes": []}]}),
    );
    assert!(plain.is_ok(), "{}", errors(plain));
    assert!(registry
        .validate_modification(&json!({"actors": [{"id": "keyed", "factory": "plain",
            "type_arguments": {"named": p("String")}, "routes": []}]}))
        .is_err());

    registry
        .register(json!({"approval": inert("test node"), "name": "fixed",
            "semantic": {"input": p("String"), "output": p("Int"),
                "inputs": [{"wire": "FixedIn", "type": p("String")}],
                "outputs": [{"wire": "FixedOut", "type": p("Int")}]},
            "params": {}, "inputs": {"value": "FixedIn"}, "outputs": ["FixedOut"]}))
        .unwrap();
    assert!(registry
        .validate_modification(&json!({"actors": [{"id": "fixed", "factory": "fixed",
            "input": {"wire": "FixedIn", "type": p("String")},
            "outputs": [{"wire": "FixedOut", "type": p("Int")}], "routes": []}]}))
        .is_err());
    let fixed_good = registry.validate_modification(&json!({"actors": [{"id": "fixed",
        "factory": "fixed", "type_arguments": [],
        "input": {"wire": "FixedIn", "type": p("String")},
        "outputs": [{"wire": "FixedOut", "type": p("Int")}], "routes": []}]}));
    assert!(fixed_good.is_ok(), "{}", errors(fixed_good));
    let string_id = semantic::id(&p("String")).unwrap();
    let int_id = semantic::id(&p("Int")).unwrap();
    let typed_fixed = registry.validate_modification(&json!({
        "types": {string_id.clone(): p("String"), int_id.clone(): p("Int")},
        "actors": [{"id": "fixed", "factory": "fixed", "type_arguments": [],
            "input": {"wire": "FixedIn", "type": p("String"), "type_id": string_id},
            "outputs": [{"wire": "FixedOut", "type": p("Int"), "type_id": int_id}], "routes": []}]}));
    assert!(typed_fixed.is_ok(), "{}", errors(typed_fixed));
    let forged_key = registry
        .validate_modification(&json!({"types": {"sha256:forged": p("String")}, "actors": []}));
    assert!(errors(forged_key).contains("declarations are invalid"));
    let mismatched_ref = registry.validate_modification(&json!({
        "types": {string_id.clone(): p("String"), int_id.clone(): p("Int")},
        "actors": [{"id": "fixed", "factory": "fixed", "type_arguments": [],
            "input": {"wire": "FixedIn", "type": p("String"), "type_id": int_id},
            "outputs": [{"wire": "FixedOut", "type": p("Int"), "type_id": int_id}], "routes": []}]}));
    assert!(errors(mismatched_ref).contains("absent or mismatched"));
    assert!(registry
        .validate_modification(&json!({"actors": [{"id": "fixed", "factory": "fixed",
            "type_arguments": [], "input": {"wire": "FixedIn", "type": p("Int")},
            "outputs": [{"wire": "FixedOut", "type": p("String")}], "routes": []}]}))
        .is_err());

    let mut contradictory = |name: &str, semantic_inputs: Value, semantic_outputs: Value| {
        registry
            .register(
                json!({"approval": inert("test node"), "name": name, "params": {},
                "inputs": {"value": "In"}, "outputs": ["Out"],
                "semantic": {"input": p("String"), "output": p("String"),
                    "inputs": semantic_inputs, "outputs": semantic_outputs}}),
            )
            .unwrap_err()
            .to_string()
    };
    assert!(contradictory(
        "missing-wire",
        json!([{"wire": "In", "type": p("String")}]),
        json!([])
    )
    .contains("output wires"));
    assert!(contradictory(
        "extra-wire",
        json!([{"wire": "In", "type": p("String")}]),
        json!([{"wire": "Out", "type": p("String")}, {"wire": "Extra", "type": p("String")}])
    )
    .contains("output wires"));
    assert!(contradictory(
        "swapped-wires",
        json!([{"wire": "Out", "type": p("String")}]),
        json!([{"wire": "In", "type": p("String")}])
    )
    .contains("input wires"));

    registry
        .register(
            json!({"approval": inert("test node"), "name": "choice", "type_variables": ["A", "B"],
            "semantic": {"input": p("Unit"), "output": p("JsonValue"),
                "inputs": [{"wire": "Start", "type": p("Unit")}],
                "outputs": [{"wire": "Left", "type": v("A")}, {"wire": "Right", "type": v("B")}]},
            "params": {}, "inputs": {"start": "Start"}, "outputs": ["Left", "Right"]}),
        )
        .unwrap();
    let missing_arm = registry.validate_modification(&json!({"actors": [{"id": "choice",
        "factory": "choice", "type_arguments": [p("String"), p("Int")],
        "input": {"type": p("Unit"), "wire": "Start"},
        "outputs": [{"type": p("String"), "wire": "Left"}], "routes": []}]}));
    assert_eq!(
        errors(missing_arm),
        "actor \"choice\": semantic output for wire \"Right\" is missing"
    );
    assert!(registry
        .validate_modification(&json!({"actors": [{"id": "choice", "factory": "choice",
            "type_arguments": [p("String"), p("Int")], "input": {"type": p("Unit"), "wire": "Start"},
            "outputs": [{"type": p("Int"), "wire": "Left"}, {"type": p("String"), "wire": "Right"}],
            "routes": []}]}))
        .is_err());

    registry
        .register(json!({"approval": inert("test node"), "name": "answer",
            "semantic": {"input": p("String"), "output": n("nefor.contracts.TextAnswer"),
                "inputs": [{"wire": "In", "type": p("String")}],
                "outputs": [{"wire": "Final", "type": n("nefor.contracts.TextAnswer")}]},
            "params": {}, "inputs": {"value": "In"}, "outputs": ["Final"]}))
        .unwrap();
    let refined = registry.validate_modification(&json!({"actors": [{"id": "answer",
        "factory": "answer", "type_arguments": [], "input": {"wire": "In", "type": p("String")},
        "outputs": [{"wire": "Final", "type": n("<program>.CodeAudit")}], "routes": []}]}));
    assert!(errors(refined).contains("semantic output"));
    assert!(registry
        .validate_modification(&json!({"actors": [{"id": "answer", "factory": "answer",
            "type_arguments": [], "input": {"wire": "In", "type": p("String")},
            "outputs": [{"wire": "Final", "type": p("String")}], "routes": []}]}))
        .is_err());
    assert!(valid(&registry, p("String"), p("String"), json!({"kind": "list"})).is_err());
    assert!(valid(&registry, v("T"), p("String"), list(p("String"))).is_err());
    assert!(valid(
        &registry,
        json!({"kind": "primitive", "name": "String", "arguments": []}),
        p("String"),
        list(p("String"))
    )
    .is_err());
    assert!(valid(
        &registry,
        json!({"kind": "constructor", "name": "List"}),
        p("String"),
        list(p("String"))
    )
    .is_err());
}

#[test]
fn declaration_errors_keep_their_messages() {
    let mut registry = Registry::new();
    let mut register = |declaration: Value| registry.register(declaration).unwrap_err().to_string();
    assert_eq!(register(json!("x")), "declaration must be a table");
    assert_eq!(
        register(json!({"name": ""})),
        "declaration.name must be a non-empty string"
    );
    assert_eq!(
        register(json!({"name": "a"})),
        "declaration.approval: must contain noun, permission, judge and cancel"
    );
    // Ported from creator_ceiling_test.lua: each meaning is required.
    for field in ["permission", "judge", "cancel"] {
        let mut approval = inert("n");
        approval.as_object_mut().unwrap().remove(field);
        assert_eq!(
            register(json!({"name": "a", "approval": approval, "inputs": {}, "outputs": []})),
            "declaration.approval: must contain noun, permission, judge and cancel",
            "{field}"
        );
    }
    assert_eq!(
        register(json!({"name": "a", "approval": inert("n"), "inputs": {"in": []}, "outputs": []})),
        "input port \"in\": empty table is neither a union nor a product shape"
    );
    assert_eq!(
        register(
            json!({"name": "a", "approval": inert("n"), "inputs": {}, "outputs": [],
            "type_variables": ["T"]})
        ),
        "generic declaration requires a semantic endpoint scheme"
    );
    assert_eq!(
        register(
            json!({"name": "a", "approval": inert("n"), "inputs": {}, "outputs": [],
            "template": {"relocations": [{"path": ["x"], "shape": "actor_id", "extra": 1}]}})
        ),
        "declaration.template.relocations[1] has unknown field extra"
    );
    assert_eq!(
        register(json!({"name": "a", "params": {"cwd": "string"}, "inputs": {}, "outputs": [],
            "approval": {"noun": "n", "permission": {"kind": "noop"}, "cancel": {"kind": "noop"},
                "judge": {"kind": "capability", "tool": "t", "arguments": ["cwd"], "shown": "cwd",
                    "runtime_bound": {}}}})),
        "declaration.approval: judge.arguments must list distinct declared parameters with runtime_bound meanings"
    );
    assert_eq!(
        register(
            json!({"name": "a", "params": {"cwd": "string", "argv": "table"}, "inputs": {},
            "outputs": [], "approval": {"noun": "n", "permission": {"kind": "noop"},
                "cancel": {"kind": "noop"}, "judge": {"kind": "capability", "tool": "t",
                    "arguments": ["cwd"], "shown": "cwd",
                    "runtime_bound": {"cwd": ["unsure", "the directory is chosen at run time"]}}}})
        ),
        "declaration.approval: judge.runtime_bound does not define param argv"
    );
}

#[test]
fn identities_are_claimed_once() {
    let mut registry = Registry::new();
    let declaration = |name: &str, identity: Option<&str>| {
        let mut declaration =
            json!({"name": name, "approval": inert("n"), "inputs": {}, "outputs": []});
        if let Some(identity) = identity {
            declaration["identity"] = json!(identity);
        }
        declaration
    };
    registry.register(declaration("a", None)).unwrap();
    assert_eq!(
        registry
            .register(declaration("a", None))
            .unwrap_err()
            .to_string(),
        "factory \"a\" already registered"
    );
    assert_eq!(
        registry
            .register(declaration("b", Some("nefor.factory.a")))
            .unwrap_err()
            .to_string(),
        "factory identity \"nefor.factory.a\" already registered"
    );
    assert_eq!(
        registry
            .register(declaration("c", Some("unqualified")))
            .unwrap_err()
            .to_string(),
        "factory \"c\": identity must be a qualified symbol"
    );
}
