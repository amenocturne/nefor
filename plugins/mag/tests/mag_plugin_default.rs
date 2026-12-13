#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "consumer/graph_analysis.rs"]
mod graph_analysis;
#[path = "consumer/nefor_book.rs"]
mod nefor_book;
#[path = "../src/rust_runtime.rs"]
mod rust_runtime;
mod structured_output_lua;
#[path = "../src/work_bridge.rs"]
mod work_bridge;

pub mod bridge {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/bridge.rs"));

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;

        fn obj(value: Value) -> Map<String, Value> {
            value.as_object().expect("object").clone()
        }

        fn provider_invoke(
            request_id: &str,
            provider: &str,
            messages: Value,
        ) -> Map<String, Value> {
            obj(json!({
                "kind": "tool.invoke",
                "class": "provider",
                "id": request_id,
                "name": provider,
                "args": {
                    "conversation_id": "conversation-stable",
                    "model": "opus",
                    "system": "be helpful",
                    "tools": [{"name": "read_file"}],
                    "input": {"messages": messages}
                }
            }))
        }

        fn event(
            request_id: &str,
            provider: &str,
            name: &str,
            fields: Value,
        ) -> Map<String, Value> {
            let mut body = fields.as_object().expect("fields").clone();
            body.insert("kind".into(), Value::String(PROVIDER_EVENT.into()));
            body.insert("provider".into(), Value::String(provider.into()));
            body.insert("request_id".into(), Value::String(request_id.into()));
            body.insert("event".into(), Value::String(name.into()));
            body
        }

        #[test]
        fn provider_invoke_emits_one_thin_manager_request() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            let messages = json!([
                {"role": "user", "content": "first"},
                {"role": "assistant", "content": "second"},
                {"role": "user", "content": "third"}
            ]);
            let mut invoke = provider_invoke("req-1", "provider-a", messages.clone());
            let invocation = json!({"run_id": "run-1", "actor_id": "worker"});
            invoke.insert("invocation".into(), invocation.clone());
            let out = bridge.translate_emit(invoke).unwrap();

            assert_eq!(out.len(), 1);
            assert_eq!(out[0]["kind"], PROVIDER_INVOKE_REQUEST);
            assert_eq!(out[0]["provider"], "provider-a");
            assert_eq!(out[0]["request_id"], "req-1");
            assert_eq!(out[0]["conversation_id"], "conversation-stable");
            assert_eq!(out[0]["invocation"], invocation);
            assert!(out[0].get("input").is_none());
            assert!(out[0].get("messages").is_none());
            assert!(out[0].get("system").is_none());
            assert!(out[0].get("tool_specs").is_none());
            assert!(out[0].get("chat_id").is_none());
            let wire = serde_json::to_string(&out).expect("serialize");
            assert!(!wire.contains("first"));
            assert!(!wire.contains(".chat."));
            assert!(!wire.contains("history"));
        }

        #[test]
        fn request_local_definitions_forward_without_global_registration() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            let specs = json!([{"name":"local_result", "owner":"runtime", "description":"scoped",
                "parameters":{"type":"object", "required":["text"], "properties":{"text":{"type":"string"}}},
                "execution":{"kind":"routed"}}]);
            let mut invoke = provider_invoke("scoped", "provider-a", json!([]));
            invoke["args"]["tool_specs"] = specs.clone();
            let translated = bridge.translate_emit(invoke).unwrap();
            assert_eq!(translated[0]["tool_specs"], specs);
            let ordinary = bridge
                .translate_emit(provider_invoke("ordinary", "provider-a", json!([])))
                .unwrap();
            assert!(ordinary[0].get("tool_specs").is_none());
        }

        #[test]
        fn provider_results_correlate_out_of_order() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-a", "provider-a", json!([])))
                .unwrap();
            bridge
                .translate_emit(provider_invoke("req-b", "provider-a", json!([])))
                .unwrap();
            let b = event("req-b", "provider-a", "completed", json!({"text": "B"}));
            let a = event("req-a", "provider-a", "completed", json!({"text": "A"}));
            assert_eq!(
                bridge
                    .take_reply(b["kind"].as_str().unwrap(), &b)
                    .unwrap()
                    .request_id,
                "req-b"
            );
            assert_eq!(
                bridge
                    .take_reply(a["kind"].as_str().unwrap(), &a)
                    .unwrap()
                    .request_id,
                "req-a"
            );
        }

        #[test]
        fn cancellation_uses_request_id_and_late_output_is_ignored() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-1", "provider-a", json!([])))
                .unwrap();
            let cancel = bridge
                .translate_emit(obj(json!({"kind": "tool.cancel", "id": "req-1"})))
                .unwrap();
            assert_eq!(
                cancel,
                vec![obj(json!({
                    "kind": PROVIDER_CANCEL_REQUEST,
                    "provider": "provider-a",
                    "request_id": "req-1"
                }))]
            );
            let late = event("req-1", "provider-a", "completed", json!({"text": "late"}));
            assert!(bridge
                .take_reply(late["kind"].as_str().unwrap(), &late)
                .is_none());
        }

        #[test]
        fn canonical_events_are_self_correlated_and_only_terminal_settles() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-1", "provider-a", json!([])))
                .unwrap();
            for name in ["text_delta", "reasoning_delta", "retry", "usage"] {
                let body = event("req-1", "provider-a", name, json!({"text": "chunk"}));
                let kind = body["kind"].as_str().unwrap();
                assert_eq!(
                    bridge.provider_request_id(CONVERSATION_MANAGER, kind, &body),
                    Some("req-1")
                );
                assert!(bridge.take_reply(kind, &body).is_none());
            }
            let tool = event(
                "req-1",
                "provider-a",
                "tool_call",
                json!({
                    "id": "call-1", "name": "read_file", "arguments": {"path": "x"}
                }),
            );
            assert!(bridge
                .take_reply(tool["kind"].as_str().unwrap(), &tool)
                .is_none());
            let done = event("req-1", "provider-a", "completed", json!({"text": ""}));
            let reply = bridge
                .take_reply(done["kind"].as_str().unwrap(), &done)
                .unwrap();
            assert_eq!(reply.result.unwrap()["tool_calls"][0]["name"], "read_file");
        }

        #[test]
        fn provider_native_lifecycle_never_enters_terminal_tool_calls() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-native", "chatgpt", json!([])))
                .unwrap();
            for (name, fields) in [
                (
                    "tool_execution_started",
                    json!({
                        "tool_call_id": "web-1", "name": "web_search",
                        "arguments": {"action": "search", "query": "rust"}
                    }),
                ),
                (
                    "tool_execution_completed",
                    json!({
                        "tool_call_id": "web-1", "name": "web_search",
                        "arguments": {"action": "search", "query": "rust"},
                        "result": {"status": "completed"}
                    }),
                ),
            ] {
                let lifecycle = event("req-native", "chatgpt", name, fields);
                let kind = lifecycle["kind"].as_str().unwrap();
                assert_eq!(
                    bridge.provider_request_id(CONVERSATION_MANAGER, kind, &lifecycle),
                    Some("req-native")
                );
                assert!(bridge.take_reply(kind, &lifecycle).is_none());
            }
            let done = event(
                "req-native",
                "chatgpt",
                "completed",
                json!({"text": "answer", "finish_reason": "stop"}),
            );
            let result = bridge
                .take_reply(done["kind"].as_str().unwrap(), &done)
                .unwrap()
                .result
                .unwrap();
            assert_eq!(result["text"], "answer");
            assert!(result.get("tool_calls").is_none());
        }

        #[test]
        fn provider_context_reaches_the_kernel_reply_unchanged() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-1", "chatgpt", json!([])))
                .unwrap();
            let context = json!({
                "provider": "chatgpt",
                "format": "chatgpt.responses.output_items.v1",
                "model": "gpt-5.6-sol",
                "artifact": {"items": [{
                    "type": "reasoning", "encrypted_content": "sealed"
                }]}
            });
            let done = event(
                "req-1",
                "chatgpt",
                "completed",
                json!({"text": "", "provider_context": context}),
            );
            let result = bridge
                .take_reply(done["kind"].as_str().unwrap(), &done)
                .expect("terminal reply")
                .result
                .expect("successful result");
            assert_eq!(result["provider_context"], context);
        }

        #[test]
        fn error_event_settles_as_kernel_error_and_unknown_is_ignored() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-1", "provider-a", json!([])))
                .unwrap();
            let wrong = event("req-1", "provider-b", "completed", json!({"text": "wrong"}));
            assert!(bridge
                .take_reply(wrong["kind"].as_str().unwrap(), &wrong)
                .is_none());
            let failed = event(
                "req-1",
                "provider-a",
                "error",
                json!({"message": "overloaded"}),
            );
            let reply = bridge
                .take_reply(failed["kind"].as_str().unwrap(), &failed)
                .unwrap();
            assert_eq!(reply.error.as_deref(), Some("overloaded"));
            assert!(reply.result.is_none());
        }

        #[test]
        fn canonical_nested_result_settles_text_and_tool_calls_once() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-result", "chatgpt", json!([])))
                .unwrap();
            let terminal = event(
                "req-result",
                "chatgpt",
                "completed",
                json!({"result": {
                    "text": "typed answer",
                    "finish_reason": "tool_calls",
                    "tool_calls": [{
                        "id": "call-1", "name": "read_file", "arguments": {"path": "x"}
                    }]
                }}),
            );
            let result = bridge
                .take_reply(terminal["kind"].as_str().unwrap(), &terminal)
                .expect("nested output settles")
                .result
                .expect("successful result");
            assert_eq!(result["text"], "typed answer");
            assert_eq!(result["finish_reason"], "tool_calls");
            assert_eq!(result["tool_calls"][0]["name"], "read_file");
            assert!(bridge
                .take_reply(terminal["kind"].as_str().unwrap(), &terminal)
                .is_none());
        }

        #[test]
        fn canonical_nested_result_and_top_level_shapes_settle_once() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-result", "provider-a", json!([])))
                .unwrap();
            let result = event(
                "req-result",
                "provider-a",
                "completed",
                json!({"result": {"text": "nested result", "finish_reason": "stop"}}),
            );
            assert_eq!(
                bridge
                    .take_reply(result["kind"].as_str().unwrap(), &result)
                    .unwrap()
                    .result
                    .unwrap(),
                json!({"text": "nested result", "finish_reason": "stop"})
            );

            bridge
                .translate_emit(provider_invoke("req-top", "provider-b", json!([])))
                .unwrap();
            let top = event(
                "req-top",
                "provider-b",
                "completed",
                json!({"text": "top-level", "finish_reason": "stop"}),
            );
            assert_eq!(
                bridge
                    .take_reply(top["kind"].as_str().unwrap(), &top)
                    .unwrap()
                    .result
                    .unwrap(),
                json!({"text": "top-level", "finish_reason": "stop"})
            );
        }

        #[test]
        fn terminal_tool_calls_do_not_duplicate_aggregated_stream_calls() {
            let mut bridge = CapabilityBridge::new("tool-gate", "actions");
            bridge
                .translate_emit(provider_invoke("req-tools", "provider-a", json!([])))
                .unwrap();
            let split = event(
                "req-tools",
                "provider-a",
                "tool_call",
                json!({"id": "call-1", "name": "read_file", "arguments": {"path": "x"}}),
            );
            assert!(bridge
                .take_reply(split["kind"].as_str().unwrap(), &split)
                .is_none());
            let done = event(
                "req-tools",
                "provider-a",
                "completed",
                json!({"result": {"finish_reason": "tool_calls", "tool_calls": [{
                    "id": "call-1", "name": "read_file", "arguments": {"path": "x"}
                }]}}),
            );
            let result = bridge
                .take_reply(done["kind"].as_str().unwrap(), &done)
                .unwrap()
                .result
                .unwrap();
            assert_eq!(result["tool_calls"].as_array().unwrap().len(), 1);
        }

        #[test]
        fn tool_gate_translation_is_unchanged() {
            let mut bridge = CapabilityBridge::new("custom-gate", "actions");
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
            let mut bridge = CapabilityBridge::new("custom-gate", "actions");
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

    #[test]
    fn typed_json_validation_distinguishes_invalid_json_from_type_mismatch() {
        let lua = Lua::new();
        let data = tempfile::tempdir().unwrap();
        install_nefor(&lua, data.path().to_str().unwrap().to_owned(), None).unwrap();
        lua.load(
            r#"
            local validate = nefor.typed_json.validate
            local schema = {version = 2, root = {kind = "string"}}
            local valid = validate(schema, '"hello"')
            assert(valid.ok == true and valid.value == "hello")

            local mismatch = validate(schema, '42')
            assert(mismatch.ok == false and not mismatch.error)
            local violation = mismatch.violations[1]
            assert(violation.path == "$" and violation.code == "wrong_type")
            assert(violation.expected == "String" and violation.actual == "int")
            assert(#violation.message > 0)

            local malformed = validate(schema, '{')
            assert(malformed.ok == false)
            local err = malformed.error
            assert(err.kind == "invalid_json" and err.code == "invalid_json")
            assert(#err.message > 0 and err.line == 1 and err.column == 1)
            assert(err.excerpt == "{" and err.excerpt_start_column == 1)
        "#,
        )
        .exec()
        .unwrap();
    }

    fn check_invalid_utf8_draft(operation: &str) {
        let data = tempfile::tempdir().unwrap();
        let data_root = data.path().to_str().unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lua = Lua::new();
        set_kernel_path(
            &lua,
            &repo.join("plugins/mag/lua/mag-kernel"),
            &[repo.join("lua")],
        )
        .unwrap();
        install_nefor(&lua, data_root.to_owned(), None).unwrap();
        lua.load(include_str!(
            "../../../tests/lua/mag-kernel/structured_output_test.lua"
        ))
        .call::<()>(operation)
        .unwrap();
    }

    #[test]
    fn host_draft_invalid_utf8_submit_is_rejected() {
        check_invalid_utf8_draft("submit");
    }

    #[test]
    fn host_draft_invalid_utf8_matching_edit_is_rejected() {
        check_invalid_utf8_draft("edit");
    }

    #[test]
    fn host_draft_validator_reports_locations_and_preserves_canonical_schema() {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        install_mag_validation(&lua, &nefor).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        lua.load(r#"
          local schema = {version=2,root={kind='record',fields={{name='value',schema={kind='int'}}}}}
          local visible = nefor.typed_json.schema(schema)
          assert(visible.properties.value.type == 'integer')
          assert(visible.properties.value.properties == nil)
          local syntax = nefor.typed_json.validate(schema, '{\n  "value": }')
          assert(not syntax.ok and syntax.error.code == 'invalid_json')
          assert(syntax.error.line == 2 and syntax.error.column > 0)
          assert(syntax.error.excerpt:find('value', 1, true))
          local semantic = nefor.typed_json.validate(schema, '{"value":"wrong"}')
          assert(not semantic.ok and semantic.violations[1].path == '$.value')
          assert(nefor.typed_json.validate(schema, '{"value":3}').ok)
        "#).exec().unwrap();
    }
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));

/// The work host the graph runtime loads.
#[allow(dead_code)]
fn work_host() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel/work-host.lua")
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
            initial: serde_json::json!({"actors": [{"id":"answer", "factory":"structured-output",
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
                "factory": "nefor.factory.structured-output",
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
    fn provider_tool_lifecycle_observation_is_closed_and_sanitized() {
        let completed = serde_json::json!({
            "event": "tool_execution_completed",
            "request_id": "request-1",
            "tool_call_id": "web-1",
            "name": "web_search",
            "arguments": {"action": "search", "query": "rust"},
            "result": {"status": "completed"},
            "provider_context": {"artifact": {"encrypted": "sealed"}},
            "extra": {"response_body": "private"}
        });
        assert_eq!(
            provider_tool_lifecycle_observation(completed.as_object().unwrap()).unwrap(),
            serde_json::json!({
                "kind": "tool_execution_completed",
                "tool_call_id": "web-1",
                "name": "web_search",
                "arguments": {"action": "search", "query": "rust"},
                "result": {"status": "completed"}
            })
        );

        let long_error = "x".repeat(PROVIDER_TOOL_ERROR_LIMIT + 20);
        let failed = serde_json::json!({
            "event": "tool_execution_failed",
            "tool_call_id": "web-2",
            "name": "web_search",
            "arguments": {},
            "error": long_error
        });
        let observed = provider_tool_lifecycle_observation(failed.as_object().unwrap()).unwrap();
        let error = observed["error"].as_str().unwrap();
        assert_eq!(error.chars().count(), PROVIDER_TOOL_ERROR_LIMIT + 1);
        assert!(error.ends_with('…'));

        for invalid in [
            serde_json::json!({
                "event": "tool_execution_started", "tool_call_id": "", "name": "web_search",
                "arguments": {}
            }),
            serde_json::json!({
                "event": "tool_execution_started", "tool_call_id": "web", "name": "web_search",
                "arguments": []
            }),
            serde_json::json!({
                "event": "tool_execution_completed", "tool_call_id": "web", "name": "web_search",
                "arguments": {}
            }),
        ] {
            assert!(provider_tool_lifecycle_observation(invalid.as_object().unwrap()).is_none());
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
    fn loaded_body_carries_hash_and_artifact() {
        let b = loaded_body(
            Some("load-1"),
            "sha256:abc",
            serde_json::json!({"actors": []}),
            &["stub".to_owned(), "llm".to_owned()],
            serde_json::json!([{"identity": "nefor.factory.stub"}]),
        );
        assert_eq!(b.get("kind").and_then(Value::as_str), Some("mag.loaded"));
        assert_eq!(b.get("in_reply_to").and_then(Value::as_str), Some("load-1"));
        assert_eq!(b.get("hash").and_then(Value::as_str), Some("sha256:abc"));
        assert!(b.get("artifact").and_then(Value::as_object).is_some());
        let factories = b
            .get("factories")
            .and_then(Value::as_array)
            .expect("factories");
        assert!(factories.iter().any(|f| f.as_str() == Some("llm")));
        assert_eq!(b["factory_contracts"][0]["identity"], "nefor.factory.stub");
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
            "actors": [{"id": "answer", "factory": "nefor.factory.llm", "type_arguments": [], "input":port("answer","in"), "outputs":[port("answer","out")],
                "params": {"$mag": "packed-value", "value": {}}}],
            "routes": [], "messages": [], "nodes": [], "kills": [], "result": {"from":boundary("answer", "out")}
        });
        let envelope = serde_json::json!({"format":"nefor.mag","version":4,"kind":"program",
            "program":{"initial":artifact,"operations":[]}});
        let modification = artifact_modification(&envelope).expect("valid artifact");
        assert_eq!(modification["actors"][0]["factory"], "nefor.factory.llm");
        assert_eq!(
            modification["actors"][0]["type_arguments"],
            serde_json::json!([])
        );
    }

    #[test]
    fn artifact_boundary_preserves_structural_result_metadata() {
        let artifact = serde_json::json!({
            "types": {},
            "actors": [{"id": "answer", "factory": "nefor.factory.llm", "type_arguments": [], "input":port("answer","in"), "outputs":[port("answer","out")],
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
            initial: json!({"actors": [{"id":"a", "factory":"nefor.factory.llm"}]}),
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
                    "factory": "nefor.factory.structured-output",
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
                    "factory": "nefor.factory.llm",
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
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[root.join("../../lua")],
            // Kernel factories write drafts under the data root; keep them out of the source tree.
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
            None,
        )
        .unwrap()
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
        let body = rx.recv().await.unwrap().body;
        let Body::Event(body) = body else {
            panic!("body")
        };
        body
    }

    #[test]
    fn project_build_decodes_deep_exact_values_and_rejects_trailing_data() {
        let bytes = format!("{}0{}\n", "[".repeat(300), "]".repeat(300));
        assert!(serde_json::from_str::<Value>(&bytes).is_err());
        let value = decode_build_artifact(bytes.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&value).unwrap(), bytes.trim());
        assert!(decode_build_artifact(b"{} {}").is_err());
    }

    fn ingress_event(body: Value) -> Result<Envelope, TransportError> {
        Ok(Envelope::event(
            nefor_protocol::PluginName::engine(),
            nefor_protocol::Timestamp::now(),
            body.as_object().unwrap().clone(),
        ))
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
        let Body::Event(reply) = out_rx.try_recv().unwrap().body else {
            panic!("expected pong");
        };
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
        let compiled = mag::compile_file_with_inputs_and_module_roots_and_options_and_syntax(
            fixture.path(),
            "main.mag",
            json!({"factory_contracts": full.registry_contracts().unwrap()}),
            &[
                crate::mag_checkout::root().join("lib"),
                manifest.join("../../mag/lib"),
                manifest.join("../../examples/nefor-agent/mag/lib"),
            ],
            mag::CompilerOptions::default(),
            mag::SyntaxMode::New,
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

        let declarations: Vec<Value> = serde_json::from_str(include_str!(
            "../../../examples/nefor-agent/runtime/mag-nodes.json"
        ))
        .unwrap();
        let mut registry = crate::graph::registry::Registry::new();
        for declaration in declarations {
            if declaration["name"] != "stub" {
                registry.register(declaration).unwrap();
            }
        }
        let registry: &'static crate::graph::registry::Registry = Box::leak(Box::new(registry));
        let lacking = crate::rust_runtime::RustRuntime::load_with_registry(
            &crate::work_host(),
            &[manifest.join("../../lua")],
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
            registry,
        )
        .unwrap();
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
        finish_compile(&tx, Some("hit"), &lacking, outcome)
            .await
            .unwrap();
        let Body::Event(reply) = rx.recv().await.unwrap().body else {
            panic!("an event reply");
        };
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
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let host = crate::rust_runtime::RustRuntime::load(
        &crate::work_host(),
        &[root.join("../../lua")],
        concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
        None,
    )
    .unwrap();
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
mod output_admission_tests {
    use super::*;
    use serde_json::json;

    fn host() -> crate::rust_runtime::RustRuntime {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[root.join("../../lua")],
            // Kernel factories write drafts under the data root; keep them out of the source tree.
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
            None,
        )
        .unwrap()
    }

    fn compile(host: &crate::rust_runtime::RustRuntime, source: &str) -> Value {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
            source,
            &root,
            json!({"factory_contracts": host.registry_contracts().unwrap()}),
            &[
                crate::mag_checkout::root().join("lib"),
                root.join("../../mag/lib"),
                root.join("../../examples/nefor-agent/mag/lib"),
            ],
            mag::CompilerOptions::default(),
            mag::SyntaxMode::New,
        )
        .unwrap()
    }

    fn program(host: &crate::rust_runtime::RustRuntime) -> Value {
        compile(
            host,
            r#"import nefor.{compile_graph, source, identity, >>>}
compile_graph(source("input", "MARKER") >>> identity<String>("answer"))"#,
        )
    }

    fn replace_marker(value: &mut Value, text: &str) {
        match value {
            Value::String(s) if s == "MARKER" => *s = text.to_owned(),
            Value::Array(items) => items.iter_mut().for_each(|item| replace_marker(item, text)),
            Value::Object(fields) => fields
                .values_mut()
                .for_each(|item| replace_marker(item, text)),
            _ => (),
        }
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
        let mut bridge = CapabilityBridge::new("gate", "actions");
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
                (&host, &mut active, &mut bridge),
            )
            .await
            .unwrap();
            let first = rx.try_recv().unwrap();
            let Body::Event(started) = first.body else {
                panic!("expected a run start")
            };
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
        handle_apply(
            &tx,
            &apply,
            Some("reparent"),
            &host,
            &mut active,
            &mut bridge,
        )
        .await
        .unwrap();
        let Body::Event(error) = rx.try_recv().unwrap().body else {
            panic!("expected an error")
        };
        assert_eq!(error["kind"], "mag.error");
        assert_eq!(
            error["message"],
            "mag.apply cannot replace a run parent_run_id"
        );
        assert!(rx.try_recv().is_err());

        apply.remove("parent_run_id");
        handle_apply(
            &tx,
            &apply,
            Some("continue"),
            &host,
            &mut active,
            &mut bridge,
        )
        .await
        .unwrap();
        let mut applied = false;
        while let Ok(message) = rx.try_recv() {
            if let Body::Event(body) = message.body {
                assert_ne!(body["kind"], "mag.run_started");
                if body["kind"] == "mag.applied" {
                    assert_eq!(body["in_reply_to"], "continue");
                    assert_eq!(body["ok"], true);
                    applied = true;
                }
            }
        }
        assert!(applied);
        assert_eq!(active.len(), 3);
        assert_eq!(
            active["grandchild"].in_reply_to.as_deref(),
            Some("grandchild")
        );
    }

    #[tokio::test]
    async fn accepted_giant_terminal_releases_kernel_and_allows_later_run() {
        let host = host();
        let mut artifact = program(&host);
        replace_marker(&mut artifact, &"x".repeat(16 * 1024 * 1024));
        let (tx, mut rx) = mpsc::channel(128);
        let mut active = ActiveExecutes::new();
        let mut bridge = CapabilityBridge::new("gate", "actions");
        let request = json!({"artifact":artifact,"run_id":"giant","session_id":"admission-test"});
        handle_execute(
            &tx,
            "test",
            request.as_object().unwrap(),
            Some("execute-giant"),
            (&host, &mut active, &mut bridge),
        )
        .await
        .unwrap();
        assert!(active.is_empty());
        assert!(host.run_ids().unwrap().is_empty());
        let mut terminal = Vec::new();
        while let Ok(message) = rx.try_recv() {
            if let Body::Event(body) = message.body {
                assert_ne!(body["kind"], "mag.error");
                if body["kind"] == RUN_RESULT_KIND {
                    terminal.push(body);
                }
            }
        }
        assert_eq!(terminal.len(), 1);
        assert_eq!(terminal[0]["status"], "failed");
        assert_eq!(terminal[0]["failure"], "output_delivery");
        assert_eq!(terminal[0]["in_reply_to"], "execute-giant");
        assert!(terminal[0]["error"]
            .as_str()
            .unwrap()
            .contains("effects may have occurred"));
        let request =
            json!({"artifact":program(&host),"run_id":"later","session_id":"admission-test"});
        handle_execute(
            &tx,
            "test",
            request.as_object().unwrap(),
            Some("execute-later"),
            (&host, &mut active, &mut bridge),
        )
        .await
        .unwrap();
        let mut completed = false;
        while let Ok(message) = rx.try_recv() {
            if let Body::Event(body) = message.body {
                if body["kind"] == RUN_RESULT_KIND {
                    assert_eq!(body["status"], "completed");
                    completed = true;
                }
            }
        }
        assert!(completed);
    }

    #[tokio::test]
    async fn giant_capability_request_fails_its_firing_without_wire_publication() {
        let host = host();
        let mut artifact = compile(
            &host,
            r#"import nefor.{compile_graph, script, ShellScriptParams, Timeout}
compile_graph(script("shell", ShellScriptParams {script: "MARKER", cwd: ".", timeout: Timeout.Seconds(30)}))"#,
        );
        replace_marker(&mut artifact, &"x".repeat(16 * 1024 * 1024));
        let (tx, mut rx) = mpsc::channel(128);
        let mut active = ActiveExecutes::new();
        let mut bridge = CapabilityBridge::new("gate", "actions");
        let request =
            json!({"artifact":artifact,"run_id":"capability","session_id":"admission-test"});
        handle_execute(
            &tx,
            "test",
            request.as_object().unwrap(),
            Some("execute-capability"),
            (&host, &mut active, &mut bridge),
        )
        .await
        .unwrap();
        assert!(host.run_ids().unwrap().is_empty());
        assert!(active.is_empty());
        let mut terminal = Vec::new();
        while let Ok(message) = rx.try_recv() {
            if let Body::Event(body) = message.body {
                assert_ne!(body["kind"], "gate.tool.invoke");
                assert_ne!(body["kind"], "mag.error");
                if body["kind"] == RUN_RESULT_KIND {
                    terminal.push(body);
                }
            }
        }
        assert_eq!(terminal.len(), 1);
        assert_eq!(terminal[0]["in_reply_to"], "execute-capability");
        assert!(serde_json::to_string(&terminal[0])
            .unwrap()
            .contains("output admission failed"));
    }

    #[tokio::test]
    async fn deferred_giant_output_cancels_parallel_branch_and_late_reply_is_inert() {
        let host = host();
        let artifact = compile(
            &host,
            r#"import nefor.{compile_graph, script, ShellScriptParams, Timeout, &&&}
let left = script("left", ShellScriptParams {script: "left", cwd: ".", timeout: Timeout.Seconds(30)})
let right = script("right", ShellScriptParams {script: "right", cwd: ".", timeout: Timeout.Seconds(30)})
compile_graph(left &&& right)"#,
        );
        let (tx, mut rx) = mpsc::channel(128);
        let mut active = ActiveExecutes::new();
        let mut bridge = CapabilityBridge::new("gate", "actions");
        let request =
            json!({"artifact":artifact,"run_id":"parallel","session_id":"admission-test"});
        handle_execute(
            &tx,
            "test",
            request.as_object().unwrap(),
            Some("execute-parallel"),
            (&host, &mut active, &mut bridge),
        )
        .await
        .unwrap();
        let mut calls = Vec::new();
        while let Ok(message) = rx.try_recv() {
            if let Body::Event(body) = message.body {
                if body["kind"] == "action.request" {
                    calls.push(body["id"].as_str().unwrap().to_owned());
                }
            }
        }
        assert_eq!(calls.len(), 2);
        let unrelated = json!({"kind": "action.result", "caller": "basic-tools", "id": calls[0], "error": "wrong caller"});
        handle_event(
            &tx,
            "actions",
            unrelated.as_object().unwrap(),
            &host,
            &mut active,
            &mut bridge,
        )
        .await
        .unwrap();
        assert!(bridge.owns_action(&calls[0]));
        assert!(!active.is_empty());
        let reply = json!({"kind": "action.result", "caller": "mag", "id": calls[0], "output": {"stdout": "x".repeat(16 * 1024 * 1024), "stderr": "", "termination": {"kind":"code","code":0}}});
        handle_event(
            &tx,
            "actions",
            reply.as_object().unwrap(),
            &host,
            &mut active,
            &mut bridge,
        )
        .await
        .unwrap();
        assert!(active.is_empty());
        assert!(host.run_ids().unwrap().is_empty());
        let mut cancelled = false;
        let mut terminals = 0;
        while let Ok(message) = rx.try_recv() {
            if let Body::Event(body) = message.body {
                if body["kind"] == "action.cancel" && body["id"] == calls[1] {
                    cancelled = true;
                }
                if body["kind"] == RUN_RESULT_KIND {
                    assert!(cancelled, "teardown must be visible before terminal consumers query canonical context");
                    assert_eq!(body["status"], "failed");
                    assert_eq!(body["failure"], "output_delivery");
                    terminals += 1;
                }
            }
        }
        assert!(cancelled);
        assert_eq!(terminals, 1);
        assert!(host
            .bus_response(&calls[1], None, Some("late"), None)
            .unwrap()
            .is_none());
        assert!(host.drain_emits().unwrap().is_empty());
    }

    fn stock_nodes() -> Vec<Value> {
        serde_json::from_str(include_str!(
            "../../../examples/nefor-agent/runtime/mag-nodes.json"
        ))
        .unwrap()
    }

    #[test]
    fn configured_send_preserves_contract_bytes_and_approvals() {
        use crate::graph::registry::Registry;
        let stock = Registry::shipped().unwrap();
        assert_eq!(stock.send("process-exec"), Some("graph.node.process_exec"));
        assert_eq!(stock.send("retry-gate"), Some("graph.node.retry_gate"));
        assert_eq!(stock.send("shell-script"), None);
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
        let load = |node: Value| {
            let registry =
                crate::graph::registry::Registry::from_json(&json!([node]).to_string()).unwrap();
            crate::rust_runtime::RustRuntime::load_with_registry(
                &crate::work_host(),
                &[PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lua")],
                concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
                Box::leak(Box::new(registry)),
            )
        };
        let error = load(node.clone()).err().unwrap().to_string();
        assert!(
            error.contains("config-only") && error.contains("run.send"),
            "{error}"
        );
        node["run"] = json!({"send":"test.config"});
        assert_eq!(
            load(node).unwrap().registry_names().unwrap(),
            ["config-only"]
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
            r#"import nefor.{compile_graph, script, source, ShellScriptParams, Timeout, *>}
let first_step = script("first", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(30)})
compile_graph(first_step *> source("last", "done"))"#,
        );
        let mut nodes = stock_nodes();
        nodes.retain(|node| node["name"] != "source");
        let shell = nodes
            .iter_mut()
            .find(|node| node["name"] == "shell-script")
            .unwrap();
        shell["run"] = json!({"send":"test.shell"});
        let registry =
            crate::graph::registry::Registry::from_json(&serde_json::to_string(&nodes).unwrap())
                .unwrap();
        let host = crate::rust_runtime::RustRuntime::load_with_registry(
            &crate::work_host(),
            &[PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lua")],
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
            Box::leak(Box::new(registry)),
        )
        .unwrap();
        let (tx, mut rx) = mpsc::channel(128);
        let mut active = ActiveExecutes::new();
        let mut bridge = CapabilityBridge::new("gate", "actions");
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
            (&host, &mut active, &mut bridge),
        )
        .await
        .unwrap();
        let Body::Event(body) = rx.try_recv().unwrap().body else {
            panic!("expected rejection")
        };
        assert_eq!(body["kind"], "mag.error", "{body:?}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("nefor.factory.source"),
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
        let mut bridge = CapabilityBridge::new("gate", "actions");
        handle_execute(
            &tx,
            "test",
            json!({"artifact":{}}).as_object().unwrap(),
            Some("rejected"),
            (&host, &mut active, &mut bridge),
        )
        .await
        .unwrap();
        let Body::Event(body) = rx.recv().await.unwrap().body else {
            panic!("event")
        };
        assert_eq!(body["kind"], "mag.error");
        assert_eq!(body["in_reply_to"], "rejected");
        assert!(host.run_ids().unwrap().is_empty());
        assert!(active.is_empty());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn rejected_terminal_fallback_is_once_only() {
        let (tx, mut rx) = mpsc::channel(4);
        let rc = RunCompletion {
            image_references: None,
            result: Some(json!("x".repeat(16 * 1024 * 1024))),
        };
        send_terminal(&tx, run_result_ok(Some("execute"), "run", &rc, 1))
            .await
            .unwrap();
        let Body::Event(body) = rx.recv().await.unwrap().body else {
            panic!("event")
        };
        assert_eq!(body["status"], "failed");
        assert!(rx.try_recv().is_err());
        let long_id = "x".repeat(16 * 1024 * 1024);
        assert!(
            send_terminal(&tx, run_result_ok(Some(&long_id), "run", &rc, 1))
                .await
                .is_err()
        );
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
                    session_id: Some("admission-test"),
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
                input.send(Err(TransportError::InvalidUtf8)).await.unwrap();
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

#[tokio::test]
async fn mag_data_root_precedence() {
    use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, SystemBody, Timestamp};
    use std::{fs, path::Path, process::Stdio, time::Duration};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;
    use tokio::time::timeout;

    let temp = tempfile::tempdir().unwrap();
    let kernel = temp.path().join("kernel.lua");
    fs::write(
        &kernel,
        r#"
        return {
            name = nefor.json.encode({
                data = nefor.fs.data_root(),
                sessions = nefor.fs.sessions_root(),
                module = require("data_root_probe"),
            }),
            registry_approvals = function() return {} end,
        }
    "#,
    )
    .unwrap();
    let explicit = temp.path().join("explicit data=local");
    let relative = Path::new("-state");
    let inherited = temp.path().join("inherited");
    let xdg = temp.path().join("xdg");
    let home = temp.path().join("home");
    let lua = temp.path().join("shared lua");
    let sessions = temp.path().join("separate sessions");
    let inherited_sessions = temp.path().join("inherited sessions");
    for (tree, marker) in [
        (temp.path().join(relative).join("nefor/lua"), "relative"),
        (inherited.join("nefor/lua"), "inherited"),
        (xdg.join("nefor/nefor/lua"), "xdg"),
        (home.join(".local/share/nefor/nefor/lua"), "home"),
        (lua.clone(), "shared"),
    ] {
        fs::create_dir_all(&tree).unwrap();
        fs::write(
            tree.join("data_root_probe.lua"),
            format!("return '{marker}'"),
        )
        .unwrap();
    }

    // The path probe has no factory constructors.
    let nodes = temp.path().join("nodes.json");
    fs::write(&nodes, "[]").unwrap();
    let observe = |args: &[&Path], data_env: &Path, xdg_env: &Path, session_env: &Path| {
        let mut command = Command::new(crate::PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin")));
        let mut child = command
            .current_dir(temp.path())
            .arg("--nodes")
            .arg(&nodes)
            .args(args)
            .env("NEFOR_DATA_DIR", data_env)
            .env("XDG_DATA_HOME", xdg_env)
            .env("HOME", &home)
            .env("NEFOR_SESSIONS_DIR", session_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        async move {
            timeout(Duration::from_secs(10), async {
                let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
                let Some(line) = stdout.next_line().await.unwrap() else {
                    panic!("MAG exited before ready: {}", child.wait().await.unwrap());
                };
                let ready = PluginOutgoing::parse_line(&line).unwrap();
                assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
                let ready_ok = Envelope::system(
                    PluginName::new("test-composition").unwrap(),
                    Timestamp::now(),
                    SystemBody::ReadyOk,
                );
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(format!("{}\n", ready_ok.to_line()).as_bytes())
                    .await
                    .unwrap();
                let hello = PluginOutgoing::parse_line(&stdout.next_line().await.unwrap().unwrap())
                    .unwrap();
                let Body::Event(hello) = hello.body else {
                    panic!("expected mag.hello")
                };
                assert_eq!(hello["kind"], "mag.hello");
                serde_json::from_str::<serde_json::Value>(hello["kernel"].as_str().unwrap())
                    .unwrap()
            })
            .await
            .expect("MAG startup timed out")
        }
    };
    let empty = Path::new("");
    let explicit_arg = format!("--data-root={}", explicit.display());
    for (args, data_env, xdg_env, session_env, data, session, marker) in [
        (
            vec![
                Path::new("--kernel"),
                &kernel,
                Path::new("--data-root=-state"),
            ],
            inherited.as_path(),
            xdg.as_path(),
            empty,
            relative.to_owned(),
            relative.join("sessions"),
            "relative",
        ),
        (
            vec![
                Path::new("--kernel"),
                &kernel,
                Path::new(&explicit_arg),
                Path::new("--lua-root"),
                &lua,
                Path::new("--sessions-root"),
                &sessions,
            ],
            inherited.as_path(),
            xdg.as_path(),
            inherited_sessions.as_path(),
            explicit.clone(),
            sessions.clone(),
            "shared",
        ),
        (
            vec![Path::new("--kernel"), &kernel],
            inherited.as_path(),
            xdg.as_path(),
            inherited_sessions.as_path(),
            inherited.clone(),
            inherited_sessions.clone(),
            "inherited",
        ),
        (
            vec![
                Path::new("--kernel"),
                &kernel,
                Path::new("--sessions-root"),
                Path::new("--data-root=other"),
            ],
            inherited.as_path(),
            xdg.as_path(),
            inherited_sessions.as_path(),
            inherited.clone(),
            Path::new("--data-root=other").to_owned(),
            "inherited",
        ),
        (
            vec![Path::new("--kernel"), &kernel],
            empty,
            xdg.as_path(),
            empty,
            xdg.join("nefor"),
            xdg.join("nefor/sessions"),
            "xdg",
        ),
        (
            vec![Path::new("--kernel"), &kernel],
            empty,
            empty,
            empty,
            home.join(".local/share/nefor"),
            home.join(".local/share/nefor/sessions"),
            "home",
        ),
    ] {
        let observed = observe(&args, data_env, xdg_env, session_env).await;
        assert_eq!(
            observed,
            serde_json::json!({"data": data, "sessions": session, "module": marker})
        );
    }
}

#[tokio::test]
async fn mag_data_root_invalid_value_is_reported_before_handshake() {
    use std::ffi::OsStr;
    use std::process::Stdio;
    use std::time::Duration;
    use tokio::{process::Command, time::timeout};

    let missing = "--data-root requires a non-empty path in the form --data-root=<path>";
    let cases = [
        (OsStr::new("--data-root"), missing),
        (OsStr::new("--data-root="), missing),
        #[cfg(unix)]
        (
            {
                use std::os::unix::ffi::OsStrExt;
                OsStr::from_bytes(b"--data-root=\xFF")
            },
            "launch arguments must be valid UTF-8",
        ),
    ];
    for (arg, message) in cases {
        let output = timeout(
            Duration::from_secs(10),
            Command::new(crate::PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin")))
                .arg(arg)
                .env("RUST_LOG", "off")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("MAG did not reject the argument promptly")
        .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{arg:?}: {stderr}");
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
        let host = crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[root.join("../../lua")],
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
            None,
        )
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
