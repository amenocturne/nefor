#[path = "support/config_lua.rs"]
mod config_lua;
#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "consumer/graph_analysis.rs"]
mod graph_analysis;
mod model_turn;
#[path = "consumer/nefor_book.rs"]
mod nefor_book;
#[path = "../src/rust_runtime.rs"]
mod rust_runtime;

pub mod bridge {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/bridge.rs"));

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;

        fn obj(value: Value) -> Map<String, Value> {
            value.as_object().expect("object").clone()
        }

        #[test]
        fn tool_gate_translation_is_unchanged() {
            let mut bridge = CapabilityBridge::new("custom-gate");
            let invocation = json!({"run_id": "run-1", "actor_id": "worker"});
            let out = bridge
                .translate_emit(obj(json!({
                    "kind": "tool.invoke", "id": "cap-1", "from": "worker",
                    "name": "read_file", "invocation": invocation,
                    "args": {"name": "read_file", "args": {"path": "src/lib.rs"},
                             "allowlist": ["read_file"],
                             "request_local_tools": ["write_output", "submit_output"],
                             "approval_policy": "ReadOnly"}
                })))
                .unwrap();
            assert_eq!(
                out,
                vec![obj(json!({
                    "kind": "custom-gate.tool.invoke", "id": "cap-1", "from": "worker",
                    "name": "read_file", "invocation": invocation,
                    "args": {"path": "src/lib.rs"}, "allowlist": ["read_file"],
                    "request_local_tools": ["write_output", "submit_output"],
                    "approval_policy": "ReadOnly"
                }))]
            );
            let cancel = bridge
                .translate_emit(obj(json!({"kind": "tool.cancel", "id": "cap-1"})))
                .unwrap();
            assert_eq!(cancel[0]["kind"], "custom-gate.tool.cancel");
        }

        #[test]
        fn obsolete_workflow_marker_does_not_fall_through_to_the_gate() {
            let mut bridge = CapabilityBridge::new("custom-gate");
            let request = json!({
                "kind": "tool.invoke", "id": "cap-2", "name": "read_file",
                "args": {"name": "read_file", "args": {"path": "test.txt"},
                         "approval_policy": "ReadOnly"}
            });
            for marker in [json!(true), json!(false), Value::Null] {
                let mut outer = request.clone();
                outer["workflow_node"] = marker.clone();
                let mut nested = request.clone();
                nested["args"]["workflow_node"] = marker;
                for invalid in [outer, nested] {
                    assert_eq!(
                        bridge.translate_emit(obj(invalid)).unwrap_err(),
                        "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint"
                    );
                }
            }
        }
    }
}

mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

pub mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));
fn test_runtime() -> crate::rust_runtime::RustRuntime {
    crate::rust_runtime::RustRuntime::new(Box::leak(Box::new(
        crate::graph::registry::Registry::testing().unwrap(),
    )))
    .unwrap()
}
fn artifact_modification(artifact: &Value) -> Result<Value, String> {
    artifact_program(artifact).map(|program| program.initial)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(id: &str, wire: &str) -> Value {
        serde_json::json!({"endpoint":{"constructor":"ActorEndpoint","value":{"id":id}},
            "type":{"kind":"primitive","name":"Unit"},"type_id":"unit","wire":wire})
    }

    fn boundary(id: &str, wire: &str) -> Value {
        serde_json::json!({"type":{"kind":"primitive","name":"Unit"},"type_id":"unit",
            "leaves":[{"port":port(id, wire),"steps":[]}],"through":[]})
    }

    #[test]
    fn versioned_program_envelope_unwraps_and_rejects_wrong_discriminators() {
        let initial = serde_json::json!({
            "types": {}, "actors": [], "routes": [], "messages": [], "nodes": [], "kills": [], "result": {"from":boundary("answer", "out")}
        });
        let operation = serde_json::json!({
            "id":"expand", "on":{}, "captures":{},
            "expressions":[], "template":{}
        });
        let envelope = serde_json::json!({
            "format": "nefor.mag", "version": 4, "kind": "program",
            "program": {"initial": initial, "operations": [operation.clone()]}
        });
        let decoded = artifact_program(&envelope).unwrap();
        assert_eq!(decoded.initial, initial);
        assert_eq!(decoded.operations, vec![operation]);
        for invalid in [
            serde_json::json!({"format":"other","version":1,"kind":"program","program":{"initial":{},"operations":[]}}),
            serde_json::json!({"format":"nefor.mag","version":1,"kind":"program","program":{"initial":{},"operations":[]}}),
            serde_json::json!({"format":"nefor.mag","version":2,"kind":"program","program":{"initial":{},"operations":[]}}),
            serde_json::json!({"format":"nefor.mag","version":4,"kind":"delta","delta":{}}),
            serde_json::json!({"format":"nefor.mag","version":4,"kind":"program","program":{"initial":{},"operations":[1]}}),
        ] {
            assert!(
                artifact_modification(&invalid).is_err(),
                "accepted {invalid}"
            );
        }
    }

    #[test]
    fn artifact_wire_boundary_rejects_mixed_and_unknown_fields() {
        let initial = serde_json::json!({
            "types": {}, "actors": [], "routes": [], "messages": [], "nodes": [], "kills": [], "result": {"from":boundary("answer", "out")}
        });
        let delta = serde_json::json!({
            "types": {}, "actors": [], "routes": [], "messages": [], "nodes": [], "kills": []
        });
        let program = serde_json::json!({
            "format":"nefor.mag", "version":4, "kind":"program",
            "program":{"initial":initial, "operations":[]}
        });
        let delta_envelope = serde_json::json!({
            "format":"nefor.mag", "version":4, "kind":"delta", "delta":delta
        });
        let mut mixed_program = program.clone();
        mixed_program["delta"] = delta_envelope["delta"].clone();
        assert!(artifact_program(&mixed_program).is_err());
        let mut mixed_delta = delta_envelope.clone();
        mixed_delta["program"] = program["program"].clone();
        assert!(artifact_delta(&mixed_delta).is_err());

        let mut program_unknown = program.clone();
        program_unknown["program"]["extra"] = Value::Bool(true);
        assert!(artifact_program(&program_unknown).is_err());
        let mut operation_unknown = program.clone();
        operation_unknown["program"]["operations"] = serde_json::json!([{
            "id":"x", "on":{}, "captures":{}, "expressions":[],
            "template":{}, "extra":true
        }]);
        assert!(artifact_program(&operation_unknown).is_err());
        let mut delta_operations = delta_envelope.clone();
        delta_operations["delta"]["operations"] = serde_json::json!([]);
        assert!(artifact_delta(&delta_operations).is_err());
        let mut delta_result = delta_envelope;
        delta_result["delta"]["result"] = serde_json::json!({});
        assert!(artifact_delta(&delta_result).is_err());
    }

    #[test]
    fn output_schema_preflight_accepts_canonical_json_without_provider_lowering() {
        let program = DecodedProgram {
            initial: serde_json::json!({"actors": [{"id":"answer", "factory":"structured-turn",
                "params":{"schema":{"version":2,"root":{"kind":"json_value"}}}}]}),
            operations: Vec::new(),
        };
        preflight_output_schemas(&program).unwrap();
    }

    #[test]
    fn output_schema_preflight_preserves_supported_descriptors() {
        let modification = serde_json::json!({
            "actors": [{
                "id": "answer",
                "factory": "nefor.factory.structured-turn",
                "params": {
                    "schema": {"version": 2, "root": {"kind": "record", "fields": [{
                        "name": "answer", "schema": {"kind": "int"}
                    }]}}
                }
            }, {
                "id": "prose",
                "factory": "llm",
                "params": {}
            }]
        });
        preflight_output_schemas(&DecodedProgram {
            initial: modification,
            operations: Vec::new(),
        })
        .expect("supported schema lowers");
    }

    #[test]
    fn execute_principal_validates_shipped_routes_and_defaults_custom_routes_untrusted() {
        assert_eq!(
            authoritative_principal("agentic-loop", Some(&serde_json::json!("lead"))),
            Ok(RunPrincipal::Lead)
        );
        assert_eq!(
            authoritative_principal("lead-workflow", Some(&serde_json::json!("subagent"))),
            Ok(RunPrincipal::Subagent)
        );
        for (source, principal) in [
            ("agentic-loop", None),
            ("agentic-loop", Some(serde_json::json!("subagent"))),
            ("lead-workflow", Some(serde_json::json!("lead"))),
        ] {
            assert!(
                authoritative_principal(source, principal.as_ref()).is_err(),
                "shipped source {source:?} must reject {principal:?}"
            );
        }
        for (source, principal) in [
            ("engine", None),
            ("engine", Some(serde_json::json!("lead"))),
            ("direct-tool", Some(serde_json::json!("lead"))),
            ("custom-runner", Some(serde_json::json!("subagent"))),
        ] {
            assert_eq!(
                authoritative_principal(source, principal.as_ref()),
                Ok(RunPrincipal::Untrusted),
                "custom source {source:?} must execute without notice authority"
            );
        }
    }

    #[test]
    fn execution_model_snapshot_is_closed_optional_and_required_for_subagents() {
        let valid = serde_json::json!({
            "model_snapshot": {"compaction_policy":{"kind":"Disabled"},"provider": "p", "model": "m", "reasoning_effort": "high",
                "provider_options": {"service_tier": "fast"}}
        });
        let parsed = parse_model_snapshot(valid.as_object().unwrap(), RunPrincipal::Subagent)
            .expect("valid subagent snapshot")
            .expect("snapshot present");
        assert_eq!(parsed.provider, "p");
        assert_eq!(parsed.model, "m");
        assert_eq!(parsed.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(
            parsed.provider_options.as_ref().unwrap()["service_tier"],
            "fast"
        );
        assert!(parsed.profiles.is_empty());

        let with_profiles = serde_json::json!({
            "model_snapshot": {"compaction_policy":{"kind":"Disabled"},
                "provider": "current-provider",
                "model": "current-model",
                "profiles": {
                    "fast": {"compaction_policy":{"kind":"Disabled"},"provider": "fast-provider", "model": "fast-model"},
                    "standard": {"compaction_policy":{"kind":"Disabled"},
                        "provider": "standard-provider",
                        "model": "standard-model",
                        "reasoning_effort": "medium"
                    }
                }
            }
        });
        let parsed =
            parse_model_snapshot(with_profiles.as_object().unwrap(), RunPrincipal::Subagent)
                .unwrap()
                .unwrap();
        assert_eq!(parsed.profiles["fast"].provider, "fast-provider");
        assert_eq!(
            parsed.profiles["standard"].reasoning_effort.as_deref(),
            Some("medium")
        );

        let absent_effort = serde_json::json!({
            "model_snapshot": {"compaction_policy":{"kind":"Disabled"},"provider": "p", "model": "m"}
        });
        assert_eq!(
            parse_model_snapshot(absent_effort.as_object().unwrap(), RunPrincipal::Lead)
                .unwrap()
                .unwrap()
                .reasoning_effort,
            None
        );
        assert_eq!(
            parse_model_snapshot(&Map::new(), RunPrincipal::Lead).unwrap(),
            None,
            "lead execution preserves the no-snapshot compatibility path"
        );
        assert!(parse_model_snapshot(&Map::new(), RunPrincipal::Subagent).is_err());

        for snapshot in [
            serde_json::json!({"provider":"p","model":"m"}),
            serde_json::json!({"provider":"p","model":"m","compaction_policy":null}),
            serde_json::json!({"provider":"p","model":"m","compaction_policy":{"kind":"Disabled"},"profiles":{"worker":{"provider":"p","model":"m"}}}),
            serde_json::json!({"provider":"p","model":"m","compaction_policy":{"kind":"Disabled"},"profiles":{"worker":{"provider":"p","model":"m","compaction_policy":null}}}),
        ] {
            let body = serde_json::json!({"model_snapshot":snapshot});
            assert!(parse_model_snapshot(body.as_object().unwrap(), RunPrincipal::Lead).is_err());
            assert!(
                parse_model_snapshot(body.as_object().unwrap(), RunPrincipal::Subagent).is_err()
            );
        }

        for malformed in [
            serde_json::json!(null),
            serde_json::json!({}),
            serde_json::json!({"provider": "", "model": "m"}),
            serde_json::json!({"provider": "p", "model": ""}),
            serde_json::json!({"provider": "p", "model": "m", "reasoning_effort": null}),
            serde_json::json!({"provider": "p", "model": "m", "reasoning_effort": ""}),
            serde_json::json!({"provider": "p", "model": "m", "provider_options": null}),
            serde_json::json!({"provider": "p", "model": "m", "provider_options": []}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": null}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"": {"provider": "p", "model": "m"}}}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"fast": {"provider": "", "model": "m"}}}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"fast": {"provider": "p", "model": ""}}}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"fast": {"provider": "p", "model": "m", "reasoning_effort": null}}}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"fast": {"provider": "p", "model": "m", "reasoning_effort": ""}}}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"fast": {"provider": "p", "model": "m", "provider_options": null}}}),
            serde_json::json!({"provider": "p", "model": "m", "profiles": {"fast": {"provider": "p", "model": "m", "extra": true}}}),
            serde_json::json!({"provider": "p", "model": "m", "extra": true}),
        ] {
            let mut malformed = malformed;
            if let Some(snapshot) = malformed.as_object_mut() {
                snapshot.insert(
                    "compaction_policy".into(),
                    serde_json::json!({"kind":"Disabled"}),
                );
                if let Some(profiles) = snapshot.get_mut("profiles").and_then(Value::as_object_mut)
                {
                    for profile in profiles.values_mut() {
                        if let Some(profile) = profile.as_object_mut() {
                            profile.insert(
                                "compaction_policy".into(),
                                serde_json::json!({"kind":"Disabled"}),
                            );
                        }
                    }
                }
            }
            let body = serde_json::json!({"model_snapshot": malformed});
            assert!(
                parse_model_snapshot(body.as_object().unwrap(), RunPrincipal::Lead).is_err(),
                "malformed snapshot must fail: {body}"
            );
        }
    }

    #[test]
    fn hello_body_advertises_version_and_kernel() {
        let contracts = serde_json::json!([{"identity": "nefor.factory.llm"}]);
        let b = hello_body(
            Some("mag-kernel"),
            &["stub".to_owned(), "llm".to_owned()],
            contracts,
            serde_json::json!({"nefor.factory.llm": {"kind": "fixed", "noun": "model"}}),
        );
        assert_eq!(
            b["factory_approvals"]["nefor.factory.llm"]["noun"], "model",
            "hello carries each factory's own account of its nodes"
        );
        assert_eq!(b.get("kind").and_then(Value::as_str), Some("mag.hello"));
        assert_eq!(
            b.get("version").and_then(Value::as_str),
            Some(PLUGIN_VERSION)
        );
        assert_eq!(b.get("kernel").and_then(Value::as_str), Some("mag-kernel"));
        let factories = b
            .get("factories")
            .and_then(Value::as_array)
            .expect("hello advertises factories");
        assert!(factories.iter().any(|f| f.as_str() == Some("stub")));
        assert_eq!(b["factory_contracts"][0]["identity"], "nefor.factory.llm");
    }

    #[test]
    fn hello_body_omits_kernel_when_absent() {
        let b = hello_body(None, &[], Value::Array(Vec::new()), serde_json::json!({}));
        assert!(b.get("kernel").is_none());
        // Factories always present, even when empty.
        assert_eq!(
            b.get("factories").and_then(Value::as_array).map(Vec::len),
            Some(0)
        );
    }

    #[test]
    fn pong_body_echoes_in_reply_to() {
        let b = pong_body(Some("ping-1"));
        assert_eq!(b.get("kind").and_then(Value::as_str), Some("mag.pong"));
        assert_eq!(b.get("in_reply_to").and_then(Value::as_str), Some("ping-1"));
    }

    #[test]
    fn goodbye_body_carries_reason() {
        let b = goodbye_body();
        assert_eq!(b.get("kind").and_then(Value::as_str), Some("mag.goodbye"));
        assert!(b.get("reason").and_then(Value::as_str).is_some());
    }

    #[test]
    fn load_module_roots_default_to_source_dir_only() {
        let source = std::env::temp_dir().join(format!("mag-roots-default-{}", std::process::id()));
        std::fs::create_dir_all(&source).expect("source dir");
        let roots = load_module_roots(None, &source).expect("default roots");
        assert_eq!(roots, vec![source.clone()]);
        std::fs::remove_dir_all(source).ok();
    }

    #[test]
    fn load_module_roots_accept_explicit_absolute_and_contained_roots() {
        let source =
            std::env::temp_dir().join(format!("mag-roots-explicit-{}", std::process::id()));
        let contained = source.join("lib");
        let external =
            std::env::temp_dir().join(format!("mag-roots-external-{}", std::process::id()));
        std::fs::create_dir_all(&contained).expect("contained root");
        std::fs::create_dir_all(&external).expect("external root");
        let body = serde_json::json!({"module_roots": ["lib", external.to_string_lossy()]})
            .as_object()
            .cloned()
            .expect("body");
        let roots = load_module_roots(body.get("module_roots"), &source).expect("explicit roots");
        assert_eq!(
            roots[0],
            contained.canonicalize().expect("contained canonical")
        );
        assert_eq!(
            roots[1],
            external.canonicalize().expect("external canonical")
        );
        std::fs::remove_dir_all(source).ok();
        std::fs::remove_dir_all(external).ok();
    }

    #[test]
    fn load_module_roots_reject_relative_escape() {
        let source = std::env::temp_dir().join(format!("mag-roots-escape-{}", std::process::id()));
        std::fs::create_dir_all(&source).expect("source dir");
        let body = serde_json::json!({"module_roots": [".."]})
            .as_object()
            .cloned()
            .expect("body");
        assert!(load_module_roots(body.get("module_roots"), &source)
            .expect_err("escape rejected")
            .contains("escapes source_dir"));
        std::fs::remove_dir_all(source).ok();
    }

    #[test]
    fn artifact_boundary_preserves_factory_identity() {
        let artifact = serde_json::json!({
            "types": {},
            "actors": [{"id": "answer", "factory": "nefor.factory.model-turn", "type_arguments": [], "input":port("answer","in"), "outputs":[port("answer","out")],
                "params": {"$mag": "packed-value", "value": {}}}],
            "routes": [], "messages": [], "nodes": [], "kills": [], "result": {"from":boundary("answer", "out")}
        });
        let envelope = serde_json::json!({"format":"nefor.mag","version":4,"kind":"program",
            "program":{"initial":artifact,"operations":[]}});
        let modification = artifact_modification(&envelope).expect("valid artifact");
        assert_eq!(
            modification["actors"][0]["factory"],
            "nefor.factory.model-turn"
        );
        assert_eq!(
            modification["actors"][0]["type_arguments"],
            serde_json::json!([])
        );
    }

    #[test]
    fn artifact_boundary_preserves_structural_result_metadata() {
        let artifact = serde_json::json!({
            "types": {},
            "actors": [{"id": "answer", "factory": "nefor.factory.model-turn", "type_arguments": [], "input":port("answer","in"), "outputs":[port("answer","out")],
                "params": {"$mag": "packed-value", "value": {}}}],
            "routes": [], "messages": [], "nodes": [], "kills": [],
            "result": {"from": {
                "type": {"kind":"named","name":"audit.CodeAudit"},
                "type_id": "audit.CodeAudit",
                "leaves": [{"port": {
                    "endpoint": {"constructor":"ActorEndpoint","value":{"id":"answer"}},
                    "type": {"kind":"named","name":"audit.CodeAudit"},
                    "type_id": "audit.CodeAudit", "wire": "generic-provider.TextAnswer"
                }, "steps": []}], "through": []
            }}
        });
        let envelope = serde_json::json!({"format":"nefor.mag","version":4,"kind":"program",
            "program":{"initial":artifact,"operations":[]}});
        let modification = artifact_modification(&envelope).expect("valid artifact");
        assert_eq!(
            modification["result"]["from"]["leaves"][0]["port"]["endpoint"]["value"]["id"],
            "answer"
        );
        assert_eq!(
            modification["result"]["from"]["leaves"][0]["port"]["wire"],
            "generic-provider.TextAnswer"
        );
        assert_eq!(modification["actors"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn artifact_boundary_rejects_non_object() {
        let artifact = serde_json::json!([]);
        assert!(artifact_modification(&artifact)
            .expect_err("non-object must be rejected")
            .contains("artifact must be an object"));
    }

    #[test]
    fn assessed_overlay_only_composes_model_context() {
        use serde_json::json;
        let program = DecodedProgram {
            initial: json!({"actors": [{"id":"a", "factory":"nefor.factory.model-turn"}]}),
            operations: vec![
                json!({"id":"op", "template":{"actors":[{"slot":"x","factory":"nefor.factory.run-tool"}]}}),
            ],
        };
        let model = initial_actor_address("a");
        let template = template_actor_address("op", "x");
        assert!(validate_assessed_overlay(
            &program,
            json!({(&model): {"system":"context"}}).as_object().unwrap()
        )
        .is_ok());
        for patch in [
            json!({(&model): {"tools":["write_file"]}}),
            json!({(&template): {"tool_approval_policy":{"constructor":"Default"}}}),
        ] {
            assert!(validate_assessed_overlay(&program, patch.as_object().unwrap()).is_err());
        }
    }

    #[test]
    fn params_overlay_patches_named_actors_only() {
        let mut modification = serde_json::json!({
            "actors": [
                { "id": "build", "factory": "llm", "params": { "prompt": "x" }, "routes": {} },
                { "id": "sink",  "factory": "sink", "params": {}, "routes": {} }
            ]
        });
        let overlay = serde_json::json!({
            "actor:5:build": { "provider": "chatgpt", "model": "gpt-5.5", "reasoning_effort": "high" }
        });
        let mut program = DecodedProgram {
            initial: modification,
            operations: Vec::new(),
        };
        apply_params_overlay(&mut program, overlay.as_object().unwrap()).unwrap();
        modification = program.initial;

        let actors = modification["actors"].as_array().unwrap();
        let build = &actors[0]["params"];
        assert_eq!(build["prompt"].as_str(), Some("x"), "existing param kept");
        assert_eq!(
            build["provider"].as_str(),
            Some("chatgpt"),
            "overlay merged"
        );
        assert_eq!(build["reasoning_effort"].as_str(), Some("high"));
        // The unnamed actor is untouched.
        assert!(actors[1]["params"].as_object().unwrap().is_empty());
    }

    #[test]
    fn params_overlay_creates_params_when_missing_or_non_object() {
        let mut modification = serde_json::json!({
            "actors": [ { "id": "a", "factory": "llm" } ]
        });
        let overlay = serde_json::json!({ "actor:1:a": { "model": "m" } });
        let mut program = DecodedProgram {
            initial: modification,
            operations: Vec::new(),
        };
        apply_params_overlay(&mut program, overlay.as_object().unwrap()).unwrap();
        modification = program.initial;
        assert_eq!(
            modification["actors"][0]["params"]["model"].as_str(),
            Some("m")
        );
    }

    #[test]
    fn params_overlay_cannot_replace_compiler_derived_params() {
        let original = serde_json::json!({"version": 1, "root": {"kind": "string"}});
        let modification = serde_json::json!({
            "actors": [
                {
                    "id": "typed",
                    "factory": "nefor.factory.structured-turn",
                    "params": {
                        "schema": original,
                        "provider": "mock-provider",
                        "output_type": "output-id",
                        "error_type": "agent-error-id",
                        "provider_error_type": "provider-id"
                    }
                },
                {
                    "id": "direct",
                    "factory": "nefor.factory.model-turn",
                    "params": {
                        "model_profile": {"present": true, "value": "fast"}
                    }
                }
            ]
        });
        for (actor, param, value) in [
            (
                "typed",
                "schema",
                serde_json::json!({"version": 1, "root": {"kind": "string"}}),
            ),
            ("typed", "output_type", serde_json::json!("forged")),
            ("typed", "error_type", serde_json::json!("forged")),
            ("typed", "provider_error_type", serde_json::json!("forged")),
            (
                "typed",
                "model_profile",
                serde_json::json!({"present": true, "value": "other"}),
            ),
            (
                "direct",
                "model_profile",
                serde_json::json!({"present": true, "value": "other"}),
            ),
        ] {
            let overlay = serde_json::json!({(initial_actor_address(actor)): {(param): value}});
            let error = apply_params_overlay(
                &mut DecodedProgram {
                    initial: modification.clone(),
                    operations: Vec::new(),
                },
                overlay.as_object().unwrap(),
            )
            .unwrap_err();
            assert!(error.contains(&format!("protected compiler-derived param {param:?}")));
        }
        assert_eq!(modification["actors"][0]["params"]["schema"], original);
        assert_eq!(
            modification["actors"][0]["params"]["provider_error_type"],
            "provider-id"
        );
        assert_eq!(
            modification["actors"][0]["params"]["output_type"],
            "output-id"
        );
        assert_eq!(
            modification["actors"][0]["params"]["error_type"],
            "agent-error-id"
        );
    }

    #[test]
    fn delta_envelope_is_required_and_wrong_variants_are_rejected() {
        let delta = serde_json::json!({"types": {}, "actors": [], "routes": [], "messages": [], "kills": [], "nodes": []});
        let envelope = serde_json::json!({
            "format": "nefor.mag", "version": 4, "kind": "delta", "delta": delta
        });
        assert_eq!(artifact_delta(&envelope).unwrap(), delta);
        for invalid in [
            delta,
            serde_json::json!({"format":"nefor.mag","version":4,"kind":"program","program":{"initial":{},"operations":[]}}),
            serde_json::json!({"format":"other","version":1,"kind":"delta","delta":{}}),
        ] {
            assert!(artifact_delta(&invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn packed_value_unwrap_preserves_user_records_with_the_same_field_names() {
        let authored = serde_json::json!({
            "type": "sha256:user-authored",
            "value": {"nested": true}
        });
        let mut packed = serde_json::json!({
            "$mag": "packed-value",
            "value": authored
        });

        unpack_packed(&mut packed, "test packed value").unwrap();

        assert_eq!(packed, authored);
    }

    #[test]
    fn artifact_decode_unpacks_only_known_outer_boundaries() {
        let authored = serde_json::json!({
            "type": "sha256:user-authored",
            "value": {"nested": true}
        });
        let packed = |value: Value| {
            serde_json::json!({
                "$mag": "packed-value", "value": value
            })
        };
        let artifact = serde_json::json!({
            "format": "nefor.mag", "version": 4, "kind": "program", "program": {
                "initial": {
                    "types": {},
                    "actors": [{"id": "initial", "factory": "stub", "type_arguments":[], "input":port("initial","in"), "outputs":[port("initial","out")], "params": packed(authored.clone())}],
                    "routes": [],
                    "messages": [{
                        "to": {"endpoint":{"constructor":"ActorEndpoint","value":{"id":"initial"}},
                            "type":{},"type_id":"type","wire":"in"},
                        "transforms":[],"semantic_type":{},"semantic_type_id":"type",
                        "content": packed(authored.clone())
                    }],
                    "kills": [], "nodes": [], "result": {"from":boundary("initial","out")}
                },
                "operations": [{
                    "id":"expand", "on":{},
                    "captures": {"saved": {"value": packed(authored.clone())}},
                    "expressions": [],
                    "template": {
                        "types": {},
                        "actors": [{"slot": "worker", "factory": "stub", "params": packed(authored.clone())}],
                        "messages": [{"to": {}, "content": {"constructor": "Static", "value": packed(authored.clone())}}],
                        "kills": [], "nodes": []
                    }
                }]
            }
        });

        let mut unwrapped = artifact.clone();
        unwrapped["program"]["initial"]["actors"][0]["params"] = authored.clone();
        let error = match artifact_program(&unwrapped) {
            Ok(_) => panic!("raw user record was mistaken for a packed value"),
            Err(error) => error,
        };
        assert!(error.contains("must be a compiler-owned packed value"));

        let decoded = artifact_program(&artifact).unwrap();
        assert_eq!(decoded.initial["actors"][0]["params"], authored);
        assert_eq!(decoded.initial["messages"][0]["content"], authored);
        assert_eq!(
            decoded.operations[0]["captures"]["saved"]["value"],
            authored
        );
        assert_eq!(
            decoded.operations[0]["template"]["actors"][0]["params"],
            authored
        );
        assert_eq!(
            decoded.operations[0]["template"]["messages"][0]["content"],
            serde_json::json!({"constructor": "Static", "value": authored})
        );
    }

    #[test]
    fn template_actor_overlays_use_collision_free_addresses_and_preserve_artifact() {
        let artifact = serde_json::json!({
            "format":"nefor.mag", "version":4, "kind":"program", "program":{
                "initial":{"types":{},"actors":[{"id":"same","factory":"llm","type_arguments":[],"input":port("same","in"),"outputs":[port("same","out")],"params":{
                    "$mag":"packed-value","value":{"model":"authored"}
                }}],"routes":[],"messages":[],"nodes":[],"kills":[],"result":{"from":boundary("same","out")}},
                "operations":[{"id":"expand","on":{},"captures":{},"expressions":[],
                    "template":{"actors":[
                    {"slot":"same","factory":"llm","params":{
                        "$mag":"packed-value","value":{"model":"template"}
                    }}
                ]}}]
            }
        });
        let original = artifact.clone();
        let mut decoded = artifact_program(&artifact).unwrap();
        let inventory = actor_inventory(&decoded);
        assert_eq!(inventory[0].0, "actor:4:same");
        assert_eq!(inventory[1].0, "operation:6:expand:template:4:same");
        assert_ne!(inventory[0].0, inventory[1].0);
        let overlay = serde_json::json!({
            "operation:6:expand:template:4:same": {"model":"overlaid"}
        });
        apply_params_overlay(&mut decoded, overlay.as_object().unwrap()).unwrap();
        assert_eq!(
            decoded.operations[0]["template"]["actors"][0]["params"]["model"],
            "overlaid"
        );
        assert_eq!(decoded.initial["actors"][0]["params"]["model"], "authored");
        assert_eq!(
            artifact, original,
            "execution material must not mutate the immutable artifact"
        );
        assert_eq!(
            immutable_artifact_hash(&artifact),
            immutable_artifact_hash(&original)
        );
    }

    #[test]
    fn error_body_carries_message() {
        let b = error_body(Some("req-9"), "boom");
        assert_eq!(b.get("kind").and_then(Value::as_str), Some("mag.error"));
        assert_eq!(b.get("in_reply_to").and_then(Value::as_str), Some("req-9"));
        assert_eq!(b.get("message").and_then(Value::as_str), Some("boom"));
    }
}

#[cfg(test)]
mod project_build_tests {
    use super::*;
    use serde_json::json;

    fn host() -> crate::rust_runtime::RustRuntime {
        crate::test_runtime()
    }

    pub(super) async fn build(
        host: &crate::rust_runtime::RustRuntime,
        mut request: Value,
    ) -> Map<String, Value> {
        let (tx, mut rx) = mpsc::channel(4);
        request["id"] = json!("build-id");
        let (_in_tx, in_rx) = mpsc::channel(1);
        let mut compiler = CompilerQueue::default();
        compiler
            .admit(&tx, &in_rx, host, BUILD_KIND, request.as_object().unwrap())
            .await
            .unwrap();
        if let Some(completion) = compiler.running.join_next().await {
            compiler
                .settle(&tx, &in_rx, host, completion)
                .await
                .unwrap();
        }
        rx.recv().await.unwrap()
    }

    #[test]
    fn project_build_decodes_deep_exact_values_and_rejects_trailing_data() {
        let bytes = format!("{}0{}\n", "[".repeat(300), "]".repeat(300));
        assert!(serde_json::from_str::<Value>(&bytes).is_err());
        let value = decode_build_artifact(bytes.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&value).unwrap(), bytes.trim());
        assert!(decode_build_artifact(b"{} {}").is_err());
    }

    fn ingress_event(body: Value) -> Input {
        Ok(Incoming {
            from: "engine".to_owned(),
            body: body.as_object().unwrap().clone(),
        })
    }

    #[tokio::test]
    async fn observed_eof_suppresses_ready_reply_and_queued_build() {
        let host = host();
        let (out_tx, mut out_rx) = mpsc::channel(4);
        let (in_tx, in_rx) = mpsc::channel(1);
        let project = tempfile::tempdir().unwrap();
        write_empty_delta_project(project.path());
        let running_cache = project.path().join("running-cache");
        let queued_cache = project.path().join("queued-cache");
        let request = |id: &str, cache: &Path| json!({"id": id, "project_root": project.path(), "entry": "main.mag", "cache_dir": cache});
        let mut compiler = CompilerQueue::default();
        for (id, cache) in [("running", &running_cache), ("queued", &queued_cache)] {
            compiler
                .admit(
                    &out_tx,
                    &in_rx,
                    &host,
                    BUILD_KIND,
                    request(id, cache).as_object().unwrap(),
                )
                .await
                .unwrap();
        }
        assert_eq!(compiler.pending.len(), 1);
        let completion = compiler.running.join_next().await.unwrap();
        assert!(
            completion.as_ref().unwrap().1.is_ok(),
            "fixture must compile successfully"
        );
        assert!(running_cache.exists());
        in_tx
            .try_send(ingress_event(json!({"kind": PING_KIND, "id": "drain"})))
            .unwrap();
        drop(in_tx);
        assert!(in_rx.is_closed() && !in_rx.is_empty());

        compiler
            .settle(&out_tx, &in_rx, &host, completion)
            .await
            .unwrap();
        let replied = out_rx.try_recv().is_ok();
        // If a regression starts the real queued worker, join it before checking
        // the cache so the assertion cannot race the worker's publication.
        let launched = if let Some(outcome) = compiler.running.join_next().await {
            assert!(
                outcome.unwrap().1.is_ok(),
                "queued fixture must write its cache"
            );
            true
        } else {
            false
        };
        assert_eq!(
            (replied, launched, queued_cache.exists()),
            (false, false, false),
            "observed EOF: (sent compile reply, launched next build, published next cache)"
        );
    }

    #[tokio::test]
    async fn observed_eof_rejects_build_admission_while_input_is_buffered() {
        let host = host();
        let (out_tx, mut out_rx) = mpsc::channel(4);
        let (in_tx, in_rx) = mpsc::channel(1);
        let project = tempfile::tempdir().unwrap();
        write_empty_delta_project(project.path());
        let cache = project.path().join("cache");
        let request = json!({"id": "late", "project_root": project.path(), "entry": "main.mag", "cache_dir": cache});
        in_tx
            .try_send(ingress_event(json!({"kind": PING_KIND, "id": "drain"})))
            .unwrap();
        drop(in_tx);
        assert!(in_rx.is_closed() && !in_rx.is_empty());

        let mut compiler = CompilerQueue::default();
        for body in [request, json!({"id": "invalid"})] {
            compiler
                .admit(
                    &out_tx,
                    &in_rx,
                    &host,
                    BUILD_KIND,
                    body.as_object().unwrap(),
                )
                .await
                .unwrap();
        }
        let replied = out_rx.try_recv().is_ok();
        let launched = if let Some(outcome) = compiler.running.join_next().await {
            assert!(
                outcome.unwrap().1.is_ok(),
                "admission fixture must write its cache"
            );
            true
        } else {
            false
        };
        assert_eq!(
            (replied, launched, cache.exists()),
            (false, false, false),
            "observed EOF: (sent admission reply, launched a build, published cache)"
        );
    }

    #[tokio::test]
    async fn observed_eof_still_drains_noncompile_input() {
        let host = host();
        let (out_tx, mut out_rx) = mpsc::channel(4);
        let (in_tx, mut in_rx) = mpsc::channel(2);
        for body in [
            json!({"kind": BUILD_KIND, "id": "ignored"}),
            json!({"kind": PING_KIND, "id": "drain"}),
        ] {
            in_tx.try_send(ingress_event(body)).unwrap();
        }
        drop(in_tx);
        assert!(in_rx.is_closed() && !in_rx.is_empty());

        run_dispatch_loop(&out_tx, &mut in_rx, &host).await.unwrap();
        let reply = out_rx.try_recv().unwrap();
        assert_eq!(reply["kind"], "mag.pong");
        assert_eq!(reply["in_reply_to"], "drain");
        assert!(out_rx.try_recv().is_err());
    }

    fn write_empty_delta_project(project: &Path) {
        std::fs::write(project.join("mag.toml"), "version = 1\n").unwrap();
        // An empty delta is accepted without starting any actors.
        let artifact = json!({"format":"nefor.mag", "version":4, "kind":"delta",
            "delta":{"types":{},"actors":[],"routes":[],"messages":[],"nodes":[],"kills":[]}});
        // Use read-json so the artifact and deeply nested extension are ordinary observed data.
        std::fs::write(
            project.join("main.mag"),
            "artifact(read_json(\"artifact.json\"))",
        )
        .unwrap();
        std::fs::write(
            project.join("artifact.json"),
            serde_json::to_vec(&artifact).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn project_build_cache_equivalence_corruption_bypass_and_preflight() {
        let project = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        write_empty_delta_project(project.path());
        let request =
            json!({"project_root":project.path(), "entry":"main.mag", "cache_dir":cache.path()});
        let host = host();
        let miss = build(&host, request.clone()).await;
        assert_eq!(miss["kind"], "mag.loaded", "{miss:?}");
        assert_eq!(miss["build"]["status"], "miss");
        let hit = build(&host, request.clone()).await;
        assert_eq!(hit["build"]["status"], "hit");
        assert_eq!(miss["artifact"], hit["artifact"]);
        assert_eq!(miss["hash"], hit["hash"]);
        let mut bypass = request.clone();
        bypass["no_cache"] = json!(true);
        let bypass = build(&host, bypass).await;
        assert_eq!(bypass["build"]["status"], "bypass");
        assert_eq!(bypass["hash"], hit["hash"]);
        fn corrupt(path: &Path) {
            for entry in std::fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    corrupt(&path);
                } else {
                    std::fs::write(path, b"{").unwrap();
                }
            }
        }
        corrupt(cache.path());
        assert_eq!(
            build(&host, request.clone()).await["build"]["status"],
            "miss"
        );
        std::fs::write(project.path().join("artifact.json"), b"{}").unwrap();
        for _ in 0..2 {
            let rejected = build(&host, request.clone()).await;
            assert_eq!(rejected["kind"], "mag.error");
        }
        let mut invalid = request;
        invalid["cache_dir"] = json!("relative");
        assert!(parse_build_request(invalid.as_object().unwrap()).is_err());
    }

    /// A cached artifact is preflighted against the current registry: a hit
    /// naming a factory the registry no longer has is rejected, not loaded.
    #[tokio::test]
    async fn project_build_preflights_a_cache_hit_against_the_current_registry() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let full = host();
        // A real program with a `nefor.factory.stub` actor, read as data so the
        // compiler does not check it against the registry's contracts.
        let fixture = tempfile::tempdir().unwrap();
        std::fs::write(
            fixture.path().join("main.mag"),
            include_str!("fixtures/idle-typed-run.mag"),
        )
        .unwrap();
        let compiled = mag::compile_file(
            mag::FileCompileRequest {
                source_dir: fixture.path(),
                entry: "main.mag",
                inputs: json!({"factory_contracts": full.registry_contracts().unwrap()}),
                module_roots: &[
                    crate::mag_checkout::root().join("lib"),
                    manifest.join("../../mag/lib"),
                    manifest.join("../../examples/nefor-agent/mag/lib"),
                ],
                options: mag::CompilerOptions::default(),
            },
            None,
        )
        .unwrap();
        let project = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("mag.toml"), "version = 1\n").unwrap();
        std::fs::write(
            project.path().join("main.mag"),
            "artifact(read_json(\"artifact.json\"))",
        )
        .unwrap();
        std::fs::write(
            project.path().join("artifact.json"),
            serde_json::to_vec(&compiled["program"]).unwrap(),
        )
        .unwrap();
        let request =
            json!({"project_root":project.path(), "entry":"main.mag", "cache_dir":cache.path()});
        for status in ["miss", "hit"] {
            let reply = build(&full, request.clone()).await;
            assert_eq!(reply["kind"], "mag.loaded", "{reply:?}");
            assert_eq!(reply["build"]["status"], status);
        }

        let registry: &'static crate::graph::registry::Registry = Box::leak(Box::new(
            crate::graph::registry::Registry::example().unwrap(),
        ));
        let lacking = crate::rust_runtime::RustRuntime::new(registry).unwrap();
        // The first build under this registry caches the artifact; the
        // second is a hit, and preflight still rejects it.
        let first = build(&lacking, request.clone()).await;
        assert_eq!(first["kind"], "mag.error", "{first:?}");
        let parsed = parse_build_request(request.as_object().unwrap()).unwrap();
        let outcome = compile(
            CompileRequest::Build(parsed),
            lacking.registry_contracts().unwrap(),
        );
        let Ok(compiled) = &outcome else {
            panic!("the artifact compiles from the cache");
        };
        assert_eq!(compiled.build.as_ref().unwrap()["status"], "hit");
        let (tx, mut rx) = mpsc::channel(1);
        let info = CompileJobInfo {
            id: Some("hit".into()),
            keep: false,
        };
        finish_compile(&tx, &info, &lacking, &mut KeptPrograms::new(), outcome)
            .await
            .unwrap();
        let reply = rx.recv().await.unwrap();
        assert_eq!(reply["kind"], "mag.error", "{reply:?}");
        let message = reply["message"].as_str().unwrap();
        assert!(
            message.contains("unknown factory") && message.contains("stub"),
            "{message}"
        );
    }
}

#[tokio::test]
async fn project_build_deep_program_loads_on_miss_and_hit() {
    let project = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("mag.toml"), "version = 1\n").unwrap();
    // The result boundary's type evidence nests past serde_json's default
    // 128-level limit.
    let deep_type = (0..140).fold("Int".to_owned(), |ty, _| format!("List<{ty}>"));
    let source = format!(
        r#"type ActorId {{id: String}}
type Endpoint = ActorEndpoint(ActorId)
type Port {{endpoint: Endpoint, `type`: TypeDescriptor, type_id: SemanticTypeId, wire: String}}
type Leaf {{port: Port, steps: List<String>}}
type Flow {{steps: List<String>}}
type StoredBoundary {{`type`: TypeDescriptor, type_id: SemanticTypeId, leaves: List<Leaf>, through: List<Flow>}}
type Boundary {{from: StoredBoundary}}
type Initial {{types: Map<String, TypeDescriptor>, actors: List<String>, routes: List<String>, messages: List<String>, nodes: List<String>, kills: List<String>, result: Boundary}}
type Program {{initial: Initial, operations: List<String>}}
type Envelope {{format: String, version: Int, kind: String, program: Program}}
artifact(Envelope {{
  format: "nefor.mag",
  version: 4,
  kind: "program",
  program: Program {{
    initial: Initial {{
      types: (__map_empty(type_tag<String>()): Map<String, TypeDescriptor>),
      actors: ([]: List<String>),
      routes: ([]: List<String>),
      messages: ([]: List<String>),
      nodes: ([]: List<String>),
      kills: ([]: List<String>),
      result: Boundary {{from: StoredBoundary {{`type`: type_evidence(type_tag<{deep_type}>()), type_id: type_id(type_evidence(type_tag<{deep_type}>())), leaves: ([]: List<Leaf>), through: ([]: List<Flow>)}}}},
    }},
    operations: ([]: List<String>),
  }},
}})"#
    );
    std::fs::write(project.path().join("main.mag"), source).unwrap();
    let host = crate::test_runtime();
    let request = serde_json::json!({"project_root":project.path(), "entry":"main.mag", "cache_dir":cache.path()});
    let mut hash = None;
    for status in ["miss", "hit"] {
        let reply = project_build_tests::build(&host, request.clone()).await;
        assert_eq!(reply["kind"], "mag.loaded", "{reply:?}");
        assert_eq!(reply["build"]["status"], status);
        if let Some(hash) = &hash {
            assert_eq!(&reply["hash"], hash);
        }
        hash = Some(reply["hash"].clone());
        let bytes = serde_json::to_vec(&reply["artifact"]).unwrap();
        assert!(serde_json::from_slice::<Value>(&bytes).is_err());
    }
}

#[cfg(test)]
mod execute_tests {
    use super::*;
    use serde_json::json;

    fn host() -> crate::rust_runtime::RustRuntime {
        crate::test_runtime()
    }

    fn compile(host: &crate::rust_runtime::RustRuntime, source: &str) -> Value {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        mag::compile(
            mag::CompileRequest {
                source,
                source_dir: &root,
                inputs: json!({"factory_contracts": host.registry_contracts().unwrap()}),
                module_roots: &[
                    crate::mag_checkout::root().join("lib"),
                    root.join("../../mag/lib"),
                    root.join("../../examples/nefor-agent/mag/lib"),
                ],
                options: mag::CompilerOptions::default(),
            },
            None,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn parent_run_id_is_immediate_optional_and_fixed_at_execute() {
        let host = host();
        let artifact = compile(
            &host,
            r#"import nefor.{compile_graph, script, ShellScriptParams, Timeout}
compile_graph(script("pending", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(30)}))"#,
        );
        let (tx, mut rx) = mpsc::channel(128);
        let mut active = ActiveExecutes::new();
        for (run_id, parent, source, principal) in [
            ("root", None, "agentic-loop", "lead"),
            ("child", Some("root"), "lead-workflow", "subagent"),
            ("grandchild", Some("child"), "lead-workflow", "subagent"),
        ] {
            let mut request = json!({
                "artifact": artifact, "run_id": run_id, "session_id": "lineage-test",
                "principal": principal, "conversation_id": "conversation",
                "model_snapshot": {
                    "provider": "mock", "model": "mock", "compaction_policy": {"kind": "Disabled"},
                },
            });
            if let Some(parent) = parent {
                request["parent_run_id"] = json!(parent);
            }
            handle_execute(
                &tx,
                source,
                request.as_object().unwrap(),
                Some(run_id),
                &KeptPrograms::new(),
                (&host, &mut active),
            )
            .await
            .unwrap();
            let first = rx.try_recv().unwrap();
            let started = first;
            assert_eq!(started["kind"], "mag.run_started");
            assert_eq!(started["run_id"], run_id);
            assert_eq!(
                started.get("parent_run_id"),
                parent.map(|id| json!(id)).as_ref()
            );
            assert!(active.contains_key(run_id));
            while rx.try_recv().is_ok() {}
        }

        let mut apply = json!({
            "run_id": "grandchild", "parent_run_id": "root",
            "artifact": {"format": "nefor.mag", "version": 4, "kind": "delta",
                "delta": {"types": {}, "actors": [], "routes": [], "messages": [], "nodes": [], "kills": []}}
        }).as_object().unwrap().clone();
        handle_apply(&tx, &apply, Some("reparent"), &host, &mut active)
            .await
            .unwrap();
        let error = rx.try_recv().unwrap();
        assert_eq!(error["kind"], "mag.error");
        assert_eq!(
            error["message"],
            "mag.apply cannot replace a run parent_run_id"
        );
        assert!(rx.try_recv().is_err());

        apply.remove("parent_run_id");
        handle_apply(&tx, &apply, Some("continue"), &host, &mut active)
            .await
            .unwrap();
        let mut applied = false;
        while let Ok(body) = rx.try_recv() {
            assert_ne!(body["kind"], "mag.run_started");
            if body["kind"] == "mag.applied" {
                assert_eq!(body["in_reply_to"], "continue");
                assert_eq!(body["ok"], true);
                applied = true;
            }
        }
        assert!(applied);
        assert_eq!(active.len(), 3);
        assert_eq!(
            active["grandchild"].in_reply_to.as_deref(),
            Some("grandchild")
        );
    }

    fn stock_nodes() -> Vec<Value> {
        serde_json::from_str(include_str!(
            "../../../examples/nefor-agent/nodes/declarations.json"
        ))
        .unwrap()
    }

    #[test]
    fn configured_send_preserves_contract_bytes_and_approvals() {
        use crate::graph::registry::Registry;
        let stock = Registry::example().unwrap();
        assert_eq!(stock.send("process-exec"), Some("graph.node.process_exec"));
        assert_eq!(stock.send("retry-gate"), Some("graph.node.retry_gate"));
        assert_eq!(stock.send("model-turn"), Some("mag.model_turn"));
        assert_eq!(
            stock.send("nefor.factory.model-turn"),
            Some("mag.model_turn")
        );
        assert_eq!(stock.send("shell-script"), Some("graph.node.shell_script"));
        assert_eq!(
            stock.send("nefor.factory.process-exec"),
            Some("graph.node.process_exec")
        );
        assert_eq!(
            stock.send("nefor.factory.retry-gate"),
            Some("graph.node.retry_gate")
        );
        assert_eq!(stock.send("source"), None);
        assert_eq!(stock.send("unknown"), None);
        let frozen: Value = serde_json::from_str(include_str!("fixtures/contracts.json")).unwrap();
        assert_eq!(
            serde_json::to_vec(&stock.contracts()).unwrap(),
            serde_json::to_vec(&frozen["contracts"]).unwrap()
        );
        assert_eq!(stock.approvals(), frozen["approvals"]);
    }

    #[test]
    fn config_only_factory_requires_dispatch_at_startup() {
        let mut node = stock_nodes().remove(0);
        node["name"] = json!("config-only");
        node.as_object_mut().unwrap().remove("run");
        let load = |node: Value| {
            let registry =
                crate::graph::registry::Registry::from_json(&json!([node]).to_string()).unwrap();
            crate::rust_runtime::RustRuntime::new(Box::leak(Box::new(registry)))
        };
        let error = load(node.clone()).err().unwrap().to_string();
        assert!(
            error.contains("config-only") && error.contains("run.send"),
            "{error}"
        );
        node["run"] = json!({"send":"test.config"});
        assert_eq!(
            load(node).unwrap().registry_names().unwrap(),
            [
                "config-only",
                "dynamic-all",
                "dynamic-each",
                "dynamic-index",
                "dynamic-output",
                "dynamic-publish",
                "host-port",
                "source",
                "workflow-results",
            ]
        );
    }

    #[test]
    fn malformed_run_does_not_select_embedded_work() {
        for run in [
            Value::Null,
            json!({}),
            json!({"send":""}),
            json!({"send":42}),
        ] {
            let mut node = stock_nodes().remove(0);
            node["run"] = run;
            let error = crate::graph::registry::Registry::from_json(&json!([node]).to_string())
                .unwrap_err()
                .to_string();
            assert!(error.contains("run.send"), "{error}");
        }
    }

    #[tokio::test]
    async fn missing_downstream_declaration_rejects_before_first_dispatch() {
        let artifact = compile(
            &host(),
            r#"import nefor.{compile_graph, exec, script, ProcessExecParams, ShellScriptParams, Timeout, *>}
let first_step = script("first", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(30)})
compile_graph(first_step *> exec("last", ProcessExecParams {argv: ["true"], cwd: ".", timeout: Timeout.Seconds(30)}))"#,
        );
        let mut nodes = stock_nodes();
        nodes.retain(|node| node["name"] != "process-exec");
        let shell = nodes
            .iter_mut()
            .find(|node| node["name"] == "shell-script")
            .unwrap();
        shell["run"] = json!({"send":"test.shell"});
        let registry =
            crate::graph::registry::Registry::from_json(&serde_json::to_string(&nodes).unwrap())
                .unwrap();
        let host = crate::rust_runtime::RustRuntime::new(Box::leak(Box::new(registry))).unwrap();
        let (tx, mut rx) = mpsc::channel(128);
        let mut active = ActiveExecutes::new();
        let request = json!({
            "artifact": artifact, "run_id": "missing", "session_id": "registry-test",
            "principal": "lead", "conversation_id": "conversation",
            "model_snapshot": {"provider":"mock", "model":"mock", "compaction_policy":{"kind":"Disabled"}}
        });
        handle_execute(
            &tx,
            "agentic-loop",
            request.as_object().unwrap(),
            Some("exec"),
            &KeptPrograms::new(),
            (&host, &mut active),
        )
        .await
        .unwrap();
        let body = rx.try_recv().unwrap();
        assert_eq!(body["kind"], "mag.error", "{body:?}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("nefor.factory.process-exec"),
            "{body:?}"
        );
        assert!(rx.try_recv().is_err());
        assert!(host.drain_emits().unwrap().is_empty());
        assert!(host.run_ids().unwrap().is_empty());
        assert!(active.is_empty());
    }

    #[tokio::test]
    async fn pre_start_rejection_is_not_an_accepted_run_terminal() {
        let host = host();
        let (tx, mut rx) = mpsc::channel(4);
        let mut active = ActiveExecutes::new();
        handle_execute(
            &tx,
            "test",
            json!({"artifact":{}}).as_object().unwrap(),
            Some("rejected"),
            &KeptPrograms::new(),
            (&host, &mut active),
        )
        .await
        .unwrap();
        let body = rx.recv().await.unwrap();
        assert_eq!(body["kind"], "mag.error");
        assert_eq!(body["in_reply_to"], "rejected");
        assert!(host.run_ids().unwrap().is_empty());
        assert!(active.is_empty());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn idle_writer_and_terminal_stdin_faults_wake_and_teardown() {
        for writer_closed in [false, true] {
            let host = host();
            assert!(
                host.begin_run_with_metadata(crate::kernel::RunMetadata {
                    run_id: "idle",
                    run_name: "idle",
                    session_id: Some("teardown-test"),
                    principal: None,
                    conversation_id: None,
                    model_snapshot: None,
                    parent_run_id: None,
                })
                .unwrap()
                .ok
            );
            let (tx, rx) = mpsc::channel(128);
            let (input, mut incoming) = mpsc::channel(4);
            if writer_closed {
                drop(rx);
            } else {
                input
                    .send(Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "stream did not contain valid UTF-8",
                    )))
                    .await
                    .unwrap();
            }
            let outcome = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                run_dispatch_loop(&tx, &mut incoming, &host),
            )
            .await
            .unwrap();
            assert!(outcome.is_err());
            assert!(host.run_ids().unwrap().is_empty());
        }
    }
}

#[cfg(test)]
mod contract_snapshot {
    use super::*;

    /// The compiler's cache identity includes the exported contract bytes, so
    /// any change here turns every cached compile into a miss.
    #[test]
    fn exported_contracts_and_approvals_match_the_frozen_snapshot() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::rust_runtime::RustRuntime::new(Box::leak(Box::new(
            crate::graph::registry::Registry::example().unwrap(),
        )))
        .unwrap();
        let exported = serde_json::json!({
            "contracts": host.registry_contracts().unwrap(),
            "approvals": host.registry_approvals().unwrap(),
        });
        let actual = serde_json::to_string_pretty(&exported).unwrap() + "\n";
        let frozen = std::fs::read_to_string(root.join("tests/fixtures/contracts.json")).unwrap();
        assert!(
            actual == frozen,
            "exported contracts differ from tests/fixtures/contracts.json"
        );
    }
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;

#[test]
fn draft_schema_reports_parse_and_type_errors_separately() {
    let mut request = serde_json::json!({"kind":"mag.schema", "id":"draft",
        "schema":{"version":mag::schema::SCHEMA_VERSION,"root":{"kind":"bool"}}});
    let ask = |request: &Value| Value::Object(schema_result(request.as_object().unwrap()));
    let offer = ask(&request);
    assert_eq!(offer["kind"], "mag.schema_result");
    assert_eq!(offer["id"], "draft");
    assert_eq!(offer["json_schema"]["type"], "boolean");
    request["source"] = Value::from("[");
    assert_eq!(ask(&request)["validation"]["error"]["excerpt"], "[");
    request["source"] = Value::from("123");
    assert!(ask(&request)["validation"]["violations"][0].is_object());
    request["source"] = Value::from("false");
    assert_eq!(ask(&request)["validation"]["value"], false);
    request["schema"] = Value::Null;
    assert!(ask(&request)["error"].is_string());
}
