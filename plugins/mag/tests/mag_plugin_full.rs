#[path = "support/canonical_conversation.rs"]
mod canonical_conversation;
#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "../src/rust_runtime.rs"]
mod rust_runtime;
#[path = "graph_runs/settlement.rs"]
mod settlement;
#[path = "../src/work_bridge.rs"]
mod work_bridge;

pub mod bridge {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/bridge.rs"));
}

mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

pub mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));

    impl crate::rust_runtime::RustRuntime {
        /// Create the run's kernel context (inventory, router, observer)
        /// and emit `mag.run_started`. Run identity is injected, never ambient
        /// (docs/ir.md). The outcome carries the stale run ids the kernel reaped
        /// at the session boundary; a duplicate live `run_id` rejects.
        pub(crate) fn begin_run(
            &self,
            run_id: &str,
            run_name: &str,
            session_id: Option<&str>,
        ) -> Result<BeginRunOutcome, MagError> {
            self.begin_run_with_metadata(RunMetadata {
                run_id,
                run_name,
                session_id,
                principal: None,
                conversation_id: None,
                model_snapshot: None,
                parent_run_id: None,
            })
        }

        pub(crate) fn start(
            &self,
            run_id: &str,
            modification: &JsonValue,
        ) -> Result<ApplyOutcome, MagError> {
            self.start_program(run_id, modification, &[])
        }

        pub(crate) fn start_program(
            &self,
            run_id: &str,
            modification: &JsonValue,
            operations: &[JsonValue],
        ) -> Result<ApplyOutcome, MagError> {
            self.start_bound_program(run_id, modification, operations, None)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::Write;

        fn write_kernel(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
            let path = dir.join("kernel.lua");
            let mut f = std::fs::File::create(&path).expect("create kernel");
            f.write_all(body.as_bytes()).expect("write kernel");
            path
        }

        /// A shipped kernel whose data root (output drafts and the like) is
        /// a temporary directory that lives as long as the host.
        struct ShippedHost {
            host: crate::rust_runtime::RustRuntime,
            _data: tempfile::TempDir,
        }

        impl std::ops::Deref for ShippedHost {
            type Target = crate::rust_runtime::RustRuntime;
            fn deref(&self) -> &Self::Target {
                &self.host
            }
        }

        fn shipped_host() -> ShippedHost {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .expect("load shipped kernel");
            crate::canonical_conversation::install(host.work_lua());
            ShippedHost { host, _data: data }
        }

        #[test]
        fn authored_graph_waits_between_typed_activations_until_stop() {
            use serde_json::json;

            let host = shipped_host();
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            let bundle = mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                include_str!("fixtures/idle-typed-run.mag"),
                &root,
                json!({"factory_contracts": host.registry_contracts().unwrap()}),
                &[
                    crate::mag_checkout::root().join("lib"),
                    root.join("mag/lib"),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
            .expect("compile idle graph and typed stimuli");
            let program = crate::artifact_program(&bundle["program"]).expect("decode program");
            let delta = |name| crate::artifact_delta(&bundle[name]).expect("decode typed stimulus");
            let run = "idle-typed-run";
            let assert_outcome = |expected| {
                let events = host.drain_emits().unwrap();
                let outputs: Vec<_> = events
                    .iter()
                    .filter(|e| e["kind"] == "mag.arrival" && e["from"] == "wait")
                    .collect();
                assert_eq!(outputs.len(), 1, "{events:?}");
                assert_eq!(outputs[0]["run_id"], run);
                assert_eq!(outputs[0]["value"]["value"], expected);
            };
            let assert_idle = || {
                assert!(host.take_run_complete(run).unwrap().is_none());
                assert!(host.take_run_failed(run).unwrap().is_none());
                assert_eq!(host.run_ids().unwrap(), [run]);
                assert!(host.drain_emits().unwrap().is_empty());
            };
            assert!(host.begin_run(run, run, None).unwrap().ok);
            let started = host
                .start_program(run, &program.initial, &program.operations)
                .unwrap();
            assert!(started.ok, "{:?}", started.error);
            assert_outcome(json!({"constructor":"Ready", "value":null}));
            assert_idle();

            for (name, value) in [("first", 17), ("second", 23)] {
                let applied = host.apply(run, &delta(name)).unwrap();
                assert!(applied.ok, "{name}: {:?}", applied.error);
                assert_outcome(json!({"constructor":"Pulse", "value":value}));
                assert_idle();
            }

            let applied = host.apply(run, &delta("stop")).unwrap();
            assert!(applied.ok, "{:?}", applied.error);
            let completion = host
                .take_run_complete(run)
                .unwrap()
                .expect("Stop settles the run");
            assert_eq!(completion.result.unwrap()["value"], "finished");
            assert!(host.take_run_complete(run).unwrap().is_none());
            assert!(host.end_run(run, TeardownReason::RunComplete).unwrap());
            let stale = host.apply(run, &delta("first")).unwrap();
            assert!(!stale.ok);
            assert!(stale.error.unwrap().contains("unknown run"));
        }

        // Compile the public API through the ordinary graph pipeline, then feed a
        // concrete receiver via its installed routes with controlled source arrivals.
        #[test]
        fn edge_into_interleaves_complete_alternative_with_waiting_pair() {
            use serde_json::json;
            let book = include_str!("../../../mag/book/02. nefor/02. Graphs as Library Data.md");
            let example = book
                .split("## Targeting part of an input")
                .nth(1)
                .unwrap()
                .split("```mag\n")
                .nth(1)
                .unwrap()
                .split("\n```")
                .next()
                .unwrap();
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            let example_root = root.join("examples/nefor-agent");
            let contracts = json!({"factory_contracts": [
                {"identity":"nefor.factory.source","type_scheme":{"input_tags":["mag.Unit"],"outputs":["nefor.graph.Value"]}},
                {"identity":"test.receive","type_scheme":{"input_tags":["test.Value"],"outputs":["test.Value"]}}
            ]});
            let compile = |source: &str| {
                mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                    source,
                    &example_root,
                    contracts.clone(),
                    &[
                        crate::mag_checkout::root().join("lib"),
                        root.join("mag/lib"),
                        example_root.join("mag/lib"),
                    ],
                    mag::CompilerOptions::default(),
                    mag::SyntaxMode::New,
                )
            };
            compile(example).expect("compile the exact Book example");
            let named_example = book
                .split("## Named, typed ports")
                .nth(1)
                .unwrap()
                .split("```mag\n")
                .nth(1)
                .unwrap()
                .split("\n```")
                .next()
                .unwrap();
            compile(named_example).expect("compile the exact named-ports Book example");
            let check_diagnostic = |from: &str, to: &str, message: &str| {
                assert!(named_example.contains(from));
                let source = named_example.replace(from, to);
                let diagnostic = compile(&source).unwrap_err().to_string();
                assert!(diagnostic.contains(message), "{diagnostic}");
            };
            check_diagnostic(
                "start_flag, \"out\"",
                "start_flag, \"missing\"",
                "unknown output port flag.missing",
            );
            check_diagnostic(
                "renamed, \"ready\"",
                "renamed, \"missing\"",
                "unknown input port receiver.missing",
            );
            check_diagnostic(
                "renamed, \"ready\"",
                "renamed, \"record\"",
                "edge flag.out -> receiver.record: incompatible type",
            );
            check_diagnostic(
                "start_text, \"out\", renamed, \"record\", Into.RightSlot(0)",
                "start_text, \"out\", renamed, \"record\", Into.RightSlot(1)",
                "edge text.out -> receiver.record: incompatible type",
            );

            let graph = |input: &str, edges: &str| {
                let named_bindings = if edges.contains("named.edge") {
                    r#"
        let named_a = named.subgraph(a, [], [named.whole_output("out", a)])
        let named_b = named.subgraph(b, [], [named.whole_output("out", b)])
        let named_c = named.subgraph(c, [], [named.whole_output("out", c)])
        let named_receiver = named.subgraph(receiver, [named.input_alternative("flag", receiver, "Left"), named.input_alternative("pair", receiver, "Right")], [named.whole_output("out", receiver)])
"#
                } else {
                    ""
                };
                format!(
                    r#"
        import core.types.{{Either}}
        import nefor.{{Into, edge_into as named_edge_into, identity, source}}
        import nefor.graph.{{edge_into}}
        import nefor.artifact.{{}}
        import nefor.graph.{{}}
        import nefor.graph.named as named

        type Input = {input}
        let a = source("a", "A")
        let c = source("c", true)
        let b = source("b", 2)
        let pair = identity<(String, Int)>("pair")
        let port = nefor.graph.port("receiver", type_tag<Input>(), "test.Value")
        let stored = nefor.graph.store_port(port)
        let actor = nefor.graph.actor("receiver", "test.receive", [], (), stored, [stored])
        let receiver = nefor.graph.node("receiver", "ordinary", [actor], [], [], port, port)
        let result = nefor.graph.output<Input>("result")
        {named_bindings}
        nefor.artifact.compile((|g| => nefor.graph.add_edges(g, [
          {edges}
          nefor.graph.edge(receiver, result),
        ])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
        "#
                )
            };
            let right = r#"edge_into(a, receiver, Into.RightSlot(0)),
          edge_into(c, receiver, Into.Left),
          edge_into(b, receiver, Into.RightSlot(1)),"#;
            let left = r#"edge_into(a, pair, Into.RightSlot(0)),
          edge_into(c, receiver, Into.Right),
          edge_into(b, pair, Into.RightSlot(1)),
          edge_into(pair, receiver, Into.Left),"#;
            let named = r#"named_edge_into(named_a, "out", named_receiver, "pair", Into.RightSlot(0)),
          named.edge(named_c, "out", named_receiver, "flag"),
          named_edge_into(named_b, "out", named_receiver, "pair", Into.RightSlot(1)),"#;
            for (input, edges, solo, assembled) in [
                ("Either<(String, Int), Bool>", left, "Right", "Left"),
                ("Either<Bool, (String, Int)>", right, "Left", "Right"),
                ("Either<Bool, (String, Int)>", named, "Left", "Right"),
            ] {
                let artifact = compile(&graph(input, edges)).unwrap();
                let modification = crate::artifact_modification(&artifact).unwrap();
                assert_eq!(
                    route_into_receiver(&modification),
                    vec![
                        json!(null),
                        json!({"constructor":solo,"value":true}),
                        json!({"constructor":assembled,"value":["A",2]}),
                    ]
                );
            }

            let input = "Either<Bool, (String, Int)>";
            let missing = compile(&graph(
                input,
                "edge_into(a, receiver, Into.RightSlot(0)), edge_into(c, receiver, Into.Left),",
            ))
            .unwrap_err()
            .to_string();
            assert!(
                missing.contains("invalid or incomplete destination assembly"),
                "{missing}"
            );
            for (edges, diagnostic) in [
                (
                    right.replace("RightSlot(1)", "RightSlot(2)"),
                    "RightSlot index must be 0 or 1",
                ),
                (
                    right.replace("RightSlot(1)", "RightSlot(0)"),
                    "assembly slot input type mismatch",
                ),
            ] {
                let error = compile(&graph(input, &edges)).unwrap_err().to_string();
                assert!(error.contains(diagnostic), "{error}");
            }
            // A sum input need not have an incoming route for every alternative.
            compile(&graph(input, "edge_into(c, receiver, Into.Left),")).unwrap();
        }

        /// Installs `modification`'s routes in a fresh topology, then sends
        /// "A" from `a`, true from `c` and 2 from `b`; after each send, the
        /// newest value the receiver got, or null when it got none.
        fn route_into_receiver(modification: &JsonValue) -> Vec<JsonValue> {
            use crate::graph::topology::{Delivery, RouteHost, Topology, TopologyError};
            use crate::graph::value::{ArrivalFields, DiscardToken, TypedArrival};
            use serde_json::json;

            #[derive(Default)]
            struct Receiver(Vec<JsonValue>);
            impl RouteHost for Receiver {
                type Error = TopologyError;
                fn dispatch(
                    &mut self,
                    _: &mut Topology,
                    delivery: Delivery,
                ) -> Result<(), TopologyError> {
                    assert_eq!(delivery.actor_id, "receiver");
                    self.0.push(delivery.arrival.payload["value"].clone());
                    Ok(())
                }
                fn discard_tool_batch(&mut self, _: DiscardToken, _: &'static str) {}
            }

            let mut topology = Topology::new();
            let state = topology.preflight(modification, &[]).unwrap();
            topology.install(&state);
            let actors = modification["actors"].as_array().unwrap();
            let mut receiver = Receiver::default();
            let mut seen = Vec::new();
            for (id, value) in [("a", json!("A")), ("c", json!(true)), ("b", json!(2))] {
                let from = &actors.iter().find(|actor| actor["id"] == id).unwrap()["outputs"][0];
                let type_id = from["type_id"].as_str().unwrap().to_owned();
                let wire = from["wire"].as_str().unwrap().to_owned();
                let before = receiver.0.len();
                topology
                    .route(
                        &mut receiver,
                        id,
                        &wire,
                        TypedArrival::initial(ArrivalFields {
                            arrival_id: id.to_owned(),
                            from: Some(id.to_owned()),
                            type_id: type_id.clone(),
                            r#type: from["type"].clone(),
                            declared_type_id: Some(type_id.clone()),
                            declared_type: Some(from["type"].clone()),
                            constructor_id: Some(type_id),
                            protocol_wire: wire.clone(),
                            product_position: Some(-1),
                            payload: json!({"value": value, "semantic_value": value}),
                            ..ArrivalFields::default()
                        }),
                    )
                    .unwrap();
                assert!(receiver.0.len() <= before + 1);
                seen.push(if receiver.0.len() > before {
                    receiver.0[before].clone()
                } else {
                    json!(null)
                });
            }
            seen
        }

        type Event = Map<String, JsonValue>;

        fn stock_step(
            host: &crate::rust_runtime::RustRuntime,
            source: &str,
            body: &Event,
            expected_run: Option<&str>,
        ) {
            use mlua::{Function, LuaSerdeExt, Table};
            use serde_json::json;
            let lua = host.work_lua();
            if lua.app_data_ref::<Vec<Event>>().is_none() {
                let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/nefor-agent");
                let package: Table = lua.globals().get("package").unwrap();
                let path: String = package.get("path").unwrap();
                package
                    .set("path", format!("{root}/?.lua;{root}/?/init.lua;{path}"))
                    .unwrap();
                let specs = ["mag-apply", "echo", "write_file", "read_file", "read_image", "start-child", "lookup"]
                    .map(|name| json!({"name":name,"owner":"mock-tools","description":name,
                        "parameters":{"type":"object","properties":{}},"execution":{"kind":"routed"}}));
                let build: Function = lua
                    .load(include_str!("support/stock_turn.lua"))
                    .eval()
                    .unwrap();
                // Observe the original settlement at admission, not a reconstructed
                // public fact. Only the production marker goes to the manager.
                let build: Function = lua
                    .load(
                        r#"
                    local build = ...
                    return function(ingress, ...)
                      local publish, admitted = ingress.publish, {}
                      ingress.publish = function(env)
                        local sent = publish(env)
                        if sent then admitted[env.body.fact.event_id] = env.body end
                        return sent
                      end
                      local step = build(ingress, ...)
                      return function(...)
                        local rows = step(...)
                        for _, row in ipairs(rows) do
                          local body = row.event.body
                          if body.kind == 'conversation.tool_settlement.pending' then
                            row.admitted = assert(admitted[body.event_id])
                            admitted[body.event_id] = nil
                          end
                        end
                        assert(not next(admitted))
                        return rows
                      end
                    end
                "#,
                    )
                    .call(build)
                    .unwrap();
                let install: Function = lua.globals().get("canonical_stock_install").unwrap();
                let step: Function = install
                    .call((build, lua.to_value(&specs).unwrap(), "openai-provider"))
                    .unwrap();
                // In-process callers hand the reply directly to the kernel instead
                // of broadcasting the tool.result the stock actor also reads.
                lua.load(
                    r#"
                    local step = ...
                    local work = require("work")
                    local respond = work.bus_response
                    function work:bus_response(reply)
                      if not reply.synthetic_interrupt then
                        step("tool-gate", { kind = "tool.result", id = reply.id, result = reply.result,
                          error = reply.error, completion_delivery = reply.completion_delivery,
                          full_tool_output_path = reply.full_tool_output_path })
                      end
                      return respond(self, reply)
                    end
                    "#,
                )
                .call::<()>(step.clone())
                .unwrap();
                lua.set_named_registry_value("stock-step", step).unwrap();
                lua.set_app_data(Vec::<Event>::new());
            }
            let step: Function = lua.named_registry_value("stock-step").unwrap();
            let rows: mlua::Value = step.call((source, lua.to_value(body).unwrap())).unwrap();
            let mut completions = 0;
            for row in lua.from_value::<Vec<JsonValue>>(rows).unwrap() {
                let event = &row["event"]["body"];
                if event["kind"] == "conversation.provider.invoke.request" {
                    let delivered = row["delivered"].as_array().unwrap();
                    assert_eq!(delivered.len(), 1, "{row}");
                    assert_eq!(delivered[0]["request_id"], event["request_id"]);
                }
                if let Some(done) = row["done"]["body"].as_object() {
                    assert_eq!(done["output"]["wire"], "nefor.llm.TurnOutput");
                    assert_eq!(done["kind"], "graph.node.done");
                    let accepted = host.external_done(done).unwrap();
                    if let Some(run) = expected_run {
                        let fire = row["request_fire"]
                            .as_object()
                            .expect("provider request firing");
                        assert_eq!(fire["run_id"], run);
                        for key in ["run_id", "node_id", "firing_id"] {
                            assert_eq!(done[key], fire[key]);
                        }
                        assert_eq!(accepted.as_deref(), Some(run));
                        completions += 1;
                    }
                }
                if let Some(admitted) = row["admitted"].as_object() {
                    lua.app_data_mut::<Vec<Event>>()
                        .unwrap()
                        .push(admitted.clone());
                }
                if row["event"]["from"] != "conversation-manager" {
                    lua.app_data_mut::<Vec<Event>>()
                        .unwrap()
                        .push(event.as_object().unwrap().clone());
                }
            }
            if expected_run.is_some() {
                assert_eq!(completions, 1, "expected one Done for {body:?}");
            }
        }

        fn stock_request(events: &[Event]) -> &Event {
            stock_request_for(events, "mock-provider")
        }

        fn stock_request_for<'a>(events: &'a [Event], provider: &str) -> &'a Event {
            let mut requests = events
                .iter()
                .filter(|e| e["kind"] == "conversation.provider.invoke.request");
            let request = requests
                .next()
                .unwrap_or_else(|| panic!("missing request: {events:?}"));
            assert_eq!(request["provider"], provider);
            assert!(requests.next().is_none());
            request
        }

        fn stock_reply(
            host: &crate::rust_runtime::RustRuntime,
            request: &Event,
            result: JsonValue,
        ) {
            stock_reply_for(host, request, result, None);
        }

        fn stock_reply_for(
            host: &crate::rust_runtime::RustRuntime,
            request: &Event,
            result: JsonValue,
            expected_run: Option<&str>,
        ) {
            let event = serde_json::json!({"kind":"conversation.provider.event","event":"completed",
                "provider":request["provider"],"conversation_id":request["conversation_id"],
                "request_id":request["request_id"],"result":result});
            stock_step(
                host,
                "conversation-manager",
                event.as_object().unwrap(),
                expected_run,
            );
        }

        fn turn_output(e: &Event, constructor: &str) -> bool {
            e["kind"] == "mag.arrival"
                && e["wire"] == "nefor.llm.TurnOutput"
                && e["value"]["value"]["constructor"] == constructor
        }

        const SHELL: &str = "graph.node.shell_script";

        /// The first shell step sent to the config, or the one for `node`.
        fn shell_step<'a>(emits: &'a [Event], node: Option<&str>) -> &'a Event {
            emits
                .iter()
                .find(|e| e["kind"] == SHELL && node.is_none_or(|node| e["node_id"] == node))
                .unwrap_or_else(|| panic!("missing shell step {node:?}: {emits:#?}"))
        }

        /// Answers a shell step the way the config's actor does: an action
        /// result `{stdout, stderr, termination: {kind, code|signal}}` becomes
        /// one typed `nefor.process.Result`.
        fn finish_shell(
            host: &crate::rust_runtime::RustRuntime,
            step: &Event,
            result: &JsonValue,
        ) -> Option<String> {
            let termination = &result["termination"];
            let (constructor, key) = match termination["kind"].as_str() {
                Some("code") => ("ProcessExited", "code"),
                _ => ("ProcessSignaled", "signal"),
            };
            let value = serde_json::json!({
                "stdout": result["stdout"], "stderr": result["stderr"],
                "termination": {"constructor": constructor, "value": {key: termination[key]}},
            });
            let mut done = Map::new();
            done.insert("kind".into(), serde_json::json!("graph.node.done"));
            for key in ["run_id", "node_id", "firing_id"] {
                done.insert(key.into(), step[key].clone());
            }
            done.insert(
                "output".into(),
                serde_json::json!({"wire": "nefor.process.Result", "value": value}),
            );
            host.external_done(&done).unwrap()
        }

        fn dispatched(e: &Event) -> bool {
            matches!(
                e["kind"].as_str(),
                Some("tool.invoke" | "conversation.provider.invoke.request")
            )
        }

        fn drain_canonical(
            host: &crate::rust_runtime::RustRuntime,
        ) -> Result<Vec<Map<String, JsonValue>>, crate::error::MagError> {
            let mut out = Vec::new();
            loop {
                if let Some(mut rows) = host.work_lua().app_data_mut::<Vec<Event>>() {
                    out.append(&mut rows);
                }
                let batch = host.drain_emits()?;
                if batch.is_empty() {
                    break;
                }
                for body in batch {
                    if body
                        .get("invocation")
                        .and_then(|v| v.get("tool_slot"))
                        .is_some()
                        && host.work_lua().app_data_ref::<Vec<Event>>().is_some()
                    {
                        stock_step(host, "mag", &body, None);
                    }
                    if let Some(reply) =
                        crate::canonical_conversation::nudges(host.work_lua(), &body)
                    {
                        let run = host.external_done(reply["body"].as_object().unwrap())?;
                        assert_eq!(run.as_deref(), body["run_id"].as_str());
                        continue;
                    }
                    if matches!(
                        body["kind"].as_str(),
                        Some("mag.model_turn" | "graph.node.signal" | "graph.node.cancel")
                    ) {
                        stock_step(host, "mag", &body, None);
                        continue;
                    }
                    let output = crate::canonical_conversation::handle(
                        host.work_lua(),
                        &body,
                        "openai-provider",
                    );
                    for event in output["events"].as_array().unwrap() {
                        host.canonical_event(
                            event["from"].as_str().unwrap(),
                            event["body"].as_object().unwrap(),
                        )?;
                    }
                    out.push(body);
                }
            }
            Ok(out)
        }

        #[test]
        fn execution_snapshot_compaction_policy_is_strict() {
            for policy in [
                serde_json::json!({"kind":"Disabled"}),
                serde_json::json!({"soft_percent":60.5,"step_percent":0.5,"hard_percent":90}),
            ] {
                let value = serde_json::json!({"provider":"p","model":"m","compaction_policy":policy,
                    "profiles":{"current":{"provider":"p","model":"m","compaction_policy":policy}}});
                serde_json::from_value::<ExecutionModelSnapshot>(value)
                    .expect("snapshot shape")
                    .validate()
                    .expect("valid policy");
            }
            for value in [
                serde_json::json!({"provider":"p","model":"m"}),
                serde_json::json!({"provider":"p","model":"m","compaction_policy":{"kind":"Disabled"},"profiles":{"worker":{"provider":"p","model":"m"}}}),
            ] {
                assert!(serde_json::from_value::<ExecutionModelSnapshot>(value).is_err());
            }
            for policy in [
                serde_json::json!(null),
                serde_json::json!({"kind":"Disabled","extra":true}),
                serde_json::json!({}),
                serde_json::json!([]),
                serde_json::json!(false),
                serde_json::json!({"soft_percent":60,"step_percent":0,"hard_percent":90}),
                serde_json::json!({"soft_percent":90,"step_percent":10,"hard_percent":90}),
                serde_json::json!({"soft_percent":60,"step_percent":10,"hard_percent":101}),
                serde_json::json!({"soft_percent":60,"step_percent":10,"hard_percent":90,"extra":true}),
            ] {
                for value in [
                    serde_json::json!({"provider":"p","model":"m","compaction_policy":policy}),
                    serde_json::json!({"provider":"p","model":"m","compaction_policy":{"kind":"Disabled"},"profiles":{"worker":{"provider":"p","model":"m","compaction_policy":policy}}}),
                ] {
                    assert!(serde_json::from_value::<ExecutionModelSnapshot>(value)
                        .expect("snapshot shape")
                        .validate()
                        .is_err());
                }
            }
        }

        #[test]
        fn compaction_policy_pure_contract() {
            let host = shipped_host();
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/lua/mag-kernel");
            let file = "compaction_policy_test.lua";
            host.work_lua()
                .load(std::fs::read_to_string(root.join(file)).expect("fixture"))
                .set_name(file)
                .exec()
                .expect("compaction contract");
        }

        #[test]
        fn standalone_nudges_releases_only_at_turn_boundaries() {
            use mlua::LuaSerdeExt;
            let host = shipped_host();
            let source = include_str!("fixtures/nudges.mag");
            let graph = compile_mag_source(&host, "nudges", source);
            let wrong = source.replace(
                "edge(prompt, \"out\", gate, \"in\")",
                "edge(prompt, \"out\", gate, \"nudge\")",
            );
            assert!(compile_mag_source_error(&host, &wrong).contains("incompatible type"));
            let inbox = graph["actors"]
                .as_array()
                .unwrap()
                .iter()
                .find(|actor| actor["id"] == "inbox")
                .unwrap();
            host.work_lua()
                .load(include_str!("fixtures/nudges.lua"))
                .call::<()>(host.work_lua().to_value(inbox).unwrap())
                .unwrap();
        }

        #[test]
        fn deferred_workflow_ingress_correlates_concurrent_starters() {
            use serde_json::json;
            let host = shipped_host();
            let graph = compile_mag_source(
                &host,
                "deferred-workflow",
                include_str!("fixtures/deferred-workflow.mag"),
            );
            let start = |run: &str| {
                assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
                let started = host.start(run, &graph).unwrap();
                assert!(started.ok, "{:?}", started.error);
                let emits = host.drain_emits().unwrap();
                let invoke = emits
                    .iter()
                    .find(|e| e["kind"] == "tool.invoke" && e["name"] == "mag-apply")
                    .unwrap();
                assert_eq!(invoke["invocation"]["deferred_reply"], true);
                invoke["id"].as_str().unwrap().to_owned()
            };
            let a = start("starter-a");
            let b = start("starter-b");
            assert_ne!(a, b);
            let notice = |id: &str, text: &str| {
                let reply = json!({"id":id,"disposition":"deliver","value":workflow_result(text)});
                host.bus_deferred_reply(reply.as_object().unwrap()).unwrap()
            };
            let ack = |id: &str, mode| {
                host.bus_response(id, Some(&json!({"status":"executing"})), None, Some(mode))
                    .unwrap()
            };
            let wakes = |expected: Option<(&str, &str)>| {
                let emits = host.drain_emits().unwrap();
                let delivered: Vec<_> = emits
                    .iter()
                    .filter(|e| {
                        e["kind"] == "mag.arrival"
                            && e["wire"] == "nefor.turn.WorkflowResult"
                            && e["from"] == "tools.workflow_results"
                    })
                    .map(|arrival| {
                        let run = arrival["run_id"].as_str().unwrap();
                        assert!(emits.iter().any(|e| e["kind"] == "mag.firing"
                            && e["run_id"] == run
                            && e["id"] == "inbox"
                            && e["arrivals"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|input| input["arrival_id"] == arrival["arrival_id"])));
                        (run, arrival["value"]["value"]["text"].as_str().unwrap())
                    })
                    .collect();
                assert_eq!(delivered, expected.into_iter().collect::<Vec<_>>());
            };
            assert_eq!(notice("same-model-call-id", "wrong namespace"), None);
            wakes(None);
            // Terminal delivery can race ahead of the ack through the gate.
            assert_eq!(notice(&b, "B finished").as_deref(), Some("starter-b"));
            wakes(None);
            ack(&a, "async");
            wakes(None);
            ack(&b, "async");
            wakes(Some(("starter-b", "B finished")));
            notice(&a, "A finished");
            wakes(Some(("starter-a", "A finished")));
            assert_eq!(notice(&b, "duplicate"), None);
            wakes(None);

            let sync = start("sync");
            notice(&sync, "too early");
            ack(&sync, "sync");
            assert_eq!(notice(&sync, "not deferred"), None);
            wakes(None);
            let awaited = start("awaited");
            ack(&awaited, "async");
            let discard = json!({"id":awaited,"disposition":"discard"});
            host.bus_deferred_reply(discard.as_object().unwrap())
                .unwrap();
            assert_eq!(notice(&awaited, "await consumed this"), None);
            wakes(None);
            let stopped = start("stopped");
            ack(&stopped, "async");
            host.interrupt_run("stopped", "stopped").unwrap();
            assert_eq!(notice(&stopped, "late after stop"), None);
            wakes(None);

            let killed = start("killed");
            let discarded = start("discarded-before-ack");
            start("unsubmitted");
            let survivor = start("survivor");
            assert_eq!(
                notice(&killed, "buffered before kill").as_deref(),
                Some("killed")
            );
            let discard = json!({"id":discarded,"disposition":"discard"});
            assert_eq!(
                host.bus_deferred_reply(discard.as_object().unwrap())
                    .unwrap()
                    .as_deref(),
                Some("discarded-before-ack")
            );
            assert!(host.drain_emits().unwrap().is_empty());
            for run in ["killed", "discarded-before-ack", "unsubmitted"] {
                assert!(host.end_run(run, TeardownReason::Killed).unwrap());
            }
            let emits = host.drain_emits().unwrap();
            let receipts: Vec<_> = emits
                .iter()
                .filter(|e| e["kind"] == "mag.deferred_reply_received")
                .map(|e| (&e["id"], &e["accepted"]))
                .collect();
            assert_eq!(receipts, vec![(&json!(killed), &json!(false))]);

            assert_eq!(ack(&killed, "async"), None);
            assert!(host.drain_emits().unwrap().is_empty());
            assert_eq!(
                notice(&survivor, "survivor finished").as_deref(),
                Some("survivor")
            );
            wakes(None);
            assert_eq!(ack(&survivor, "async").as_deref(), Some("survivor"));
            wakes(Some(("survivor", "survivor finished")));
        }

        #[test]
        fn authored_turn_cancel_settles_without_refiring() {
            use serde_json::json;
            let host = shipped_host();
            let run = "cancel-turn";
            let graph = compile_mag_source(&host, run, include_str!("fixtures/cancel-turn.mag"));
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let reply = |id: &str, result: JsonValue| {
                assert_eq!(
                    host.bus_response(id, Some(&result), None, None)
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            let initial = drain();
            stock_reply(
                &host,
                stock_request(&initial),
                json!({
                    "finish_reason":"tool_calls", "tool_calls":[
                        {"id":"first","name":"echo","arguments":{"slot":1}},
                        {"id":"second","name":"echo","arguments":{"slot":2}},
                        {"id":"third","name":"echo","arguments":{"slot":3}}
                    ]
                }),
            );
            let calls = drain();
            let invoke = |slot: u64| {
                calls
                    .iter()
                    .find(|e| e["kind"] == "tool.invoke" && e["args"]["args"]["slot"] == slot)
                    .unwrap()["id"]
                    .as_str()
                    .unwrap()
            };
            reply(invoke(2), json!("settled before cancel"));
            assert!(!drain().iter().any(dispatched));
            let command_result =
                json!({"stdout":"", "stderr":"", "termination":{"kind":"code","code":0}});
            assert_eq!(
                finish_shell(&host, shell_step(&calls, None), &command_result).as_deref(),
                Some(run)
            );
            let reason = "user cancelled";
            let stopped = drain();
            assert!(
                stopped
                    .iter()
                    .all(|e| e["kind"] != "conversation.provider.invoke.request"
                        && e.get("name").unwrap_or(&JsonValue::Null) != "mock-provider"
                        && e.get("wire").unwrap_or(&JsonValue::Null) != "nefor.turn.Completed"
                        && e.get("wire").unwrap_or(&JsonValue::Null) != "nefor.agent.Result"
                        && !turn_output(e, "Finished")),
                "{stopped:?}"
            );
            assert_eq!(
                stopped
                    .iter()
                    .filter(|e| turn_output(e, "Cancelled"))
                    .count(),
                1
            );
            let cancelled: Vec<_> = stopped
                .iter()
                .filter(|e| e["kind"] == "tool.cancel")
                .map(|e| e["id"].as_str().unwrap())
                .collect();
            assert_eq!(cancelled, [invoke(1), invoke(3)]);
            let facts: Vec<_> = stopped.iter().filter_map(|e| e.get("fact")).collect();
            let slots: Vec<_> = facts
                .iter()
                .filter(|f| f["kind"] == "message_started" && f["role"] == "tool")
                .map(|f| f["tool_call_id"].as_str().unwrap())
                .collect();
            assert_eq!(slots, ["first", "second", "third"]);
            let settlements: Vec<_> = facts
                .iter()
                .filter(|f| {
                    matches!(
                        f["kind"].as_str(),
                        Some("tool_result_recorded" | "tool_error_recorded")
                    )
                })
                .map(|f| {
                    (
                        f["kind"].as_str().unwrap(),
                        f["result"].as_str().or(f["error"].as_str()).unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                settlements,
                [
                    ("tool_error_recorded", reason),
                    ("tool_result_recorded", "settled before cancel"),
                    ("tool_error_recorded", reason)
                ]
            );
            assert_eq!(
                facts
                    .iter()
                    .filter(|f| f["kind"] == "turn_interrupted")
                    .count(),
                1
            );
            assert!(host
                .bus_response(invoke(1), Some(&json!("late")), None, None)
                .unwrap()
                .is_none());
            assert!(drain().is_empty());
            assert_eq!(
                finish_shell(&host, shell_step(&stopped, None), &command_result).as_deref(),
                Some(run)
            );
            let next = drain();
            assert_ne!(
                stock_request(&next)["request_id"],
                stock_request(&initial)["request_id"]
            );
            let text: Vec<_> = next
                .iter()
                .filter_map(|e| e.get("fact")?["chunk"]["data"].as_str())
                .collect();
            assert_eq!(text, ["Explicit new turn"]);
        }

        fn workflow_result(text: &str) -> JsonValue {
            serde_json::json!({"before":"", "text":text, "after":"", "output_path":{"present":false,"value":""}})
        }

        #[test]
        fn workflow_results_share_the_tool_continuation_budget() {
            use serde_json::json;
            let host = shipped_host();
            let run = "workflow-result-budget";
            let source = include_str!("fixtures/workflow-result-cause.mag")
                .replace("tools: [\"mag-apply\"]", "tools: [\"mag-apply\", \"echo\"]");
            let mut graph = compile_mag_source(&host, run, &source);
            let prompt = graph["actors"]
                .as_array()
                .unwrap()
                .iter()
                .find(|actor| actor["id"] == "prompt")
                .unwrap()["input"]
                .clone();
            let original = json!([
                {"role":"user", "content":{"mag_type":{"version":2,"root":{"kind":"string"}}, "value":"Start"}},
                {"role":"user", "content":{"mag_type":{"version":2,"root":{"kind":"int"}}, "value":42}}
            ]);
            // Replace the source bootstrap with a mock caller's native envelope.
            assert_eq!(graph["messages"].as_array().unwrap().len(), 1);
            graph["messages"][0] = json!({
                "to": prompt,
                "semantic_type": prompt["type"],
                "semantic_type_id": prompt["type_id"],
                "transforms": [],
                "content": {"kind":prompt["wire"], "value":{"content":"Start"}, "messages":original}
            });
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let initial = drain();
            let children = ["first", "second", "third", "later"];
            let mut calls: Vec<_> = children
                .iter()
                .map(|id| json!({"id":id,"name":"mag-apply","args":{"label":id}}))
                .collect();
            calls.push(json!({"id":"ordinary","name":"echo","args":{}}));
            mock_reply(
                &host,
                stock_request(&initial),
                json!({"finish_reason":"tool_calls","tool_calls":calls}),
                None,
            );
            let dispatches = drain();
            let artifact = tempfile::tempdir().unwrap();
            let bodies: Vec<_> = children
                .iter()
                .map(|label| format!("{label}:{}:end-{label}", "⛰é🙂".repeat(5000)))
                .collect();
            let path = artifact.path().join("child.output");
            std::fs::write(&path, &bodies[0]).unwrap();
            let terminal = |index: usize, call: &Map<String, JsonValue>| {
                let mut value = workflow_result(&bodies[index]);
                value["before"] = json!("--- output ---\n");
                value["after"] = json!("\n--- end ---");
                if index == 0 {
                    value["output_path"] = json!({"present":true,"value":path});
                }
                let reply = json!({"id":call["id"],"disposition":"deliver","value":value});
                assert_eq!(
                    host.bus_deferred_reply(reply.as_object().unwrap())
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            let relay = |index: usize| {
                let call = dispatches
                    .iter()
                    .find(|e| {
                        e.get("args")
                            .is_some_and(|args| args["args"]["label"] == children[index])
                    })
                    .unwrap();
                mock_reply(&host, call, json!({"status":"executing"}), Some("async"));
                terminal(index, call);
            };
            for i in [0, 1, 2] {
                relay(i);
            }
            // Acknowledge the last child now but delay its terminal reply.
            let later = dispatches
                .iter()
                .find(|e| {
                    e.get("args")
                        .is_some_and(|args| args["args"]["label"] == "later")
                })
                .unwrap();
            mock_reply(&host, later, json!({"status":"executing"}), Some("async"));
            assert!(!drain().iter().any(dispatched));
            let tool = "tool:".to_owned() + &"λ🙂".repeat(8000);
            mock_reply(&host, tool_invoke(&dispatches, "echo"), json!(tool), None);
            let round = drain();
            let request = stock_request(&round);
            let view = |events: &[Map<String, JsonValue>]| {
                let invoke = stock_request(events);
                let query = json!({"kind":"conversation.context.request", "view":"history",
                    "conversation_id":invoke["conversation_id"], "request_id":invoke["request_id"]});
                let query = query.as_object().unwrap().clone();
                let output = crate::canonical_conversation::handle(
                    host.work_lua(),
                    &query,
                    "openai-provider",
                );
                output["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find_map(|e| e["body"]["context"]["messages"].as_array())
                    .unwrap()
                    .clone()
            };
            let check_preview = |preview: &str, raw: &str, artifact: Option<&std::path::Path>| {
                let (head, rest) = preview
                    .split_once("\n\n[output truncated: original ")
                    .unwrap();
                let (original, rest) = rest.split_once(" bytes; omitted ").unwrap();
                let (count, rest) = rest
                    .split_once(" bytes at zero-based half-open range [")
                    .unwrap();
                let (start, rest) = rest.split_once(", ").unwrap();
                let (end, rest) = rest.split_once("). ").unwrap();
                let (location, tail) = rest.split_once("]\n\n").unwrap();
                let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
                assert_eq!(original.parse::<usize>().unwrap(), raw.len());
                assert_eq!(count.parse::<usize>().unwrap(), end - start);
                assert_eq!(head, &raw[..start]);
                assert_eq!(tail, &raw[end..]);
                if let Some(path) = artifact {
                    assert_eq!(location, format!("Full output: {}", path.display()));
                    let bytes = std::fs::read(path).unwrap();
                    assert_eq!(bytes, raw.as_bytes());
                    assert_eq!(
                        [head.as_bytes(), &bytes[start..end], tail.as_bytes()].concat(),
                        bytes
                    );
                } else {
                    assert_eq!(
                        location,
                        "Full output is unavailable (no persisted output path)."
                    );
                }
            };
            let messages = view(&round);
            let assistant = messages
                .iter()
                .rposition(|m| m["role"] == "assistant")
                .unwrap();
            let feedback = &messages[assistant + 1..];
            assert_eq!(feedback.len(), 9);
            for (message, id) in feedback[..5]
                .iter()
                .zip(children.into_iter().chain(["ordinary"]))
            {
                assert_eq!(message["role"], "tool");
                assert_eq!(message["tool_call_id"], id);
            }
            assert_eq!(feedback[5]["role"], "user");
            assert_eq!(feedback[5]["content"], "From a person");
            let tool_preview = feedback[4]["content"].as_str().unwrap();
            check_preview(tool_preview, &tool, None);
            let child_preview = |message: &JsonValue| -> String {
                assert_eq!(message["role"], "user");
                assert_eq!(message["input_cause"], "internal_async_completion");
                message["content"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("--- output ---\n")
                    .unwrap()
                    .strip_suffix("\n--- end ---")
                    .unwrap()
                    .to_owned()
            };
            let mut used: usize = feedback[..5]
                .iter()
                .map(|m| m["content"].as_str().unwrap().len())
                .sum();
            for (i, message) in feedback[6..].iter().enumerate() {
                let body = child_preview(message);
                check_preview(&body, &bodies[i], (i == 0).then_some(path.as_path()));
                assert!(body.len() < 32 * 1024);
                used += body.len();
            }
            assert!((95 * 1024..=96 * 1024).contains(&used), "used {used} bytes");
            mock_reply(
                &host,
                request,
                json!({"finish_reason":"stop","text":"Turn done"}),
                None,
            );
            drain();
            terminal(3, later);
            let followup = drain();
            let messages = view(&followup);
            let body = child_preview(messages.last().unwrap());
            check_preview(&body, &bodies[3], None);
            assert!(
                (32 * 1024 - 10..=32 * 1024).contains(&body.len()),
                "later preview was {} bytes",
                body.len()
            );
        }

        #[test]
        fn authored_nudges_preserve_projected_prompt_and_workflow_result_cause() {
            use serde_json::json;
            let host = shipped_host();
            let run = "workflow-result-cause";
            let mut graph = compile_mag_source(
                &host,
                run,
                include_str!("fixtures/workflow-result-cause.mag"),
            );
            let prompt = graph["actors"]
                .as_array()
                .unwrap()
                .iter()
                .find(|actor| actor["id"] == "prompt")
                .unwrap()["input"]
                .clone();
            let original = json!([
                {"role":"user", "content":{"mag_type":{"version":2,"root":{"kind":"string"}}, "value":"Start"}},
                {"role":"user", "content":{"mag_type":{"version":2,"root":{"kind":"int"}}, "value":42}}
            ]);
            // Replace the source bootstrap with a mock caller's native envelope.
            assert_eq!(graph["messages"].as_array().unwrap().len(), 1);
            graph["messages"][0] = json!({
                "to": prompt,
                "semantic_type": prompt["type"],
                "semantic_type_id": prompt["type_id"],
                "transforms": [],
                "content": {"kind":prompt["wire"], "value":{"content":"Start"}, "messages":original}
            });
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let request = |events: &[Event]| stock_request(events).clone();
            let provider =
                |request: &Event, result| stock_reply_for(&host, request, result, Some(run));
            let initial = drain();
            let messages: Vec<_> = initial
                .iter()
                .filter_map(|event| {
                    let fact = event.get("fact")?;
                    if fact["kind"] != "message_started" || fact["role"] != "user" {
                        return None;
                    }
                    let chunk = initial
                        .iter()
                        .filter_map(|event| event.get("fact"))
                        .find(|chunk| {
                            chunk["kind"] == "content_chunk_appended"
                                && chunk["message_id"] == fact["message_id"]
                        })
                        .expect("original prompt chunk");
                    Some(json!({"role":fact["role"], "content":chunk["chunk"]["data"]}))
                })
                .collect();
            assert_eq!(json!(messages), original);
            let first = request(&initial);
            provider(
                &first,
                json!({"finish_reason":"tool_calls", "tool_calls":[
                    {"id":"round","name":"mag-apply","arguments":{"marker":"round"}},
                    {"id":"followup","name":"mag-apply","arguments":{"marker":"followup"}}
                ]}),
            );
            let calls = drain();
            let invoke = |id: &str| {
                let call = calls
                    .iter()
                    .find(|e| e["kind"] == "tool.invoke" && e["args"]["args"]["marker"] == id)
                    .unwrap_or_else(|| panic!("missing invocation for {id}"));
                assert_eq!(call["invocation"]["deferred_reply"], true);
                call["id"].as_str().unwrap()
            };
            let ack = |id: &str| {
                host.bus_response(
                    id,
                    Some(&json!({"status":"executing"})),
                    None,
                    Some("async"),
                )
                .unwrap()
            };
            let completion = |id: &str, text: &str| {
                let reply = json!({"id":id,"disposition":"deliver","value":workflow_result(text)});
                assert_eq!(
                    host.bus_deferred_reply(reply.as_object().unwrap())
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            type ExpectedInput<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);
            let assert_inputs = |events: &[Map<String, JsonValue>], expected: &[ExpectedInput]| {
                let messages: Vec<_> = events
                    .iter()
                    .filter_map(|e| {
                        let fact = e.get("fact")?;
                        let role = fact["role"].as_str()?;
                        (fact["kind"] == "message_started" && matches!(role, "user" | "tool"))
                            .then_some((
                                role,
                                fact["tool_call_id"].as_str(),
                                fact["input_cause"].as_str(),
                                events
                                    .iter()
                                    .filter_map(|e| e.get("fact"))
                                    .find(|chunk| {
                                        chunk["kind"] == "content_chunk_appended"
                                            && chunk["message_id"] == fact["message_id"]
                                    })
                                    .and_then(|chunk| chunk["chunk"]["data"].as_str()),
                            ))
                    })
                    .collect();
                assert_eq!(messages, expected);
            };

            ack(invoke("round"));
            completion(invoke("round"), "Finished during the round");
            assert_inputs(&drain(), &[]);
            ack(invoke("followup"));
            let round = drain();
            assert_inputs(
                &round,
                &[
                    ("tool", Some("round"), None, None),
                    ("tool", Some("followup"), None, None),
                    ("user", None, None, Some("From a person")),
                    (
                        "user",
                        None,
                        Some("internal_async_completion"),
                        Some("Finished during the round"),
                    ),
                ],
            );
            let round_request = request(&round);
            provider(
                &round_request,
                json!({"finish_reason":"stop","text":"Turn done"}),
            );
            assert_inputs(&drain(), &[]);
            completion(invoke("followup"), "Finished after the answer");
            let followup = drain();
            assert_inputs(
                &followup,
                &[(
                    "user",
                    None,
                    Some("internal_async_completion"),
                    Some("Finished after the answer"),
                )],
            );
            assert_ne!(
                request(&followup)["request_id"],
                round_request["request_id"]
            );
        }

        /// A deferred reply to task A's tool that arrives during task B is
        /// accepted and collected for B's turn.
        #[test]
        fn earlier_task_deferred_reply_reaches_the_current_task() {
            use serde_json::json;
            let host = shipped_host();
            let run = "stale-deferred";
            let graph = compile_mag_source(
                &host,
                run,
                include_str!("fixtures/worker-stale-deferred.mag"),
            );
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let initial = drain();
            mock_reply(
                &host,
                stock_request(&initial),
                json!({"finish_reason":"tool_calls", "tool_calls":[{"id":"child","name":"mag-apply","args":{}}]}),
                None,
            );
            let calls = drain();
            let apply = tool_invoke(&calls, "mag-apply");
            assert_eq!(apply["invocation"]["deferred_reply"], true);
            mock_reply(&host, apply, json!({"status":"executing"}), Some("async"));
            mock_reply(
                &host,
                stock_request(&drain()),
                json!({"finish_reason":"stop", "text":"Task A published"}),
                None,
            );
            let answers = |events: &[Event]| {
                events
                    .iter()
                    .filter(|e| {
                        e["kind"] == "mag.arrival"
                            && e["from"] == "parent.inbox"
                            && e["wire"] == "nefor.nudges.Decision"
                    })
                    .map(|e| &e["value"]["value"][0])
                    .filter(|outcome| outcome["constructor"] == "Answer")
                    .map(|outcome| outcome["value"].clone())
                    .collect::<Vec<_>>()
            };
            let published = drain();
            assert_eq!(
                answers(&published),
                [json!({"constructor":"Ok", "value":"Task A published"})]
            );
            assert!(published
                .iter()
                .any(|e| e["kind"] == SHELL && e["node_id"] == "keep-run-live"));

            let start_b = initial
                .iter()
                .find(|e| e["kind"] == SHELL && e["node_id"] == "start-b")
                .unwrap();
            mock_reply(&host, start_b, mock_barrier_result(), None);
            let next = drain();
            let task_b = stock_request(&next);
            let reply = json!({"id":apply["id"],"disposition":"deliver","value":workflow_result("Task A private result")});
            assert_eq!(
                host.bus_deferred_reply(reply.as_object().unwrap())
                    .unwrap()
                    .as_deref(),
                Some(run)
            );
            let events = drain();
            let receipts: Vec<_> = events
                .iter()
                .filter(|e| e["kind"] == "mag.deferred_reply_received" && e["id"] == apply["id"])
                .collect();
            assert!(
                receipts.is_empty(),
                "successful deferred input sends no reply"
            );
            assert!(!events.iter().any(dispatched));

            mock_reply(
                &host,
                task_b,
                json!({"finish_reason":"stop", "text":"Task B published"}),
                None,
            );
            let revised = drain();
            assert!(answers(&revised).is_empty());
            let late_results = |events: &[Event]| {
                events
                    .iter()
                    .filter_map(|e| e.get("fact"))
                    .filter(|f| f["chunk"]["data"] == "Task A private result")
                    .count()
            };
            assert_eq!(late_results(&events), 0);
            assert_eq!(late_results(&revised), 1);
            mock_reply(
                &host,
                stock_request(&revised),
                json!({"finish_reason":"stop", "text":"Task B published"}),
                None,
            );
            let after = drain();
            assert_eq!(late_results(&after), 0);
            assert_eq!(
                answers(&after),
                [json!({"constructor":"Ok", "value":"Task B published"})]
            );
            // Publishing ends B's work: no further provider round or worker tool call.
            // The barrier's own script still fires on B's answer.
            assert!(!after
                .iter()
                .any(|e| e["kind"] == "conversation.provider.invoke.request"
                    || e["kind"] == "tool.invoke"));
        }

        #[test]
        fn worker_nudges_publish_only_the_answer_after_child_and_person() {
            use serde_json::json;
            let host = shipped_host();
            let parent = "parent";
            let child = "child";
            let graph =
                compile_mag_source(&host, parent, include_str!("fixtures/worker-nudges.mag"));
            let child_graph = compile_mag_source(
                &host,
                child,
                r#"
import nefor.{>>>, AgentConfig, WorkerConfig, WorkflowStart, AuthoredModel, ResolvedModel, TextAnswer, Toolset, ToolApprovalPolicy, agent, compile_graph, disabled_compaction, no_reasoning_effort, source}
let pick: fn(Unit) -> AuthoredModel = |_| => AuthoredModel.ResolvedModel(ResolvedModel {model: "mock-model", provider: "mock-provider", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction})
compile_graph(source("task", "Child task") >>> agent<_, String, TextAnswer>("child", pick, WorkerConfig<Unit> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<Unit> {model: nil, system: "Child", toolset: Toolset {tools: [], policy: ToolApprovalPolicy.ReadOnly}}}))
"#,
            );
            let start = |id, graph: &JsonValue| {
                assert!(host.begin_run(id, id, Some("mock-session")).unwrap().ok);
                let started = host.start(id, graph).unwrap();
                assert!(started.ok, "{:?}", started.error);
            };
            let drain = || drain_canonical(&host).unwrap();
            let reply = |id: &str,
                         call: &Map<String, JsonValue>,
                         value: JsonValue,
                         delivery: Option<&str>| {
                if call["kind"] == "conversation.provider.invoke.request" {
                    assert!(delivery.is_none());
                    return stock_reply_for(&host, call, value, Some(id));
                }
                if call["kind"] == SHELL {
                    assert_eq!(finish_shell(&host, call, &value).as_deref(), Some(id));
                    return;
                }
                assert_eq!(
                    host.bus_response(call["id"].as_str().unwrap(), Some(&value), None, delivery)
                        .unwrap()
                        .as_deref(),
                    Some(id)
                );
            };
            start(parent, &graph);
            let first = drain();
            let request = stock_request(&first);
            let note = first
                .iter()
                .find(|e| e["kind"] == SHELL)
                .expect("delayed person nudge");
            reply(
                parent,
                request,
                json!({"finish_reason":"tool_calls", "tool_calls":[{"id":"child-call","name":"mag-apply","args":{}}]}),
                None,
            );
            let calls = drain();
            let apply = tool_invoke(&calls, "mag-apply");
            let invocation = apply["id"].as_str().unwrap();
            assert_eq!(apply["invocation"]["deferred_reply"], true);
            assert_eq!(
                apply["invocation"]["conversation_id"],
                request["conversation_id"]
            );
            // Emulate the gate's async ack; the child itself executes as a real run.
            start(child, &child_graph);
            let child_events = drain();
            reply(parent, apply, json!({"status":"executing"}), Some("async"));
            let after_feedback = drain();
            let candidate_request = stock_request(&after_feedback);
            reply(
                child,
                stock_request(&child_events),
                json!({"finish_reason":"stop", "text":"Child after feedback"}),
                None,
            );
            drain();
            let child_result = host
                .take_run_complete(child)
                .unwrap()
                .unwrap()
                .result
                .unwrap();
            let deferred = |id| json!({"id":id,"disposition":"deliver","value":workflow_result(child_result["value"]["value"].as_str().unwrap())});
            assert!(host
                .bus_deferred_reply(deferred("child-call").as_object().unwrap())
                .unwrap()
                .is_none());
            assert_eq!(
                host.bus_deferred_reply(deferred(invocation).as_object().unwrap())
                    .unwrap()
                    .as_deref(),
                Some(parent)
            );
            assert!(host
                .bus_deferred_reply(deferred(invocation).as_object().unwrap())
                .unwrap()
                .is_none());
            reply(
                parent,
                note,
                json!({"termination":{"kind":"code","code":0},"stdout":"","stderr":""}),
                None,
            );
            let waiting = drain();
            assert!(!waiting.iter().any(dispatched));
            reply(
                parent,
                candidate_request,
                json!({"finish_reason":"stop", "text":"Unpublished candidate"}),
                None,
            );
            let followup = drain();
            assert!(host.take_run_complete(parent).unwrap().is_none());
            let request = stock_request(&followup);
            let messages: Vec<_> = followup
                .iter()
                .filter_map(|e| e.get("fact"))
                .filter(|f| f["role"] == "user" && f["kind"] == "message_started")
                .collect();
            assert_eq!(messages.len(), 2);
            assert_eq!(messages[0]["input_cause"], "internal_async_completion");
            assert!(messages[1].get("input_cause").is_none());
            for (message, text) in messages
                .iter()
                .zip(["Child after feedback", "Person after feedback"])
            {
                assert!(followup
                    .iter()
                    .filter_map(|e| e.get("fact"))
                    .any(
                        |f| f["message_id"] == message["message_id"] && f["chunk"]["data"] == text
                    ));
            }
            reply(
                parent,
                request,
                json!({"finish_reason":"stop", "text":"One published answer"}),
                None,
            );
            let terminal = drain();
            assert!(!terminal.iter().any(|event| event["kind"] == "tool.invoke"));
            let complete = host.take_run_complete(parent).unwrap().unwrap();
            assert_eq!(
                complete.result.unwrap()["value"],
                json!({"constructor":"Ok","value":"One published answer"})
            );
        }

        #[test]
        fn worker_cancel_settles_explicit_output() {
            for tools in [false, true] {
                check_worker_cancel(tools);
            }
        }

        fn check_worker_cancel(tools: bool) {
            use serde_json::json;
            let host = shipped_host();
            let run = "worker-cancel";
            let graph = compile_mag_source(&host, run, include_str!("fixtures/worker-cancel.mag"));
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let initial = drain_canonical(&host).unwrap();
            let request = stock_request(&initial);
            let barrier = shell_step(&initial, None);
            let mut cancelled = request["request_id"].as_str().unwrap().to_owned();
            if tools {
                mock_reply(
                    &host,
                    request,
                    json!({"finish_reason":"tool_calls", "tool_calls":[{"id":"echo","name":"echo","args":{}}]}),
                    None,
                );
                let batch = drain_canonical(&host).unwrap();
                cancelled = tool_invoke(&batch, "echo")["id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
            }
            mock_reply(&host, barrier, mock_barrier_result(), None);
            let reason = "user cancelled";
            let stopped = drain_canonical(&host).unwrap();
            assert_eq!(
                stopped
                    .iter()
                    .filter_map(|e| match e["kind"].as_str()? {
                        "tool.cancel" => {
                            assert!(tools);
                            Some(&e["id"])
                        }
                        "conversation.provider.cancel.request" => {
                            assert!(!tools);
                            Some(&e["request_id"])
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                [&json!(cancelled)]
            );
            assert!(!stopped.iter().any(|e| dispatched(e)
                || turn_output(e, "Finished")
                || e.get("wire")
                    .is_some_and(|wire| wire == "nefor.agent.Result")));
            let complete = host
                .take_run_complete(run)
                .unwrap()
                .unwrap()
                .result
                .unwrap();
            assert_eq!(
                complete["value"],
                json!({"constructor":"Left","value":{"reason":reason}})
            );
            assert!(host.take_run_failed(run).unwrap().is_none());
        }

        fn mock_reply(
            host: &crate::rust_runtime::RustRuntime,
            call: &Map<String, JsonValue>,
            value: JsonValue,
            delivery: Option<&str>,
        ) {
            if call["kind"] == SHELL {
                assert!(delivery.is_none());
                assert!(finish_shell(host, call, &value).is_some());
                return;
            }
            if call["kind"] == "conversation.provider.invoke.request" {
                assert!(delivery.is_none());
                return stock_reply(host, call, value);
            }
            assert!(host
                .bus_response(call["id"].as_str().unwrap(), Some(&value), None, delivery)
                .unwrap()
                .is_some());
        }

        fn mock_barrier_result() -> JsonValue {
            serde_json::json!({"termination":{"kind":"code","code":0},"stdout":"","stderr":""})
        }

        /// A worker's inbox collects every input for its current turn,
        /// including workflow results started by an earlier task.
        #[test]
        fn worker_reuse_collects_earlier_task_workflow_results_into_the_current_turn() {
            check_worker_reuse(false);
        }

        fn check_worker_reuse(cancelled: bool) {
            use serde_json::json;
            let host = shipped_host();
            let run = if cancelled {
                "worker-reuse-cancelled"
            } else {
                "worker-reuse"
            };
            let graph = compile_mag_source(&host, run, include_str!("fixtures/worker-reuse.mag"));
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let initial = drain();
            let barrier = |from: &str| {
                initial
                    .iter()
                    .find(|e| e["kind"] == SHELL && e["node_id"] == from)
                    .unwrap()
            };
            let child_call = |request, id| {
                mock_reply(
                    &host,
                    request,
                    json!({"finish_reason":"tool_calls", "tool_calls":[{"id":id,"name":"mag-apply","args":{}}]}),
                    None,
                )
            };
            let ack = |call| mock_reply(&host, call, json!({"status":"executing"}), Some("async"));
            let relay = |call: &Map<String, JsonValue>, text| {
                let reply =
                    json!({"id":call["id"],"disposition":"deliver","value":workflow_result(text)});
                assert_eq!(
                    host.bus_deferred_reply(reply.as_object().unwrap())
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            child_call(stock_request(&initial), "child-a");
            let calls = drain();
            let tool_arrival = calls
                .iter()
                .find(|e| turn_output(e, "ToolCalls") && e["from"] == "worker.llm")
                .unwrap();
            let metadata = tool_arrival["control_metadata"].as_object().unwrap();
            assert_eq!(metadata.len(), 1, "only lookup references are public");
            let refs = metadata["tool_result_refs"].as_array().unwrap();
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0]["tool_call_id"], "child-a");
            let child_a = tool_invoke(&calls, "mag-apply");
            ack(child_a);
            let a_final = drain();
            // External turn metadata travels privately to run-tool, which returns the matched refs.
            let handle = a_final
                .iter()
                .find(|e| e["kind"] == "mag.arrival" && e["wire"] == "generic-tool.ToolHandle")
                .expect("acknowledged child tool batch");
            assert_eq!(
                handle["control_metadata"]["tool_result_refs"],
                json!([{"index":1,"conversation_id":stock_request(&initial)["conversation_id"],"tool_call_id":"child-a"}])
            );
            if cancelled {
                mock_reply(
                    &host,
                    barrier("deliver-cancel"),
                    mock_barrier_result(),
                    None,
                );
            } else {
                mock_reply(&host, barrier("queue-b"), mock_barrier_result(), None);
                assert!(!drain().iter().any(dispatched));
                mock_reply(
                    &host,
                    stock_request(&a_final),
                    json!({"finish_reason":"stop","text":"A settled"}),
                    None,
                );
            }
            let b_start = drain();
            assert!(b_start.iter().any(|e| e
                .get("fact")
                .is_some_and(|f| f["chunk"]["data"]["value"] == "Task B")));
            let b_request = stock_request(&b_start);
            relay(child_a, "STALE A CHILD");
            child_call(b_request, "child-b");
            let b_calls = drain();
            ack(tool_invoke(&b_calls, "mag-apply"));
            let b_final = drain();
            relay(tool_invoke(&b_calls, "mag-apply"), "Fresh B child");
            mock_reply(
                &host,
                stock_request(&b_final),
                json!({"finish_reason":"stop","text":"B candidate"}),
                None,
            );
            let b_followup = drain();
            let all = [&b_calls, &b_final, &b_followup];
            assert!(
                all.iter().flat_map(|events| events.iter()).any(|e| e
                    .get("fact")
                    .is_some_and(|f| f["chunk"]["data"] == "STALE A CHILD")),
                "A's deferred result reaches B's turn"
            );
            assert!(b_followup.iter().any(|e| e
                .get("fact")
                .is_some_and(|f| f["chunk"]["data"] == "Fresh B child")));
            mock_reply(
                &host,
                stock_request(&b_followup),
                json!({"finish_reason":"stop","text":"B settled"}),
                None,
            );
            let observed = drain();
            mock_reply(
                &host,
                shell_step(&observed, None),
                mock_barrier_result(),
                None,
            );
            assert!(host.take_run_complete(run).unwrap().is_some());
        }

        #[test]
        fn worker_reuse_after_cancel_collects_earlier_task_workflow_results() {
            check_worker_reuse(true);
        }

        /// The inbox collects whatever A's publication sets off for B's turn:
        /// the feedback it triggers reaches B. A's draft never becomes B's
        /// answer, and a cancel A's publication sets off does not cancel A.
        #[test]
        fn worker_publication_feedback_reaches_the_next_task_but_its_draft_does_not() {
            use serde_json::json;
            let run = "worker-publication";
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let graph =
                compile_mag_source(&host, run, include_str!("fixtures/worker-publication.mag"));
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let initial = drain();
            let provider = |events: &[Map<String, JsonValue>], value| {
                mock_reply(&host, tool_invoke(events, "mock-provider"), value, None)
            };
            let write = |id, text| json!({"finish_reason":"tool_calls","tool_calls":[{"id":id,"name":"write_output","arguments":{"new_string":text}}]});
            let submit = |id| json!({"finish_reason":"tool_calls","tool_calls":[{"id":id,"name":"submit_output","arguments":{}}]});
            let arrive = |e: &&Map<String, JsonValue>| {
                e["kind"] == "mag.arrival"
                    && e["from"] == "parent.inbox"
                    && e["wire"] == "nefor.agent.Result"
            };
            let queue_b = initial
                .iter()
                .find(|e| e["kind"] == SHELL && e["node_id"] == "queue-b")
                .unwrap();
            mock_reply(&host, queue_b, mock_barrier_result(), None);
            assert!(!drain().iter().any(|e| e["kind"] == "tool.invoke"));
            provider(&initial, write("draft-a", "[\"answer A\"]"));
            provider(&drain(), submit("commit-a"));
            let next = drain();
            let a = next.iter().filter(arrive).collect::<Vec<_>>();
            assert_eq!(a.len(), 2);
            assert_eq!(a[0]["value"]["value"]["value"], "answer A");
            assert_eq!(a[1]["value"]["dynamic"]["kind"], "complete");
            assert!(next
                .iter()
                .any(|e| e["kind"] == "mag.arrival" && e["from"] == "post-commit-note"));
            assert!(next
                .iter()
                .any(|e| e.get("from").is_some_and(|id| id == "callback-cancel")));
            assert!(
                !next
                    .iter()
                    .any(|e| e["kind"] == SHELL && e["node_id"] == "cancel-observed"),
                "committed A also cancelled"
            );
            let recorded_text = |events: &[Map<String, JsonValue>], text| {
                events.iter().any(|e| {
                    e.get("fact")
                        .is_some_and(|f| f["chunk"]["data"]["value"] == text)
                })
            };
            assert!(recorded_text(&next, "Task B"));
            assert!(!recorded_text(&next, "Task from publication callback"));
            provider(&next, submit("attempt-stale"));
            let rejected = drain();
            assert_eq!(rejected.iter().filter(arrive).count(), 0);
            assert!(rejected.iter().any(|e| e["fact"]["result"]
                .as_str()
                .is_some_and(|s| s.contains("draft_read_failed"))));
            provider(&rejected, write("draft-b", "[\"answer B\"]"));
            provider(&drain(), submit("commit-b"));
            let revised = drain();
            assert_eq!(
                revised.iter().filter(arrive).count(),
                0,
                "B's candidate is revised with the feedback before it publishes"
            );
            assert!(
                revised.iter().any(|e| e
                    .get("fact")
                    .is_some_and(|f| f["chunk"]["data"] == "Feedback from committed collection")),
                "A's publication feedback reaches B's turn"
            );
            provider(&revised, submit("commit-b-revised"));
            let events = drain();
            let b = events.iter().filter(arrive).collect::<Vec<_>>();
            assert_eq!(b.len(), 2, "B publishes after the revision leg");
            assert_eq!(b[0]["value"]["value"]["value"], "answer B");
            assert_eq!(b[1]["value"]["dynamic"]["kind"], "complete");
            assert!(recorded_text(&events, "Task from publication callback"));
        }

        #[test]
        fn worker_dynamic_nudges_hold_empty_and_nonempty_candidates() {
            use serde_json::json;
            for (run, draft) in [
                ("worker-empty", json!([])),
                ("worker-items", json!(["unpublished"])),
            ] {
                let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                let data = tempfile::tempdir().unwrap();
                let host = crate::rust_runtime::RustRuntime::load(
                    &crate::work_host(),
                    &[manifest.join("../../lua")],
                    data.path().display().to_string(),
                )
                .unwrap();
                crate::canonical_conversation::install(host.work_lua());
                let graph = compile_mag_source(
                    &host,
                    run,
                    include_str!("fixtures/worker-dynamic-nudges.mag"),
                );
                assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
                let started = host.start(run, &graph).unwrap();
                assert!(started.ok, "{:?}", started.error);
                let drain = || drain_canonical(&host).unwrap();
                let initial = drain();
                let receipt = |events: &[Map<String, JsonValue>], operation: &str| {
                    events
                        .iter()
                        .find_map(|e| {
                            let fact = e.get("fact")?;
                            let result = fact.get("result")?.as_str()?;
                            let parsed: JsonValue = serde_json::from_str(result).ok()?;
                            (parsed["operation"] == operation).then_some(parsed)
                        })
                        .unwrap_or_else(|| {
                            panic!("missing draft receipt for {operation}: {events:?}")
                        })
                };
                let provider = |events: &[Map<String, JsonValue>], value| {
                    mock_reply(&host, tool_invoke(events, "mock-provider"), value, None)
                };
                let write = |id, draft: &JsonValue| json!({"id":id,"name":"write_output","arguments":{"new_string":draft.to_string(),"validate":true}});
                let submit = |id| json!({"finish_reason":"tool_calls","tool_calls":[{"id":id,"name":"submit_output","arguments":{}}]});
                provider(
                    &initial,
                    json!({"finish_reason":"tool_calls","tool_calls":[{"id":"child","name":"mag-apply","args":{}}, write("draft", &draft)]}),
                );
                let calls = drain();
                let apply = tool_invoke(&calls, "mag-apply");
                mock_reply(&host, apply, json!({"status":"executing"}), Some("async"));
                let candidate = drain();
                let barrier = |from: &str| {
                    initial
                        .iter()
                        .find(|e| e["kind"] == SHELL && e["node_id"] == from)
                        .unwrap()
                };
                mock_reply(&host, barrier("deliver-note"), mock_barrier_result(), None);
                let child = json!({"id":apply["id"],"disposition":"deliver","value":workflow_result("Late child")});
                assert_eq!(
                    host.bus_deferred_reply(child.as_object().unwrap())
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
                assert!(!drain().iter().any(|e| e["kind"] == "tool.invoke"));
                provider(&candidate, submit("candidate"));
                let followup = drain();
                assert!(
                    host.take_run_complete(run).unwrap().is_none(),
                    "candidate settled the result"
                );
                let published = |events: Vec<Map<String, JsonValue>>| {
                    events
                        .into_iter()
                        .filter(|e| {
                            e["kind"] == "mag.arrival"
                                && e.get("from").is_some_and(|from| from == "parent.inbox")
                                && e.get("wire")
                                    .is_some_and(|wire| wire == "nefor.agent.Result")
                        })
                        .map(|e| e["value"].clone())
                        .collect::<Vec<_>>()
                };
                assert!(published(followup.clone()).is_empty());
                for text in ["Person after feedback", "Late child"] {
                    assert!(followup
                        .iter()
                        .any(|e| e.get("fact").is_some_and(|f| f["chunk"]["data"] == text)));
                }
                // A nudge admitted during the continuation can revise even a
                // resubmission of the original draft; no candidate is leaked.
                mock_reply(
                    &host,
                    barrier("deliver-later-note"),
                    mock_barrier_result(),
                    None,
                );
                assert!(!drain().iter().any(|e| e["kind"] == "tool.invoke"));
                provider(&followup, submit("second-candidate"));
                let second_followup = drain();
                let original = receipt(&candidate, "write");
                let resubmitted = receipt(&second_followup, "submit");
                assert_eq!(resubmitted["submission"], "accepted", "{resubmitted}");
                assert_eq!(resubmitted["draft"], original["draft"]);
                assert!(published(second_followup.clone()).is_empty());
                assert!(host.take_run_complete(run).unwrap().is_none());
                assert!(second_followup.iter().any(|e| e
                    .get("fact")
                    .is_some_and(|f| f["chunk"]["data"] == "Person during continuation")));
                provider(
                    &second_followup,
                    json!({"finish_reason":"tool_calls","tool_calls":[json!({"id":"rewrite","name":"write_output","arguments":{"old_string":draft.to_string(),"new_string":"[\"first\",\"second\"]","validate":true}})]}),
                );
                let revised = drain();
                let edit = receipt(&revised, "edit");
                assert_eq!(edit["draft"], original["draft"]);
                assert_eq!(edit["write"], "saved", "{edit}");
                provider(&revised, submit("final"));
                let events = drain();
                let output = published(events);
                assert_eq!(output.len(), 3, "{output:?}");
                let collection = output[2]["dynamic"]["collection"].as_str().unwrap();
                for (index, text) in ["first", "second"].into_iter().enumerate() {
                    assert_eq!(
                        output[index]["value"],
                        json!({"constructor":"Ok","value":text})
                    );
                    assert_eq!(
                        output[index]["dynamic"],
                        json!({"kind":"item","collection":collection,"index":index})
                    );
                }
                assert!(output.iter().all(|v| v.get("collection_seq").is_none()));
                let result = host
                    .take_run_complete(run)
                    .unwrap()
                    .unwrap()
                    .result
                    .unwrap();
                assert_eq!(
                    result["dynamic"],
                    json!({"kind":"complete","collection":collection,"count":2})
                );
            }
        }

        #[test]
        fn authored_structured_model_submits_a_typed_value_without_an_executor() {
            use serde_json::json;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let run = "authored-structured";
            let graph = compile_mag_source(
                &host,
                run,
                include_str!("fixtures/model-node/structured.mag"),
            );
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let turn = |call: JsonValue| {
                let events = drain_canonical(&host).unwrap();
                assert!(!events
                    .iter()
                    .any(|e| e.get("wire").and_then(JsonValue::as_str)
                        == Some("nefor.tools.ToolCalls")));
                assert!(host.take_run_complete(run).unwrap().is_none());
                let request = tool_invoke(&events, "mock-provider");
                assert_eq!(
                    host.bus_response(
                        request["id"].as_str().unwrap(),
                        Some(&json!({
                            "finish_reason":"tool_calls", "tool_calls":[call],
                        })),
                        None,
                        None
                    )
                    .unwrap()
                    .as_deref(),
                    Some(run)
                );
            };
            let review = json!({"accepted":true,"count":2});
            turn(
                json!({"id":"write","name":"write_output","arguments":{"new_string":review.to_string(),"validate":true}}),
            );
            turn(json!({"id":"submit","name":"submit_output","arguments":{}}));
            drain_canonical(&host).unwrap();
            let result = host
                .take_run_complete(run)
                .unwrap()
                .unwrap()
                .result
                .unwrap();
            assert_eq!(result["value"], json!({"constructor":"Ok","value":review}));
            assert!(result.get("dynamic").is_none());
        }

        #[test]
        fn authored_dynamic_turn_releases_nudges_at_explicit_completion() {
            for draft in [
                serde_json::json!(["second", "first", "second"]),
                serde_json::json!([]),
            ] {
                check_dynamic_turn(draft, false, false);
            }
        }

        #[test]
        fn authored_dynamic_turn_settles_only_on_stream_completion() {
            for draft in [
                serde_json::json!(["second", "first", "second"]),
                serde_json::json!([]),
            ] {
                check_dynamic_turn(draft, true, false);
            }
        }

        #[test]
        fn authored_dynamic_turn_settles_provider_error_without_releasing_nudges() {
            check_dynamic_turn(serde_json::json!([]), true, true);
        }

        #[test]
        fn authored_dynamic_turn_settles_explicit_provider_interrupts() {
            use serde_json::json;
            for run in ["synthetic", "finish-reason", "observation"] {
                let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                let data = tempfile::tempdir().unwrap();
                let host = crate::rust_runtime::RustRuntime::load(
                    &crate::work_host(),
                    &[manifest.join("../../lua")],
                    data.path().display().to_string(),
                )
                .unwrap();
                crate::canonical_conversation::install(host.work_lua());
                let source = include_str!("fixtures/dynamic-turn.mag")
                    .replace("], terminal_edges)", "], stream_edges)");
                let graph = compile_mag_source(&host, run, &source);
                assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
                assert!(host.start(run, &graph).unwrap().ok);
                let events = drain_canonical(&host).unwrap();
                let id = tool_invoke(&events, "mock-provider")["id"]
                    .as_str()
                    .unwrap();
                host.bus_observation(
                    id,
                    "mock-provider",
                    "transcript",
                    &json!({"kind":"text", "text":"Partial answer"}),
                )
                .unwrap();
                let partial = drain_canonical(&host).unwrap();
                assert!(
                    partial
                        .iter()
                        .any(|e| e.get("fact").is_some_and(
                            |f| f["kind"] == "message_started" && f["role"] == "assistant"
                        )),
                    "{partial:?}"
                );
                if run == "synthetic" {
                    assert_eq!(host.interrupt_run(run, "mock interrupt").unwrap(), 1);
                } else if run == "finish-reason" {
                    let interrupted = json!({"finish_reason":"interrupted", "error":"mock interrupt", "text":"", "tool_calls":[{"id":"must-not-run", "name":"mag-apply", "arguments":{}}]});
                    assert_eq!(
                        host.bus_response(id, Some(&interrupted), None, None)
                            .unwrap()
                            .as_deref(),
                        Some(run)
                    );
                } else {
                    host.bus_observation(
                        id,
                        "mock-provider",
                        "conversation",
                        &json!({"kind":"interrupted", "message":"mock interrupt"}),
                    )
                    .unwrap();
                    let response = json!({"finish_reason":"stop", "text":"Partial answer"});
                    assert_eq!(
                        host.bus_response(id, Some(&response), None, None)
                            .unwrap()
                            .as_deref(),
                        Some(run)
                    );
                }
                let settled = drain_canonical(&host).unwrap();
                assert!(host.take_run_failed(run).unwrap().is_none(), "{settled:?}");
                let result = host
                    .take_run_complete(run)
                    .unwrap()
                    .unwrap()
                    .result
                    .unwrap();
                assert_eq!(result["value"]["constructor"], "Error");
                assert_eq!(
                    result["value"]["value"]["reason"]["constructor"],
                    "ProviderError"
                );
                assert_eq!(
                    result["value"]["value"]["reason"]["value"]["message"],
                    "mock interrupt"
                );
                assert!(result.get("dynamic").is_none());
                let terminal_facts: Vec<_> = settled
                    .iter()
                    .filter_map(|e| e.get("fact"))
                    .filter_map(|f| f["kind"].as_str())
                    .filter(|kind| {
                        [
                            "message_completed",
                            "message_interrupted",
                            "turn_completed",
                            "turn_interrupted",
                            "turn_failed",
                        ]
                        .contains(kind)
                    })
                    .collect();
                assert_eq!(terminal_facts, ["message_completed", "turn_interrupted"]);
                assert!(
                    !settled.iter().any(|e| e["kind"] == "tool.invoke"
                        || e.get("wire")
                            .is_some_and(|wire| wire == "nefor.turn.Completed")),
                    "{settled:?}"
                );
                assert_eq!(
                    settled
                        .iter()
                        .filter(|e| e["kind"] == "tool.cancel" && e["id"] == id)
                        .count(),
                    usize::from(run == "synthetic")
                );
                assert!(host
                    .bus_response(id, Some(&json!({"finish_reason":"stop"})), None, None)
                    .unwrap()
                    .is_none());
                assert!(host.end_run(run, TeardownReason::RunComplete).unwrap());
                let reaped = drain_canonical(&host).unwrap();
                assert!(
                    reaped
                        .iter()
                        .any(|e| e["kind"] == "mag.actor_killed" && e["id"] == "inbox"),
                    "{reaped:?}"
                );
                assert!(!reaped.iter().any(|e| e["kind"] == "tool.cancel"));
            }
        }

        #[test]
        fn authored_dynamic_turn_hard_teardown_in_tool_leg_does_not_refire() {
            use serde_json::json;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let root = data.path().display().to_string();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                root,
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let run = "dynamic-tool-kill";
            let source = include_str!("fixtures/dynamic-turn.mag")
                .replace("], terminal_edges)", "], stream_edges)");
            let graph = compile_mag_source(&host, run, &source);
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            assert!(host.start(run, &graph).unwrap().ok);
            let started = drain_canonical(&host).unwrap();
            let provider = tool_invoke(&started, "mock-provider")["id"]
                .as_str()
                .unwrap();
            let calls = json!({"finish_reason":"tool_calls", "tool_calls":[
                {"id":"pending", "name":"mag-apply", "arguments":{}},
                {"id":"settled", "name":"mag-apply", "arguments":{}}
            ]});
            host.bus_response(provider, Some(&calls), None, None)
                .unwrap();
            let round = drain_canonical(&host).unwrap();
            let ids: Vec<_> = round
                .iter()
                .filter(|e| e["kind"] == "tool.invoke" && e["name"] == "mag-apply")
                .map(|e| e["id"].as_str().unwrap())
                .collect();
            let [pending, settled] = ids[..] else {
                panic!("expected two calls: {round:?}")
            };
            host.bus_response(
                settled,
                Some(&json!({"text":"settled sibling"})),
                None,
                None,
            )
            .unwrap();
            assert!(host.end_run(run, TeardownReason::Killed).unwrap());
            let reaped = drain_canonical(&host).unwrap();
            assert!(!reaped.iter().any(|e| e["kind"] == "tool.invoke"));
            assert_eq!(
                reaped
                    .iter()
                    .filter(|e| e["kind"] == "tool.cancel")
                    .map(|e| e["id"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [pending]
            );
            assert!(reaped
                .iter()
                .any(|e| e["kind"] == "mag.actor_killed" && e["id"] == "inbox"));
            assert!(host
                .bus_response(pending, Some(&json!({"text":"too late"})), None, None)
                .unwrap()
                .is_none());
        }

        #[test]
        fn worker_requests_deferred_reply_only_for_its_declared_tool() {
            use serde_json::json;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());

            for (run, workflow_start, deferred_tool) in [
                (
                    "alternate-start",
                    r#"WorkflowStart.Tool("start-child")"#,
                    Some("start-child"),
                ),
                ("disabled-start", "WorkflowStart.Disabled", None),
            ] {
                let source = format!(
                    r#"
import nefor.{{>>>, AuthoredModel, ResolvedModel, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, disabled_compaction, no_reasoning_effort, source}}
import nefor.actors.{{AgentConfig, WorkerConfig, WorkflowStart, agent}}

let resolve: fn(Unit) -> AuthoredModel = |_| => AuthoredModel.ResolvedModel(ResolvedModel {{
  model: "mock-model", provider: "mock-provider", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction,
}})
let config = WorkerConfig<Unit> {{
  agent: AgentConfig<Unit> {{model: nil, system: "Test workflow feedback.",
    toolset: Toolset {{policy: ToolApprovalPolicy.ReadOnly, tools: ["start-child", "lookup", "mag-apply"]}},
  }},
  workflow_start: {workflow_start},
}}
compile_graph(source("task", "Test") >>> agent<Unit, String, TextAnswer>("worker", resolve, config))
"#
                );
                let graph = compile_mag_source(&host, run, &source);
                assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
                let started = host.start(run, &graph).unwrap();
                assert!(started.ok, "{:?}", started.error);
                let events = drain_canonical(&host).unwrap();
                let request = stock_request(&events);
                let batch = json!({"finish_reason":"tool_calls", "tool_calls":[
                    {"id":"child", "name":"start-child", "arguments":{}},
                    {"id":"sibling", "name":"lookup", "arguments":{}},
                    {"id":"legacy", "name":"mag-apply", "arguments":{}}
                ]});
                stock_reply_for(&host, request, batch, Some(run));
                let events = drain_canonical(&host).unwrap();
                for name in ["start-child", "lookup", "mag-apply"] {
                    let call = tool_invoke(&events, name);
                    assert_eq!(
                        call["invocation"].get("deferred_reply"),
                        (deferred_tool == Some(name)).then_some(&JsonValue::Bool(true)),
                        "{run}: {name}"
                    );
                    assert_eq!(
                        call["args"]["allowlist"],
                        json!(["start-child", "lookup", "mag-apply"])
                    );
                    assert_eq!(call["args"]["approval_policy"], "ReadOnly");
                }
            }
        }

        fn check_dynamic_turn(draft: JsonValue, settle: bool, provider_error: bool) {
            use serde_json::json;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let run = if settle {
                "dynamic-settlement"
            } else {
                "dynamic-followup"
            };
            let source = include_str!("fixtures/dynamic-turn.mag");
            let source = if settle {
                source.replace("], terminal_edges)", "], stream_edges)")
            } else {
                source.to_owned()
            };
            let case = if provider_error { "dynamic-error" } else { run };
            let graph = compile_mag_source(&host, case, &source);
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host.start(run, &graph).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let request = |events: &[Map<String, JsonValue>]| {
                tool_invoke(events, "mock-provider")["id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            let respond = |request: &str, result: JsonValue| {
                assert_eq!(
                    host.bus_response(request, Some(&result), None, None)
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            let assert_held = |events: &[Map<String, JsonValue>]| {
                assert!(
                    !events
                        .iter()
                        .any(|e| e.get("wire").unwrap_or(&JsonValue::Null)
                            == "nefor.turn.Completed"
                            || e.get("wire").unwrap_or(&JsonValue::Null) == "nefor.agent.Result"
                            || (e.get("fact").unwrap_or(&JsonValue::Null)["kind"]
                                == "message_started"
                                && e.get("fact").unwrap_or(&JsonValue::Null)["role"] == "user")),
                    "{events:?}"
                );
                assert!(host.take_run_complete(run).unwrap().is_none());
            };
            let activity = |events: &[Map<String, JsonValue>]| -> Vec<&'static str> {
                events
                    .iter()
                    .filter_map(|e| match e["kind"].as_str()? {
                        "mag.firing" if e.get("id")?.as_str()? == "model" => Some("firing"),
                        "mag.actor_busy" if e.get("id")?.as_str()? == "model" => Some("busy"),
                        "mag.actor_idle" if e.get("id")?.as_str()? == "model" => Some("idle"),
                        "mag.arrival"
                            if e.get("from")?.as_str()? == "model"
                                && e.get("wire")?.as_str()? == "nefor.turn.Completed" =>
                        {
                            Some("completed")
                        }
                        "tool.invoke" if e.get("name")?.as_str()? == "mock-provider" => {
                            Some("request")
                        }
                        _ => None,
                    })
                    .collect()
            };
            let initial = drain();
            // Direct prompt delivery already opens the window.
            assert_eq!(activity(&initial), ["firing", "busy", "request"]);
            respond(
                &request(&initial),
                json!({"finish_reason":"tool_calls", "tool_calls":[
                    {"id":"async","name":"mag-apply","arguments":{"marker":"deliver"}},
                    {"id":"hold-round","name":"mag-apply","arguments":{"marker":"hold"}},
                    {"id":"draft","name":"write_output","arguments":{"new_string":draft.to_string(),"validate":true}}
                ]}),
            );
            let calls = drain();
            assert_held(&calls);
            let invoke = |marker: &str| {
                let call = calls
                    .iter()
                    .find(|e| {
                        e.get("args")
                            .is_some_and(|args| args["args"]["marker"] == marker)
                    })
                    .unwrap();
                assert_eq!(call["invocation"]["deferred_reply"], true);
                call["id"].as_str().unwrap()
            };
            let ack = |id| {
                host.bus_response(
                    id,
                    Some(&json!({"status":"executing"})),
                    None,
                    Some("async"),
                )
                .unwrap();
            };
            let id = invoke("deliver");
            ack(id);
            let reply =
                json!({"id":id,"disposition":"deliver","value":workflow_result("From a workflow")});
            assert_eq!(
                host.bus_deferred_reply(reply.as_object().unwrap())
                    .unwrap()
                    .as_deref(),
                Some(run)
            );
            let deferred = drain();
            assert!(deferred
                .iter()
                .any(|e| e.get("wire").and_then(JsonValue::as_str)
                    == Some("nefor.turn.WorkflowResult")));
            assert_held(&deferred);
            ack(invoke("hold"));
            let round = drain();
            // Neither held value may ride on the tool feedback, even though
            // both are already in the inbox when the round resumes.
            assert_held(&round);
            respond(
                &request(&round),
                json!({"finish_reason":"stop","text":"Not submitted"}),
            );
            let retry = drain();
            assert_held(&retry);
            let terminal = if provider_error {
                json!({"finish_reason":"error","error":"mock failure"})
            } else {
                json!({"finish_reason":"tool_calls","tool_calls":[
                    {"id":"submit","name":"submit_output","arguments":{}}
                ]})
            };
            respond(&request(&retry), terminal);
            let completed = drain();
            assert!(
                host.take_run_failed(run).unwrap().is_none(),
                "{completed:?}"
            );
            let model_arrivals: Vec<_> = completed
                .iter()
                .filter(|e| {
                    e["kind"] == "mag.arrival"
                        && e.get("from").unwrap_or(&JsonValue::Null) == "model"
                        && (e.get("wire").unwrap_or(&JsonValue::Null) == "nefor.agent.Result"
                            || e.get("wire").unwrap_or(&JsonValue::Null) == "nefor.turn.Completed")
                })
                .collect();
            if provider_error {
                let result = host
                    .take_run_complete(run)
                    .unwrap()
                    .unwrap()
                    .result
                    .unwrap();
                assert!(result.get("dynamic").is_none());
                assert_eq!(result["value"]["constructor"], "Error");
                assert_eq!(
                    result["value"]["value"]["reason"]["constructor"],
                    "ProviderError"
                );
                assert_eq!(
                    result["value"]["value"]["reason"]["value"]["message"],
                    "mock failure"
                );
                assert!(
                    !completed.iter().any(|e| {
                        (e["kind"] == "tool.invoke"
                            && e.get("name").and_then(JsonValue::as_str) == Some("mock-provider"))
                            || (e.get("fact").unwrap_or(&JsonValue::Null)["kind"]
                                == "message_started"
                                && e.get("fact").unwrap_or(&JsonValue::Null)["role"] == "user")
                    }),
                    "held nudges refired the provider after terminal Error: {completed:?}"
                );
                assert_eq!(model_arrivals.len(), 1, "{model_arrivals:?}");
                assert_eq!(model_arrivals[0]["wire"], "nefor.agent.Result");
                return;
            }
            assert_eq!(
                model_arrivals.last().unwrap()["wire"],
                "nefor.turn.Completed"
            );
            let items = draft.as_array().unwrap();
            assert_eq!(model_arrivals.len(), items.len() + 2, "{model_arrivals:?}");
            assert!(model_arrivals
                .iter()
                .all(|e| e["value"].get("collection_seq").is_none()));
            let marker = &model_arrivals[items.len()]["value"];
            let collection = marker["dynamic"]["collection"].as_str().unwrap();
            for (index, item) in items.iter().enumerate() {
                let value = &model_arrivals[index]["value"];
                assert_eq!(value["value"], json!({"constructor":"Ok","value":item}));
                assert_eq!(
                    value["dynamic"],
                    json!({"kind":"item","collection":collection,"index":index})
                );
            }
            assert_eq!(
                marker["dynamic"],
                json!({"kind":"complete","collection":collection,"count":items.len()})
            );
            if settle {
                let result = host
                    .take_run_complete(run)
                    .unwrap()
                    .unwrap()
                    .result
                    .unwrap();
                assert_eq!(result["dynamic"], marker["dynamic"]);
                assert_eq!(result["value"], json!({"constructor":"Ok", "value":null}));
            } else {
                let messages: Vec<_> = completed
                    .iter()
                    .filter_map(|e| {
                        let fact = e.get("fact")?;
                        if fact["kind"] != "message_started" || fact["role"] != "user" {
                            return None;
                        }
                        let text = completed
                            .iter()
                            .filter_map(|e| e.get("fact"))
                            .find(|chunk| {
                                chunk["kind"] == "content_chunk_appended"
                                    && chunk["message_id"] == fact["message_id"]
                            })
                            .unwrap()["chunk"]["data"]
                            .as_str()
                            .unwrap();
                        Some((text, fact["input_cause"].as_str()))
                    })
                    .collect();
                assert_eq!(
                    messages,
                    [
                        ("From a person", None),
                        ("From a workflow", Some("internal_async_completion"))
                    ]
                );
                // The inbox decides after the model settles.
                assert_eq!(
                    activity(&completed),
                    ["completed", "idle", "firing", "busy", "request"]
                );
                let followup = request(&completed);
                assert_ne!(followup, request(&retry));
                assert!(activity(&drain()).is_empty());

                // A failed provider reply settles the fresh turn without a retry
                // or an additional nudge from the fixture's tool-call edge.
                respond(
                    &followup,
                    json!({"finish_reason":"error","error":"mock failure"}),
                );
                assert_eq!(activity(&drain()), ["idle"]);
                assert!(activity(&drain()).is_empty());
                assert!(host.take_run_complete(run).unwrap().is_none());
            }
        }

        #[test]
        fn authored_repeat_collections_reach_context() {
            check_repeat_collections(false);
        }

        #[test]
        fn authored_repeat_collections_through_traverse() {
            check_repeat_collections(true);
        }

        fn check_repeat_collections(traverse: bool) {
            use serde_json::json;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let run = if traverse {
                "repeat-traverse"
            } else {
                "repeat-context"
            };
            let source = include_str!("fixtures/repeat-collections.mag");
            let source = if traverse {
                source.replace(
                    "let collector = context<String>(\"collect\")",
                    "let collector = traverse(\"workers\", identity<String>(\"worker\")) >>> context<String>(\"collect\")",
                )
            } else {
                source.to_owned()
            };
            std::fs::write(data.path().join("main.mag"), source).unwrap();
            let artifact = mag::compile_file_with_inputs_and_module_roots_and_options_and_syntax(
                data.path(),
                "main.mag",
                serde_json::json!({"factory_contracts": host.registry_contracts().unwrap()}),
                &[
                    crate::mag_checkout::root().join("lib"),
                    manifest.join("../../mag/lib"),
                    manifest.join("../../examples/nefor-agent/mag/lib"),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
            .expect("compile authored collection program");
            let graph = crate::artifact_program(&artifact).unwrap();
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host
                .start_program(run, &graph.initial, &graph.operations)
                .unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let request = |events: &[Map<String, JsonValue>]| {
                tool_invoke(events, "mock-provider")["id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            let respond = |request: &str, result: JsonValue| {
                assert_eq!(
                    host.bus_response(request, Some(&result), None, None)
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            let mut next = request(&drain());
            let mut collections = Vec::new();
            for (round, draft) in [json!(["b", "a", "b"]), json!(["followup"]), json!([])]
                .into_iter()
                .enumerate()
            {
                let mut calls = vec![
                    json!({"id":format!("draft-{round}"),"name":"write_output","arguments":{"new_string":draft.to_string(),"validate":true}}),
                ];
                if round < 2 {
                    calls.push(json!({"id":format!("nudge-{round}"),"name":"mag-apply","arguments":{"marker":"queue a person nudge"}}));
                }
                respond(
                    &next,
                    json!({"finish_reason":"tool_calls", "tool_calls":calls}),
                );
                let feedback = drain();
                let feedback = if round < 2 {
                    let tool = tool_invoke(&feedback, "mag-apply")["id"].as_str().unwrap();
                    host.bus_response(
                        tool,
                        Some(&json!({"status":"executing"})),
                        None,
                        Some("async"),
                    )
                    .unwrap();
                    drain()
                } else {
                    feedback
                };
                respond(
                    &request(&feedback),
                    json!({"finish_reason":"tool_calls","tool_calls":[
                        {"id":format!("submit-{round}"),"name":"submit_output","arguments":{}}
                    ]}),
                );
                let events = drain();
                assert!(host.take_run_failed(run).unwrap().is_none(), "{events:?}");
                assert!(host.take_run_complete(run).unwrap().is_none());
                let markers = |actor: &str| -> Vec<_> {
                    events
                        .iter()
                        .filter(|e| {
                            e["kind"] == "mag.arrival"
                                && e.get("from").and_then(JsonValue::as_str) == Some(actor)
                        })
                        .filter_map(|e| e.get("value")?.get("dynamic"))
                        .filter(|dynamic| dynamic["kind"] == "complete")
                        .collect()
                };
                let markers_from_model = markers("model");
                assert_eq!(markers_from_model.len(), 1);
                let marker = markers_from_model[0];
                let collection = marker["collection"].as_str().unwrap();
                assert!(!collections.contains(&collection.to_owned()));
                collections.push(collection.to_owned());
                assert_eq!(marker["count"], draft.as_array().unwrap().len());
                if traverse {
                    assert_eq!(markers("workers.output"), [marker]);
                }
                let collected: Vec<_> = events
                    .iter()
                    .filter(|e| {
                        e["kind"] == "mag.arrival"
                            && e.get("from").and_then(JsonValue::as_str) == Some("collect")
                            && e.get("wire").and_then(JsonValue::as_str)
                                == Some("generic-provider.ProviderOut")
                    })
                    .map(|e| &e["value"]["value"]["content"]["value"])
                    .collect();
                assert_eq!(collected, [&draft]);
                if round < 2 {
                    next = request(&events);
                }
            }
            assert!(host.end_run(run, TeardownReason::Killed).unwrap());
        }

        fn compile_mag_source(
            host: &crate::rust_runtime::RustRuntime,
            name: &str,
            source: &str,
        ) -> JsonValue {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let scratch = tempfile::Builder::new()
                .prefix("mag-kernel-shell-")
                .tempdir()
                .expect("create shell test workspace");
            let source_dir = scratch.path();
            std::fs::write(source_dir.join("main.mag"), source).expect("write shell test program");
            if matches!(
                name,
                "deferred-workflow" | "workflow-result-cause" | "workflow-result-budget"
            ) {
                std::fs::write(source_dir.join("args.json"), "{}").expect("write mock args");
            }
            let contracts = host.registry_contracts().expect("runtime contracts");
            let artifact = mag::compile_file_with_inputs_and_module_roots_and_options_and_syntax(
                source_dir,
                "main.mag",
                serde_json::json!({"factory_contracts": contracts}),
                &[
                    crate::mag_checkout::root().join("lib"),
                    manifest.join("../../mag/lib"),
                    manifest.join("../../examples/nefor-agent/mag/lib"),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
            .expect("compile MAG test program");
            crate::artifact_modification(&artifact).expect("normalize shell artifact")
        }

        fn compile_mag_source_error(
            host: &crate::rust_runtime::RustRuntime,
            source: &str,
        ) -> String {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                source,
                &manifest,
                serde_json::json!({"factory_contracts": host.registry_contracts().expect("runtime contracts")}),
                &[
                    crate::mag_checkout::root().join("lib"), manifest.join("../../mag/lib"),
                    manifest.join("../../examples/nefor-agent/mag/lib"),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
            .expect_err("MAG source must fail compilation")
            .to_string()
        }

        fn actor_params<'a>(artifact: &'a JsonValue, actor: &str) -> &'a JsonValue {
            artifact["actors"]
                .as_array()
                .expect("initial actors")
                .iter()
                .find(|candidate| candidate["id"] == actor)
                .unwrap_or_else(|| panic!("actor {actor}"))
                .get("params")
                .expect("actor params")
        }

        fn compile_mag_eval_expression(
            host: &crate::rust_runtime::RustRuntime,
            name: &str,
            expression: &str,
        ) -> JsonValue {
            let source = format!(
                r#"import nefor.artifact.{{}}
    import nefor.contracts.{{}}
    import nefor.graph.{{}}
    import nefor.process.{{}}
    import nefor.result.{{}}
    import nefor.shell.{{}}
    let start = nefor.graph.source("start", nil)
    let operation = {expression}
    let result = nefor.graph.output_for("result", operation)
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [
      nefor.graph.edge(start, operation),
      nefor.graph.edge(operation, result),
    ])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
    "#
            );
            compile_mag_source(host, name, &source)
        }

        #[test]
        fn bounded_unicode_projection_crosses_the_semantic_validation_host_boundary() {
            let host = shipped_host();
            let valid: bool = host
                .work_lua()
                .load(
                    r#"
                    local model_context = require("model-context")
                    local malformed_ok, malformed_error = pcall(
                      nefor.semantic_type.validate_value,
                      { kind = "primitive", name = "String" },
                      string.char(0xc3))
                    assert(not malformed_ok)
                    assert(tostring(malformed_error):find("invalid type: byte array", 1, true))

                    local projected = model_context._utf8_head("éx", 2)
                    assert(projected == "é")
                    local ok, validation = pcall(
                      nefor.semantic_type.validate_value,
                      { kind = "primitive", name = "String" },
                      projected)
                    return ok and validation.ok == true
                    "#,
                )
                .eval()
                .expect("evaluate projected semantic value");
            assert!(
                valid,
                "bounded Unicode must remain JSON-valid across mlua serde"
            );
        }

        #[test]
        fn embedded_nefor_quick_guide_compiles_with_runtime_contracts() {
            let guide =
                include_str!("../../../mag/book/02. nefor/00. Nefor MAG in Five Minutes.md");
            let host = shipped_host();
            let mut count = 0;
            for entry in guide.split("\n```mag\n").skip(1) {
                let (source, _) = entry
                    .split_once("\n```\n")
                    .expect("embedded Nefor guide standalone MAG fence");
                compile_book_workflow(&host, source).expect("compile exact embedded Nefor guide");
                count += 1;
            }
            assert_eq!(
                count, 3,
                "expected both shell examples and the worked development example"
            );
        }

        fn compile_book_workflow(
            host: &crate::rust_runtime::RustRuntime,
            source: &str,
        ) -> Result<JsonValue, mag::error::MagError> {
            let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            let example = repository.join("examples/nefor-agent/mag/lib");
            mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                source,
                &example,
                serde_json::json!({"factory_contracts": host.registry_contracts().expect("runtime contracts")}),
                &[
                    crate::mag_checkout::root().join("lib"),
                    repository.join("mag/lib"),
                    example.clone(),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
        }

        #[test]
        fn development_workflow_fixture_satisfies_v4_runtime_contracts() {
            let host = shipped_host();
            let source = include_str!("fixtures/development_workflow_v4.mag");
            let artifact =
                compile_book_workflow(&host, source).expect("compile development workflow fixture");
            let decoded =
                crate::artifact_program(&artifact).expect("decode development workflow fixture");
            let actors = decoded.initial["actors"]
                .as_array()
                .expect("fixture actors");
            for factory in [
                "nefor.factory.shell-script",
                "nefor.factory.dynamic-each",
                "nefor.factory.dynamic-output",
                "nefor.factory.dynamic-all",
            ] {
                assert!(
                    actors.iter().any(|actor| actor["factory"] == factory),
                    "fixture must exercise {factory}"
                );
            }
            for retired in [
                "nefor.factory.discard",
                "nefor.factory.output",
                "nefor.factory.product-first",
                "nefor.factory.product-join",
                "nefor.factory.product-split",
                "nefor.factory.collector",
                "nefor.factory.sequence-empty",
                "nefor.factory.adt-pack",
                "nefor.factory.adt-unpack",
            ] {
                assert!(
                    !actors.iter().any(|actor| actor["factory"] == retired),
                    "fixture must not restore retired scaffolding actor {retired}"
                );
            }
            assert!(decoded.initial.get("junctions").is_none());
            assert!(
                decoded.initial["routes"].as_array().is_some_and(|routes| {
                    routes.iter().any(|route| {
                        route["transforms"]
                            .as_array()
                            .is_some_and(|steps| !steps.is_empty())
                    })
                }),
                "fixture fixed composition lowers to route transformations"
            );
            assert!(
                decoded.operations.iter().any(|operation| {
                    operation["template"]["actors"]
                        .as_array()
                        .is_some_and(|actors| !actors.is_empty())
                }),
                "fixture declares a runtime-sized worker operation"
            );
            assert_eq!(
                actor_params(&decoded.initial, "verification.build")["script"],
                "cargo build"
            );
            assert_eq!(
                actor_params(&decoded.initial, "verification.test")["script"],
                "cargo test"
            );

            assert!(
                host.begin_run("mag-book-contracts", "mag-book-contracts", None)
                    .expect("begin fixture run")
                    .ok
            );
            let started = host
                .start_program("mag-book-contracts", &decoded.initial, &decoded.operations)
                .expect("start fixture modification");
            assert!(
                started.ok,
                "fixture host validation failed: {:?}",
                started.error
            );
            host.end_run("mag-book-contracts", TeardownReason::RunComplete)
                .expect("end fixture host run");
        }

        #[test]
        fn zero_actor_workers_execute_as_isolated_v4_traversal_templates() {
            let host = shipped_host();
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let source_dir = std::env::temp_dir().join(format!(
                "mag-kernel-v4-traverse-workers-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&source_dir);
            std::fs::create_dir_all(&source_dir).expect("create traversal test workspace");

            let cases = [
                (
                    "identity-empty",
                    "nefor.graph.identity<String>(\"worker\")",
                    "String",
                    "String",
                    serde_json::json!([]),
                    serde_json::json!([]),
                ),
                (
                    "identity",
                    "nefor.graph.identity<String>(\"worker\")",
                    "String",
                    "String",
                    serde_json::json!(["alpha", "beta"]),
                    serde_json::json!(["alpha", "beta"]),
                ),
                (
                    "fanout",
                    "nefor.node.fanout(\"worker\", nefor.graph.identity<String>(\"left\"), nefor.graph.identity<String>(\"right\"))",
                    "String",
                    "(String, String)",
                    serde_json::json!(["alpha", "beta"]),
                    serde_json::json!([["alpha", "alpha"], ["beta", "beta"]]),
                ),
                (
                    "choose",
                    "nefor.node.choose(\"worker\", nefor.graph.identity<String>(\"left\"), nefor.graph.identity<Int>(\"right\"))",
                    "core.types.Either<String, Int>",
                    "core.types.Either<String, Int>",
                    serde_json::json!([{"constructor":"Left","value":"alpha"},{"constructor":"Right","value":9}]),
                    serde_json::json!([{"constructor":"Left","value":"alpha"},{"constructor":"Right","value":9}]),
                ),
                (
                    "result-bind",
                    "nefor.result.and_then(\"worker\", nefor.graph.identity<core.types.Result<String, Int>>(\"input\"), nefor.result.lift<Int, String, Int>(\"lift\", nefor.graph.identity<Int>(\"value\")))",
                    "core.types.Result<String, Int>",
                    "core.types.Result<String, Int>",
                    serde_json::json!([{"constructor":"Error","value":"failed"},{"constructor":"Ok","value":9}]),
                    serde_json::json!([{"constructor":"Error","value":"failed"},{"constructor":"Ok","value":9}]),
                ),
                (
                    "sequence",
                    "nefor.node.sequence([nefor.graph.identity<String>(\"first\"), nefor.graph.identity<String>(\"second\")])",
                    "String",
                    "List<String>",
                    serde_json::json!(["alpha", "beta"]),
                    serde_json::json!([["alpha", "alpha"], ["beta", "beta"]]),
                ),
            ];

            for (name, worker, input_type, output_type, provider_values, expected) in cases {
                let source = format!(
                    r#"
import core.types.{{}}
import nefor.actors.{{}}
import nefor.artifact.{{}}
import nefor.contracts.{{}}
import nefor.dynamic.{{}}
import nefor.graph.{{}}
import nefor.node.{{}}
import nefor.result.{{}}
type InvestigationInput {{prompt: String}}
let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(model)
let configured_model = nefor.actors.ResolvedModel {{compaction_policy: nefor.actors.disabled_compaction, provider: "test-provider", model: "test-model", reasoning_effort: nefor.actors.no_reasoning_effort}}
let start = nefor.graph.source("task", InvestigationInput {{prompt: "produce values"}})
let planner = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, nefor.dynamic.DynamicList<{input_type}>>("planner", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {{workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {{model: configured_model, system: "Return values.", toolset: nefor.contracts.Toolset {{policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}}}}})
let planned = nefor.node.`>>>`(start, planner)
let traversal = nefor.dynamic.traverse("traversal", {worker})
let lifted = nefor.result.lift<nefor.dynamic.DynamicList<{input_type}>, nefor.contracts.AgentError, nefor.dynamic.DynamicList<{output_type}>>("lifted", traversal)
let completed = nefor.result.`>=>`(planned, lifted)
let contextual = nefor.result.map(completed, nefor.dynamic.context<{output_type}>("completed-context"))
nefor.artifact.compile_graph(contextual)
"#
                );
                std::fs::write(source_dir.join("main.mag"), source)
                    .expect("write traversal test program");
                let artifact = mag::compile_file_with_inputs_and_module_roots_and_options_and_syntax(
                    &source_dir,
                    "main.mag",
                    serde_json::json!({"factory_contracts": host.registry_contracts().expect("runtime contracts")}),
                    &[
                        crate::mag_checkout::root().join("lib"), manifest.join("../../mag/lib"),
                        manifest.join("../../examples/nefor-agent/mag/lib"),
                    ],
                    mag::CompilerOptions::default(),
                    mag::SyntaxMode::New,
                )
                .unwrap_or_else(|error| panic!("compile {name} traversal worker: {error}"));
                let decoded = crate::artifact_program(&artifact)
                    .unwrap_or_else(|error| panic!("decode {name} traversal program: {error}"));
                let operation = decoded
                    .operations
                    .iter()
                    .find(|operation| operation["id"] == "traversal.expand")
                    .unwrap_or_else(|| panic!("{name} traversal operation"));
                let template_actors = operation["template"]["actors"]
                    .as_array()
                    .expect("traversal template actors");
                assert_eq!(
                    template_actors.len(),
                    1,
                    "{name}: only the dynamic index actor remains"
                );
                assert_eq!(template_actors[0]["factory"], "nefor.factory.dynamic-index");
                assert!(operation["template"].get("junctions").is_none());
                assert!(operation["template"]["routes"].as_array().is_some());
                assert!(
                    operation["template"]["messages"]
                        .as_array()
                        .is_some_and(|messages| {
                            messages
                                .iter()
                                .all(|message| message["transforms"].is_array())
                        }),
                    "{name}: occurrence messages retain anonymous transforms"
                );

                assert!(host.begin_run(name, name, None).unwrap().ok);
                drain_canonical(&host).unwrap();
                let started = host
                    .start_program(name, &decoded.initial, &decoded.operations)
                    .unwrap();
                assert!(started.ok, "{name} start: {:?}", started.error);
                let emitted = drain_canonical(&host).unwrap();
                let request = tool_invoke(&emitted, "test-provider");
                host.bus_response(
                    request["id"].as_str().unwrap(),
                    Some(&serde_json::json!({"tool_calls": [{
                        "id": "planner-draft", "name": "write_output",
                        "args": {"new_string": provider_values.to_string(), "validate": true}
                    }]})),
                    None,
                    Some("async"),
                )
                .unwrap();
                assert!(host.take_run_complete(name).unwrap().is_none());
                let emitted = drain_canonical(&host).unwrap();
                let request = tool_invoke(&emitted, "test-provider");
                host.bus_response(
                    request["id"].as_str().unwrap(),
                    Some(&serde_json::json!({"tool_calls": [{
                        "id": "planner-submit", "name": "submit_output", "args": {}
                    }]})),
                    None,
                    Some("async"),
                )
                .unwrap();
                drain_canonical(&host).unwrap();
                let failure = host.take_run_failed(name).unwrap();
                let completion = host.take_run_complete(name).unwrap();
                assert!(completion.is_some(), "{name} did not complete: {failure:?}");
                let result = completion.unwrap().result.unwrap();
                assert_eq!(
                    result["value"]["value"]["content"]["value"], expected,
                    "{name}: {result}"
                );
                host.end_run(name, TeardownReason::RunComplete).unwrap();
                drain_canonical(&host).unwrap();
            }

            std::fs::remove_dir_all(source_dir).expect("remove traversal test workspace");
        }

        #[test]
        fn composed_worker_traverse_relocates_model_tool_and_round_edges() {
            use serde_json::json;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let run = "composed-worker-traverse";
            let artifact = mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                include_str!("fixtures/composed-worker-traverse.mag"),
                data.path(),
                json!({"factory_contracts": host.registry_contracts().unwrap()}),
                &[
                    crate::mag_checkout::root().join("lib"),
                    manifest.join("../../mag/lib"),
                    manifest.join("../../examples/nefor-agent/mag/lib"),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
            .unwrap();
            let graph = crate::artifact_program(&artifact).unwrap();
            assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
            let started = host
                .start_program(run, &graph.initial, &graph.operations)
                .unwrap();
            assert!(started.ok, "{:?}", started.error);
            let drain = || drain_canonical(&host).unwrap();
            let reply = |request: &Map<String, JsonValue>, value: JsonValue| {
                assert_eq!(
                    host.bus_response(request["id"].as_str().unwrap(), Some(&value), None, None)
                        .unwrap()
                        .as_deref(),
                    Some(run)
                );
            };
            let planner = drain();
            reply(
                tool_invoke(&planner, "mock-provider"),
                json!({"finish_reason":"tool_calls","tool_calls":[{"id":"draft","name":"write_output","arguments":{"new_string":"[{\"index\":1},{\"index\":2}]","validate":true}}]}),
            );
            let work = drain();
            reply(
                tool_invoke(&work, "mock-provider"),
                json!({"finish_reason":"tool_calls","tool_calls":[{"id":"submit","name":"submit_output","args":{}}]}),
            );
            let work = drain();
            let workers: Vec<_> = work
                .iter()
                .filter(|e| e["kind"] == "tool.invoke" && e["name"] == "mock-provider")
                .collect();
            assert_eq!(workers.len(), 2, "{work:?}");
            let calls = workers
                .iter()
                .enumerate()
                .map(|(i, request)| {
                    reply(
                        request,
                        json!({"finish_reason":"tool_calls","tool_calls":[{"id":"same-id","name":"lookup","args":{"index":i}}]}),
                    );
                    let events = drain();
                    let call = tool_invoke(&events, "lookup");
                    assert_eq!(call["args"]["args"]["index"], i);
                    assert_eq!(call["args"]["allowlist"], json!(["lookup"]));
                    assert_eq!(call["args"]["request_local_tools"], json!(["write_output", "submit_output"]));
                    assert_eq!(call["invocation"]["conversation_id"], request["invocation"]["conversation_id"]);
                    assert_eq!(call["invocation"]["provider"], "mock-provider");
                    assert_eq!(call["invocation"]["model"], "mock-model");
                    call.clone()
                })
                .collect::<Vec<_>>();
            assert_ne!(calls[0]["id"], calls[1]["id"]);
            for (i, call) in calls.iter().enumerate().rev() {
                reply(call, json!(format!("result-{i}")));
                let events = drain();
                let request = tool_invoke(&events, "mock-provider");
                reply(
                    request,
                    json!({"finish_reason":"tool_calls","tool_calls":[{"id":"draft","name":"write_output","arguments":{"new_string":json!({"label":format!("answer-{i}")}).to_string(),"validate":true}}]}),
                );
                let events = drain();
                reply(
                    tool_invoke(&events, "mock-provider"),
                    json!({"finish_reason":"tool_calls","tool_calls":[{"id":"submit","name":"submit_output","args":{}}]}),
                );
            }
            drain();
            let completed = host
                .take_run_complete(run)
                .unwrap()
                .expect("collected worker results");
            assert_eq!(
                completed.result.unwrap()["value"]["content"]["value"],
                json!([
                    {"constructor":"Ok","value":{"label":"answer-0"}},
                    {"constructor":"Ok","value":{"label":"answer-1"}},
                ])
            );
        }

        /// The planner's structured stream is numbered in the Lua work host
        /// and the traversal's collected stream in the runtime; both draw
        /// from the run's one counter, and each run's counter starts at 1.
        #[test]
        fn native_and_embedded_nodes_share_the_run_collection_numbering() {
            use serde_json::json;
            const PROGRAM: &str = r#"import core.map.{}
import core.types.{Result}
import nefor.graph.{}
import nefor.{>>>, AgentConfig, WorkerConfig, WorkflowStart, AgentError, AuthoredModel, DynamicList, Graph, ResolvedModel, ToolApprovalPolicy, Toolset, add_edges, compile_topology, disabled_compaction, edge, edge_case, no_reasoning_effort, source, subgraph, traverse, whole_input, whole_output}
import nefor.actors.{}

type Task {index: Int}
type Answer {label: String}
let probe<T>: fn(String) -> nefor.graph.Node<DynamicList<T>, Unit> = |id| => {
  let input = nefor.graph.port(id, type_tag<DynamicList<T>>(), "probe.In")
  let output = nefor.graph.port(id, type_tag<Unit>(), "probe.Out")
  let actor = nefor.graph.actor(id, "nefor.factory.collection-probe", [], core.map.empty<String, String>(), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
  nefor.graph.node(id, "ordinary", [actor], ([]: List<nefor.graph.StoredRoute>), ([]: List<nefor.graph.Message>), input, output)
}
let pick: fn(Unit) -> AuthoredModel = |_| => AuthoredModel.ResolvedModel(ResolvedModel {model: "mock-model", provider: "mock-provider", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction})
let scope = Toolset {tools: ["lookup"], policy: ToolApprovalPolicy.ReadOnly}
let planner = nefor.actors.agent<_, String, DynamicList<Task>>("planner", pick, WorkerConfig<Unit> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<Unit> {model: nil, system: "Produce the tasks.", toolset: Toolset {tools: [], policy: ToolApprovalPolicy.ReadOnly}}})
let worker = nefor.actors.agent<_, Task, Answer>("worker", pick, WorkerConfig<Unit> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<Unit> {model: nil, system: "Resolve one task.", toolset: scope}})
let traversed = traverse("traversal", worker) >>> probe<Result<AgentError, Answer>>("after")
let fan = subgraph(traversed, [whole_input("items", traversed)], [whole_output("done", traversed)])
let result = nefor.graph.output<Unit>("result")
let before = probe<Task>("before")
let planned = subgraph(before, [whole_input("items", before)], [whole_output("done", before)])
let seed = source("seed", "mock tasks")
let plan = subgraph(planner, [whole_input("prompt", planner)], [whole_output("answer", planner)])
compile_topology((|graph| => add_edges(graph, [
  edge(subgraph(seed, [], [whole_output("out", seed)]), "out", plan, "prompt"),
  edge_case(plan, "answer", "Ok", fan, "items"),
  edge_case(plan, "answer", "Ok", planned, "items"),
  edge(fan, "done", subgraph(result, [whole_input("in", result)], []), "in"),
  edge(planned, "done", subgraph(result, [whole_input("in", result)], []), "in"),
])) : fn(Graph) -> Graph)
"#;
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let data = tempfile::tempdir().unwrap();
            let host = crate::rust_runtime::RustRuntime::load(
                &crate::work_host(),
                &[manifest.join("../../lua")],
                data.path().display().to_string(),
            )
            .unwrap();
            crate::canonical_conversation::install(host.work_lua());
            let artifact = mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                PROGRAM,
                data.path(),
                json!({"factory_contracts": host.registry_contracts().unwrap()}),
                &[
                    crate::mag_checkout::root().join("lib"),
                    manifest.join("../../mag/lib"),
                    manifest.join("../../examples/nefor-agent/mag/lib"),
                ],
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
            )
            .unwrap();
            let graph = crate::artifact_program(&artifact).unwrap();
            for run in ["numbered-first", "numbered-second"] {
                assert!(host.begin_run(run, run, Some("mock-session")).unwrap().ok);
                let started = host
                    .start_program(run, &graph.initial, &graph.operations)
                    .unwrap();
                assert!(started.ok, "{:?}", started.error);
                let drain = || drain_canonical(&host).unwrap();
                let reply = |request: &Map<String, JsonValue>, value: JsonValue| {
                    assert_eq!(
                        host.bus_response(
                            request["id"].as_str().unwrap(),
                            Some(&value),
                            None,
                            None
                        )
                        .unwrap()
                        .as_deref(),
                        Some(run)
                    );
                };
                let planner = drain();
                reply(
                    tool_invoke(&planner, "mock-provider"),
                    json!({"finish_reason":"tool_calls","tool_calls":[{"id":"draft","name":"write_output","arguments":{"new_string":"[{\"index\":1},{\"index\":2}]","validate":true}}]}),
                );
                let work = drain();
                reply(
                    tool_invoke(&work, "mock-provider"),
                    json!({"finish_reason":"tool_calls","tool_calls":[{"id":"submit","name":"submit_output","args":{}}]}),
                );
                let work = drain();
                let workers: Vec<_> = work
                    .iter()
                    .filter(|e| e["kind"] == "tool.invoke" && e["name"] == "mock-provider")
                    .cloned()
                    .collect();
                assert_eq!(workers.len(), 2, "{work:?}");
                for (i, request) in workers.iter().enumerate() {
                    reply(
                        request,
                        json!({"finish_reason":"tool_calls","tool_calls":[{"id":"draft","name":"write_output","arguments":{"new_string":json!({"label":format!("answer-{i}")}).to_string(),"validate":true}}]}),
                    );
                    let events = drain();
                    reply(
                        tool_invoke(&events, "mock-provider"),
                        json!({"finish_reason":"tool_calls","tool_calls":[{"id":"submit","name":"submit_output","args":{}}]}),
                    );
                    drain();
                }
                let seen: String = host
                    .work_lua()
                    .load(
                        "local out = {}
                         for _, entry in ipairs(collection_probe or {}) do
                           out[#out + 1] = entry.probe .. ':' .. tostring(entry.collection_seq)
                         end
                         collection_probe = {}
                         return table.concat(out, ',')",
                    )
                    .eval()
                    .unwrap();
                assert_eq!(
                    seen, "before:1,before:1,before:1,after:2,after:2,after:2",
                    "{run}"
                );
                assert!(host.end_run(run, TeardownReason::Killed).unwrap());
                drain();
            }
        }

        #[test]
        fn fixed_operator_transformations_execute_without_synthetic_entities() {
            let host = shipped_host();
            let cases = [
                (
                    "operator-compose",
                    r#"let operation = nefor.node.`>>>`(nefor.graph.source("source", 7), nefor.graph.identity<Int>("right"))"#,
                    serde_json::json!(7),
                ),
                (
                    "operator-parallel",
                    r#"let operation = nefor.node.`>>>`(nefor.graph.source("source", (7, "x")), nefor.node.`***`(nefor.graph.identity<Int>("left"), nefor.graph.identity<String>("right")))"#,
                    serde_json::json!([7, "x"]),
                ),
                (
                    "operator-then",
                    r#"let operation = nefor.node.`*>`(nefor.graph.source("source", 7), nefor.graph.identity<Unit>("right"))"#,
                    serde_json::Value::Null,
                ),
                (
                    "operator-before",
                    r#"let operation = nefor.node.`<*`(nefor.graph.source("source", 7), nefor.graph.identity<Unit>("right"))"#,
                    serde_json::json!(7),
                ),
                (
                    "operator-choice",
                    r#"let operation = nefor.node.`>>>`(nefor.graph.source("source", core.types.Either<Int, String>.Left(7)), nefor.node.`+++`(nefor.graph.identity<Int>("left"), nefor.graph.identity<String>("right")))"#,
                    serde_json::json!({"constructor":"Left","value":7}),
                ),
                (
                    "operator-fanout",
                    r#"let operation = nefor.node.`>>>`(nefor.graph.source("source", 7), nefor.node.`&&&`(nefor.graph.identity<Int>("left"), nefor.graph.identity<Int>("right")))"#,
                    serde_json::json!([7, 7]),
                ),
                (
                    "operator-empty-sequence",
                    r#"let operation = nefor.node.sequence<Unit, Int>([])"#,
                    serde_json::json!([]),
                ),
                (
                    "operator-sequence",
                    r#"let operation = nefor.node.`>>>`(nefor.graph.source("source", 7), nefor.node.sequence([nefor.graph.identity<Int>("first"), nefor.graph.identity<Int>("second")]))"#,
                    serde_json::json!([7, 7]),
                ),
            ];

            for (name, definition, expected) in cases {
                let source = format!(
                    "import core.types.{{}}\nimport nefor.artifact.{{}}\nimport nefor.graph.{{}}\nimport nefor.node.{{}}\n{definition}\nnefor.artifact.compile_graph(operation)"
                );
                let modification = compile_mag_source(&host, name, &source);
                assert!(modification.get("junctions").is_none(), "{name}");
                let actor_free = name == "operator-empty-sequence";
                assert_eq!(
                    modification["actors"].as_array().unwrap().len(),
                    usize::from(!actor_free),
                    "{name}"
                );
                assert_eq!(
                    modification["nodes"].as_array().unwrap().len(),
                    usize::from(!actor_free),
                    "{name}"
                );
                if !actor_free {
                    assert_eq!(modification["actors"][0]["id"], "source", "{name}");
                    assert_eq!(modification["nodes"].as_array().unwrap().len(), 1, "{name}");
                    assert_eq!(
                        modification["nodes"][0]["path"],
                        serde_json::json!(["source"]),
                        "{name}"
                    );
                }
                assert!(host.begin_run(name, name, None).expect("begin run").ok);
                drain_canonical(&host).expect("drain begin events");
                let started = host
                    .start_program(name, &modification, &[])
                    .unwrap_or_else(|error| panic!("start {name}: {error:?}"));
                assert!(started.ok, "{name} start: {:?}", started.error);
                let failure = host.take_run_failed(name).expect("read failure");
                let completion = host.take_run_complete(name).expect("read completion");
                assert!(completion.is_some(), "{name} did not complete: {failure:?}");
                assert_eq!(
                    completion.unwrap().result.unwrap()["value"],
                    expected,
                    "{name}"
                );
                host.end_run(name, TeardownReason::RunComplete)
                    .expect("end run");
                drain_canonical(&host).expect("drain end events");
            }
        }

        #[test]
        fn shared_source_union_executes_once_and_fans_out_to_distinct_consumers() {
            let host = shipped_host();
            let source = r#"
    import nefor.artifact.{}
    import nefor.graph.{}
    import nefor.node.{}
    let shared = nefor.graph.source("shared", 7)
    let left = nefor.node.compose("left", shared, nefor.graph.identity<Int>("left-value"))
    let right = nefor.node.compose("right", shared, nefor.graph.identity<Int>("right-value"))
    nefor.artifact.compile_graph(nefor.node.fanout("branched", left, right))
    "#;
            let modification = compile_mag_source(&host, "shared-source-union", source);
            assert_eq!(
                modification["actors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|actor| actor["id"] == "shared")
                    .count(),
                1
            );
            assert!(
                host.begin_run("shared-source-union", "shared-source-union", None)
                    .expect("begin shared source run")
                    .ok
            );
            drain_canonical(&host).expect("drain begin events");
            let started = host
                .start_program("shared-source-union", &modification, &[])
                .expect("start shared source program");
            assert!(started.ok, "shared source start: {:?}", started.error);
            let completion = host
                .take_run_complete("shared-source-union")
                .expect("read shared source completion")
                .expect("shared source completed");
            assert_eq!(
                completion.result.unwrap()["value"],
                serde_json::json!([7, 7])
            );
            host.end_run("shared-source-union", TeardownReason::RunComplete)
                .expect("end shared source run");
        }

        fn assert_selection_error(
            host: &crate::rust_runtime::RustRuntime,
            run: &str,
            message: &str,
        ) {
            let events = drain_canonical(host).unwrap();
            assert!(!events.iter().any(dispatched), "{events:?}");
            let result = host
                .take_run_complete(run)
                .unwrap()
                .unwrap()
                .result
                .unwrap();
            assert_eq!(result["value"]["constructor"], "Error");
            let reason = &result["value"]["value"]["reason"];
            assert_eq!(reason["constructor"], "ProviderError");
            assert_eq!(reason["value"]["message"], message);
        }

        #[test]
        fn launch_selection_requires_an_authored_profile_and_stays_fixed_for_the_run() {
            let host = shipped_host();
            let direct = r#"
    import core.types.{}
    import nefor.actors.{}
    import nefor.artifact.{}
    import nefor.contracts.{}
    import nefor.graph.{}
    type InvestigationInput {prompt: String}
    let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(model)
    let resolved = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "authored-provider", model: "authored-model", reasoning_effort: nefor.actors.reasoning_effort("authored-effort")}
    let start = nefor.graph.source("task", InvestigationInput {prompt: "answer"})
    let worker = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, nefor.contracts.TextAnswer>("worker", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved, system: "", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}})
    let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("result")
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, worker), nefor.graph.edge(worker, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
    "#;
            let structured = direct
                .replace(
                    "import nefor.actors.{}",
                    "import nefor.actors.{}\n    type Answer {answer: String}",
                )
                .replace(
                    "nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, nefor.contracts.TextAnswer>",
                    "nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, Answer>",
                )
                .replace(
                    "nefor.actors.agent<Model, InvestigationInput, nefor.contracts.TextAnswer>",
                    "nefor.actors.agent<Model, InvestigationInput, Answer>",
                )
                .replace(
                    "nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>",
                    "nefor.graph.output<core.types.Result<nefor.contracts.AgentError, Answer>>",
                );
            let opted_in = direct.replace(
                "nefor.actors.AuthoredModel.ResolvedModel(model)",
                "nefor.actors.AuthoredModel.ModelProfile(nefor.actors.model_profile(\"current\"))",
            );
            let launch_snapshot = |provider: &str, model: &str, effort: &str| {
                let selected = ExecutionResolvedModel {
                    compaction_policy: serde_json::json!({"kind":"Disabled"}),
                    provider: provider.to_owned(),
                    model: model.to_owned(),
                    reasoning_effort: Some(effort.to_owned()),
                    provider_options: Some(serde_json::Map::from_iter([(
                        "service_tier".to_owned(),
                        serde_json::json!("fast"),
                    )])),
                };
                ExecutionModelSnapshot {
                    compaction_policy: selected.compaction_policy.clone(),
                    provider: provider.to_owned(),
                    model: model.to_owned(),
                    reasoning_effort: Some(effort.to_owned()),
                    provider_options: selected.provider_options.clone(),
                    profiles: BTreeMap::from([("current".to_owned(), selected)]),
                }
            };
            let launch = |run_id: &str, source: &str, snapshot: &ExecutionModelSnapshot| {
                let modification = compile_mag_source(&host, run_id, source);
                let begun = host
                    .begin_run_with_metadata(crate::kernel::RunMetadata {
                        run_id,
                        run_name: run_id,
                        session_id: Some("session"),
                        principal: Some("subagent"),
                        conversation_id: Some("conversation"),
                        model_snapshot: Some(snapshot),
                        parent_run_id: None,
                    })
                    .expect("begin run");
                assert!(begun.ok, "begin failed: {:?}", begun.error);
                drain_canonical(&host).expect("drain begin");
                let outcome = host.start(run_id, &modification).expect("start run");
                assert!(outcome.ok, "start failed: {:?}", outcome.error);
                drain_canonical(&host).expect("drain start")
            };
            let first = launch_snapshot("first-provider", "first-model", "low");
            for (run_id, source) in [("fixed-text", direct), ("fixed-structured", &structured)] {
                let emits = launch(run_id, source, &first);
                let invoke = if run_id == "fixed-text" {
                    let request = stock_request_for(&emits, "authored-provider");
                    assert_eq!(request["provider_options"], serde_json::json!({}));
                    request
                } else {
                    let args = tool_invoke(&emits, "authored-provider")["args"]
                        .as_object()
                        .unwrap();
                    assert!(args.get("provider_options").is_none());
                    args
                };
                assert_eq!(invoke["model"], "authored-model");
                assert_eq!(invoke["reasoning_effort"], "authored-effort");
            }
            let emits = launch("old-worker", &opted_in, &first);
            let invoke = stock_request_for(&emits, "first-provider");
            assert_eq!(invoke["model"], "first-model");
            assert_eq!(invoke["reasoning_effort"], "low");
            assert_eq!(invoke["provider_options"]["service_tier"], "fast");

            let later = launch_snapshot("later-provider", "later-model", "high");
            let emits = launch("new-worker", &opted_in, &later);
            let invoke = stock_request_for(&emits, "later-provider");
            assert_eq!(invoke["model"], "later-model");
            assert_eq!(invoke["reasoning_effort"], "high");

            // Even a newly constructed actor in the older run uses that run's launch selection.
            let patch_source = opted_in
                .replace("\"task\"", "\"patch-task\"")
                .replace("\"worker\"", "\"patch\"")
                .replace("\"result\"", "\"patch-result\"");
            let mut patch = compile_mag_source(&host, "old-worker-patch", &patch_source);
            patch
                .as_object_mut()
                .expect("patch object")
                .remove("result");
            let outcome = host.apply("old-worker", &patch).expect("apply patch");
            assert!(outcome.ok, "patch failed: {:?}", outcome.error);
            let emits = drain_canonical(&host).expect("drain patch invoke");
            let invoke = stock_request_for(&emits, "first-provider");
            assert_eq!(invoke["model"], "first-model");
            assert_eq!(invoke["reasoning_effort"], "low");

            let modification = compile_mag_source(&host, "malformed-effort", direct);
            let mut malformed = modification;
            let llm = malformed["actors"]
                .as_array_mut()
                .expect("actors")
                .iter_mut()
                .find(|actor| actor["id"] == "worker.llm")
                .expect("worker llm");
            llm["params"]["reasoning_effort"] = serde_json::json!({"present": true, "value": ""});
            let begun = host
                .begin_run("malformed-effort", "malformed-effort", Some("session"))
                .expect("begin malformed run");
            assert!(begun.ok);
            drain_canonical(&host).expect("drain malformed begin");
            let outcome = host
                .start("malformed-effort", &malformed)
                .expect("start malformed run");
            assert!(outcome.ok, "initial modification still applies");
            assert_selection_error(
                &host,
                "malformed-effort",
                "invalid reasoning_effort binding",
            );
        }

        #[test]
        fn authored_model_profiles_resolve_from_the_owned_run_snapshot() {
            let host = shipped_host();
            let direct = r#"
    import core.types.{}
    import nefor.actors.{}
    import nefor.artifact.{}
    import nefor.contracts.{}
    import nefor.graph.{}
    type InvestigationInput {prompt: String}
    type Model = Current | Fast
    let fast = Model.Fast
    let resolve_model: fn(Model) -> nefor.actors.AuthoredModel = |model| => match model {
      case Current => nefor.actors.AuthoredModel.ResolvedModel(nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "authored-provider", model: "authored-model", reasoning_effort: nefor.actors.no_reasoning_effort}),
      case Fast => nefor.actors.AuthoredModel.ModelProfile(nefor.actors.model_profile("fast")),
    }
    let start = nefor.graph.source("task", InvestigationInput {prompt: "answer"})
    let worker = nefor.actors.agent<Model, InvestigationInput, nefor.contracts.TextAnswer>("worker", resolve_model, nefor.actors.WorkerConfig<Model> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<Model> {model: fast, system: "", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}})
    let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("result")
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, worker), nefor.graph.edge(worker, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
    "#;
            let structured = direct
                .replace(
                    "import nefor.actors.{}",
                    "import nefor.actors.{}\n    type Answer {answer: String}",
                )
                .replace(
                    "nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, nefor.contracts.TextAnswer>",
                    "nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, Answer>",
                )
                .replace(
                    "nefor.actors.agent<Model, InvestigationInput, nefor.contracts.TextAnswer>",
                    "nefor.actors.agent<Model, InvestigationInput, Answer>",
                )
                .replace(
                    "nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>",
                    "nefor.graph.output<core.types.Result<nefor.contracts.AgentError, Answer>>",
                );
            for (run_id, source, factory) in [
                (
                    "profile-direct",
                    direct.to_owned(),
                    "nefor.factory.model-turn",
                ),
                (
                    "profile-structured",
                    structured,
                    "nefor.factory.structured-prompt",
                ),
            ] {
                let modification = compile_mag_source(&host, run_id, &source);
                assert_eq!(
                    actor_params(&modification, "worker.llm")["model_profile"],
                    serde_json::json!({"present": true, "value": "fast"}),
                    "the compiled actor carries the typed authored selector"
                );
                let mut profiles = BTreeMap::new();
                profiles.insert(
                    "fast".to_owned(),
                    ExecutionResolvedModel {
                        compaction_policy: serde_json::json!({"kind":"Disabled"}),
                        provider: "fast-provider".to_owned(),
                        model: "fast-model".to_owned(),
                        reasoning_effort: Some("low".to_owned()),
                        provider_options: Some(serde_json::Map::from_iter([(
                            "service_tier".to_owned(),
                            serde_json::Value::String("fast".to_owned()),
                        )])),
                    },
                );
                let snapshot = ExecutionModelSnapshot {
                    compaction_policy: serde_json::json!({"kind":"Disabled"}),
                    provider: "current-provider".to_owned(),
                    model: "current-model".to_owned(),
                    reasoning_effort: Some("high".to_owned()),
                    provider_options: None,
                    profiles,
                };
                let begun = host
                    .begin_run_with_metadata(crate::kernel::RunMetadata {
                        run_id,
                        run_name: run_id,
                        session_id: Some("session"),
                        principal: Some("subagent"),
                        conversation_id: Some("conversation"),
                        model_snapshot: Some(&snapshot),
                        parent_run_id: None,
                    })
                    .expect("begin profiled run");
                assert!(begun.ok, "begin failed: {:?}", begun.error);
                drain_canonical(&host).expect("drain begin");
                let outcome = host
                    .start(run_id, &modification)
                    .expect("start profiled run");
                assert!(outcome.ok, "start failed: {:?}", outcome.error);
                let emits = drain_canonical(&host).expect("drain profiled invoke");
                let spawned = emits
                    .iter()
                    .find(|event| {
                        event["kind"] == "mag.actor_spawned" && event["id"] == "worker.llm"
                    })
                    .expect("profiled llm spawn");
                assert_eq!(spawned["factory"], factory);
                let invoke = if run_id == "profile-direct" {
                    stock_request_for(&emits, "fast-provider")
                } else {
                    tool_invoke(&emits, "fast-provider")["args"]
                        .as_object()
                        .unwrap()
                };
                assert_eq!(invoke["model"], "fast-model");
                assert_eq!(invoke["reasoning_effort"], "low");
                assert_eq!(invoke["provider_options"]["service_tier"], "fast");
                assert!(invoke.get("model_profile").is_none());

                if run_id == "profile-direct" {
                    let patch_source = direct
                        .replace("\"task\"", "\"patch-task\"")
                        .replace("\"worker\"", "\"patch\"")
                        .replace("\"result\"", "\"patch-result\"");
                    let mut patch = compile_mag_source(&host, "profile-patch", &patch_source);
                    patch
                        .as_object_mut()
                        .expect("patch object")
                        .remove("result");
                    let outcome = host.apply(run_id, &patch).expect("apply profiled patch");
                    assert!(outcome.ok, "patch failed: {:?}", outcome.error);
                    let patch_emits = drain_canonical(&host).expect("drain profiled patch");
                    let patch_invoke = stock_request_for(&patch_emits, "fast-provider");
                    assert_eq!(patch_invoke["model"], "fast-model");
                }

                host.end_run(run_id, TeardownReason::Killed)
                    .expect("end profiled run");
                drain_canonical(&host).expect("drain profiled end");
            }

            let standard_source =
                direct.replace("model_profile(\"fast\")", "model_profile(\"standard\")");
            let modification =
                compile_mag_source(&host, "profile-clears-options", &standard_source);
            let mut profiles = BTreeMap::new();
            profiles.insert(
                "standard".to_owned(),
                ExecutionResolvedModel {
                    compaction_policy: serde_json::json!({"kind":"Disabled"}),
                    provider: "standard-provider".to_owned(),
                    model: "standard-model".to_owned(),
                    reasoning_effort: Some("medium".to_owned()),
                    provider_options: None,
                },
            );
            let snapshot = ExecutionModelSnapshot {
                compaction_policy: serde_json::json!({"kind":"Disabled"}),
                provider: "current-provider".to_owned(),
                model: "current-model".to_owned(),
                reasoning_effort: Some("high".to_owned()),
                provider_options: Some(serde_json::Map::from_iter([(
                    "service_tier".to_owned(),
                    serde_json::Value::String("fast".to_owned()),
                )])),
                profiles,
            };
            let begun = host
                .begin_run_with_metadata(crate::kernel::RunMetadata {
                    run_id: "profile-clears-options",
                    run_name: "profile-clears-options",
                    session_id: Some("session"),
                    principal: Some("subagent"),
                    conversation_id: Some("conversation"),
                    model_snapshot: Some(&snapshot),
                    parent_run_id: None,
                })
                .expect("begin standard-profile run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(&host).expect("drain begin");
            let outcome = host
                .start("profile-clears-options", &modification)
                .expect("start standard-profile run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            let emits = drain_canonical(&host).expect("drain standard-profile invoke");
            let invoke = stock_request_for(&emits, "standard-provider");
            assert_eq!(invoke["model"], "standard-model");
            assert!(
                invoke["provider_options"] == serde_json::json!({}),
                "profile omission clears root provider options: {invoke:?}"
            );
            host.end_run("profile-clears-options", TeardownReason::Killed)
                .expect("end standard-profile run");
            drain_canonical(&host).expect("drain standard-profile end");

            let modification = compile_mag_source(&host, "missing-profile", direct);
            let snapshot = ExecutionModelSnapshot {
                compaction_policy: serde_json::json!({"kind":"Disabled"}),
                provider: "current-provider".to_owned(),
                model: "current-model".to_owned(),
                reasoning_effort: None,
                provider_options: None,
                profiles: Default::default(),
            };
            let begun = host
                .begin_run_with_metadata(crate::kernel::RunMetadata {
                    run_id: "missing-profile",
                    run_name: "missing-profile",
                    session_id: Some("session"),
                    principal: Some("subagent"),
                    conversation_id: Some("conversation"),
                    model_snapshot: Some(&snapshot),
                    parent_run_id: None,
                })
                .expect("begin missing-profile run");
            assert!(begun.ok);
            drain_canonical(&host).expect("drain missing-profile begin");
            let outcome = host
                .start("missing-profile", &modification)
                .expect("start missing-profile run");
            assert!(outcome.ok, "initial modification still applies");
            assert_selection_error(
                &host,
                "missing-profile",
                r#"model profile "fast" is absent from the run model_snapshot"#,
            );
        }

        #[test]
        fn task_source_preserves_task_type_and_value_at_runtime() {
            let host = shipped_host();
            let source = r#"
    import core.types.{}
    import nefor.actors.{}
    import nefor.artifact.{}
    import nefor.contracts.{}
    import nefor.graph.{}
    type InvestigationInput {prompt: String}
    let start = nefor.graph.source("task-input", InvestigationInput {prompt: "runtime prompt"})
    let result = nefor.graph.output<InvestigationInput>("result")
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
    "#;
            let modification = compile_mag_source(&host, "task-source-runtime", source);
            let begun = host
                .begin_run("task-source-runtime", "task-source-runtime", None)
                .expect("begin Task source run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(&host).expect("drain begin event");
            let outcome = host
                .start("task-source-runtime", &modification)
                .expect("start Task source run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            let completion = host
                .take_run_complete("task-source-runtime")
                .expect("take Task source completion")
                .expect("Task source run completed");
            assert_eq!(
                completion
                    .result
                    .as_ref()
                    .and_then(|result| result.get("value")),
                Some(&serde_json::json!({"prompt": "runtime prompt"}))
            );
            assert_eq!(
                completion
                    .result
                    .as_ref()
                    .and_then(|result| result.pointer("/semantic_type/name"))
                    .and_then(JsonValue::as_str),
                Some("main.InvestigationInput")
            );
        }

        #[test]
        fn shared_input_sequence_and_left_sequencing_retain_runtime_values() {
            for (run_id, source, expected) in [
                (
                    "shared-input-sequence",
                    r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.node.{}
let start = nefor.graph.source("shared", "shared value")
let left = nefor.graph.identity<String>("left")
let right = nefor.graph.identity<String>("right")
let operation = nefor.node.`>>>`(start, nefor.node.sequence([left, right]))
nefor.artifact.compile_graph(operation)
"#,
                    serde_json::json!(["shared value", "shared value"]),
                ),
                (
                    "retain-left-sequencing",
                    r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.node.{}
let left = nefor.graph.source("left", "retained")
let right = nefor.graph.source("right", "discarded")
let operation = nefor.node.`<*`(left, right)
nefor.artifact.compile_graph(operation)
"#,
                    serde_json::json!("retained"),
                ),
            ] {
                let host = shipped_host();
                let modification = compile_mag_source(&host, run_id, source);
                let begun = host.begin_run(run_id, run_id, None).expect("begin run");
                assert!(begun.ok, "begin failed: {:?}", begun.error);
                drain_canonical(&host).expect("drain begin event");
                let outcome = host.start(run_id, &modification).expect("start run");
                assert!(outcome.ok, "start failed: {:?}", outcome.error);
                let completion = host
                    .take_run_complete(run_id)
                    .expect("read completion")
                    .expect("composition completed");
                assert_eq!(
                    completion.result.as_ref().map(|result| &result["value"]),
                    Some(&expected)
                );
            }
        }

        #[test]
        fn result_mapping_preserves_the_unmapped_runtime_branch() {
            for (run_id, operation, expected) in [
                (
                    "result-map-error-branch",
                    "let start = nefor.graph.source(\"start\", core.types.Result<String, Int>.Error(\"failed\"))\nlet mapper = nefor.graph.identity<Int>(\"mapper\")\nlet operation = nefor.result.map(start, mapper)",
                    serde_json::json!({"constructor": "Error", "value": "failed"}),
                ),
                (
                    "result-map-error-ok-branch",
                    "let start = nefor.graph.source(\"start\", core.types.Result<String, Int>.Ok(7))\nlet mapper = nefor.graph.identity<String>(\"mapper\")\nlet operation = nefor.result.map_error(start, mapper)",
                    serde_json::json!({"constructor": "Ok", "value": 7}),
                ),
            ] {
                let host = shipped_host();
                let source = format!(
                    "import core.types.{{}}\nimport nefor.artifact.{{}}\nimport nefor.graph.{{}}\nimport nefor.result.{{}}\n{operation}\nnefor.artifact.compile_graph(operation)"
                );
                let modification = compile_mag_source(&host, run_id, &source);
                let begun = host.begin_run(run_id, run_id, None).expect("begin run");
                assert!(begun.ok, "begin failed: {:?}", begun.error);
                drain_canonical(&host).expect("drain begin event");
                let outcome = host.start(run_id, &modification).expect("start run");
                assert!(outcome.ok, "start failed: {:?}", outcome.error);
                let completion = host
                    .take_run_complete(run_id)
                    .expect("read completion")
                    .expect("result composition completed");
                assert_eq!(completion.result.as_ref().map(|result| &result["value"]), Some(&expected));
            }
        }

        fn unit_root_program(definitions: &str) -> String {
            format!(
                r#"import nefor.artifact.{{}}
import nefor.graph.{{}}
import nefor.node.{{}}
import nefor.shell.{{}}
import nefor.contracts.{{}}
type MessageContent {{content: String}}
let params = nefor.shell.ShellScriptParams {{script: "printf root-ok", cwd: ".", timeout: nefor.contracts.Timeout.Unlimited}}
{definitions}
let result = nefor.graph.output_for("result", operation)
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(operation, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)"#
            )
        }

        // Execute only the harmless command a shell step asks for; its typed
        // result then re-enters the real kernel routing path.
        fn execute_unit_root_command(
            host: &crate::rust_runtime::RustRuntime,
            invoke: &Map<String, JsonValue>,
        ) {
            let args = &invoke["params"];
            let output = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(args["script"].as_str().unwrap())
                .current_dir(args["cwd"].as_str().unwrap())
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(output.status.success());
            let result = serde_json::json!({
                "stdout": String::from_utf8(output.stdout).unwrap(),
                "stderr": String::from_utf8(output.stderr).unwrap(),
                "termination": {"kind": "code", "code": output.status.code().unwrap()}
            });
            assert!(finish_shell(host, invoke, &result).is_some());
        }

        #[test]
        fn nefor_mag_single_command_guide_executes_without_agent() {
            let host = shipped_host();
            let guide =
                include_str!("../../../mag/book/02. nefor/00. Nefor MAG in Five Minutes.md");
            let source = guide
                .split_once("\n```mag\n")
                .and_then(|(_, rest)| rest.split_once("\n```\n").map(|(source, _)| source))
                .expect("Nefor MAG in Five Minutes opens with a standalone single-command program");
            let run_id = "guide-single-command";
            let modification = compile_mag_source(&host, run_id, source);
            assert!(host.begin_run(run_id, run_id, None).unwrap().ok);
            drain_canonical(&host).unwrap();
            let started = host.start(run_id, &modification).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let emits = drain_canonical(&host).unwrap();
            assert_eq!(
                emits.iter().filter(|event| event["kind"] == SHELL).count(),
                1,
                "the documented graph dispatches one shell command"
            );
            assert!(!emits.iter().any(dispatched));
            assert!(host.take_run_complete(run_id).unwrap().is_none());
            execute_unit_root_command(&host, shell_step(&emits, None));
            let completion = host
                .take_run_complete(run_id)
                .unwrap()
                .expect("shell output completes the documented graph");
            let result = completion.result.unwrap();
            assert_eq!(result["value"]["stdout"], "hello\n");
            assert_eq!(result["value"]["stderr"], "");
            assert!(
                !host
                    .drain_emits()
                    .unwrap()
                    .iter()
                    .any(|event| event["kind"] == "tool.invoke" || event["kind"] == SHELL),
                "command completion needs no agent or further tool invocation"
            );
        }

        #[test]
        fn unit_accepting_roots_execute_once_and_dependencies_do_not_start_early() {
            for (name, definitions, dependent) in [
                (
                    "unit-runtime-run",
                    "let operation = nefor.shell.script(\"command\", params)",
                    false,
                ),
                (
                    "unit-runtime-script",
                    "let operation = nefor.shell.script(\"command\", params)",
                    false,
                ),
                (
                    "unit-runtime-dependent",
                    r#"
let operation = nefor.node.then("ordered", nefor.shell.script("dependency", params), nefor.shell.script("command", params))"#,
                    true,
                ),
            ] {
                let host = shipped_host();
                let modification = compile_mag_source(&host, name, &unit_root_program(definitions));
                assert!(host.begin_run(name, name, None).unwrap().ok);
                drain_canonical(&host).unwrap();
                let started = host.start(name, &modification).unwrap();
                assert!(started.ok, "{:?}", started.error);
                let emits = drain_canonical(&host).unwrap();
                let invocations: Vec<_> = emits
                    .iter()
                    .filter(|event| event["kind"] == SHELL)
                    .collect();
                assert_eq!(invocations.len(), 1, "only the root starts");
                assert!(!emits.iter().any(dispatched));
                let invoke = shell_step(&emits, None);
                assert_eq!(
                    invoke["node_id"],
                    if dependent { "dependency" } else { "command" }
                );
                assert!(host.take_run_complete(name).unwrap().is_none());
                execute_unit_root_command(&host, invoke);
                let emits = drain_canonical(&host).unwrap();
                if dependent {
                    assert!(host.take_run_complete(name).unwrap().is_none());
                    assert_eq!(
                        emits.iter().filter(|event| event["kind"] == SHELL).count(),
                        1
                    );
                    let invoke = shell_step(&emits, None);
                    assert_eq!(invoke["node_id"], "command");
                    execute_unit_root_command(&host, invoke);
                } else {
                    assert!(!emits.iter().any(|event| event["kind"] == SHELL));
                }
                let completion = host
                    .take_run_complete(name)
                    .unwrap()
                    .expect("completed command");
                assert_eq!(completion.result.unwrap()["value"]["stdout"], "root-ok");
                assert!(
                    !host
                        .drain_emits()
                        .unwrap()
                        .iter()
                        .any(|event| event["kind"] == SHELL),
                    "no duplicate execution after completion"
                );
            }
        }

        fn start_shell_expression(
            host: &crate::rust_runtime::RustRuntime,
            run_id: &str,
            expression: &str,
        ) -> Vec<Map<String, JsonValue>> {
            let modification = compile_mag_eval_expression(host, run_id, expression);
            let begun = host
                .begin_run(run_id, run_id, None)
                .expect("begin shell run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(host).expect("drain begin event");
            let outcome = host.start(run_id, &modification).expect("start shell run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            drain_canonical(host).expect("drain shell start")
        }

        fn tool_invoke<'a>(
            emits: &'a [Map<String, JsonValue>],
            command: &str,
        ) -> &'a Map<String, JsonValue> {
            emits
                .iter()
                .find(|event| {
                    event.get("kind").and_then(JsonValue::as_str) == Some("tool.invoke")
                        && event.get("name").and_then(JsonValue::as_str) == Some(command)
                })
                .unwrap_or_else(|| panic!("missing tool.invoke for {command}: {emits:#?}"))
        }

        #[test]
        fn loads_a_table_returning_entry() {
            let dir = std::env::temp_dir().join(format!("mag-kernel-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("mkdir");
            let path = write_kernel(&dir, "nefor.log(\"hi\")\nreturn { name = \"k\" }");
            let (_lua, entry) = load_entry(&path, &[], ".".into()).expect("load");
            assert_eq!(entry.get::<String>("name").expect("name"), "k");
            std::fs::remove_dir_all(&dir).ok();
        }

        #[test]
        fn rejects_non_table_entry() {
            let dir = std::env::temp_dir().join(format!("mag-kernel-nt-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("mkdir");
            let path = write_kernel(&dir, "return 42");
            let err = match load_entry(&path, &[], ".".into()) {
                Ok(_) => panic!("expected KernelNotTable error"),
                Err(e) => e,
            };
            assert!(matches!(err, MagError::KernelNotTable { .. }));
            std::fs::remove_dir_all(&dir).ok();
        }

        #[test]
        fn surfaces_missing_entry_file() {
            let err = match load_entry(
                std::path::Path::new("/nonexistent/mag/kernel.lua"),
                &[],
                ".".into(),
            ) {
                Ok(_) => panic!("expected KernelRead error"),
                Err(e) => e,
            };
            assert!(matches!(err, MagError::KernelRead { .. }));
        }

        #[test]
        fn json_and_now_and_fs_bindings_are_installed() {
            let dir = std::env::temp_dir().join(format!("mag-kernel-bind-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("mkdir");
            // An entry that exercises the native surface and returns a table.
            let path = write_kernel(
                &dir,
                r#"
                assert(type(nefor.json) == "table", "json missing")
                assert(nefor.json.decode(nefor.json.encode({a=1})).a == 1, "json roundtrip")
                assert(type(nefor.now_ms) == "function" and nefor.now_ms() > 0, "now_ms")
                assert(type(nefor.fs.data_root) == "function", "fs.data_root")
                return { name = "bindings" }
                "#,
            );
            load_entry(&path, &[], ".".into()).expect("load");
            std::fs::remove_dir_all(&dir).ok();
        }

        fn node_send<'a>(
            emits: &'a [Map<String, JsonValue>],
            kind: &str,
            run: &str,
            node: &str,
        ) -> &'a Map<String, JsonValue> {
            let mut sends = emits.iter().filter(|body| body["kind"] == kind);
            let send = sends
                .next()
                .unwrap_or_else(|| panic!("missing {kind}: {emits:#?}"));
            assert!(sends.next().is_none());
            assert_eq!(send["run_id"], run);
            assert_eq!(send["node_id"], node);
            assert!(!send["firing_id"].as_str().unwrap().is_empty());
            assert!(emits
                .iter()
                .all(|body| body["kind"] != "tool.invoke" && body["kind"] != "action.request"));
            send
        }

        fn correlation(send: &Map<String, JsonValue>) -> Map<String, JsonValue> {
            let mut reply = Map::new();
            reply.insert("kind".into(), serde_json::json!("graph.node.done"));
            for key in ["run_id", "node_id", "firing_id"] {
                reply.insert(key.into(), send[key].clone());
            }
            reply
        }

        fn node_reply(
            send: &Map<String, JsonValue>,
            wire: &str,
            value: JsonValue,
        ) -> Map<String, JsonValue> {
            let mut reply = correlation(send);
            reply.insert(
                "output".into(),
                serde_json::json!({"wire":wire,"value":value}),
            );
            reply
        }

        #[test]
        fn process_exec_rejects_untyped_termination() {
            let host = shipped_host();
            let expression = r#"nefor.process.exec("command", nefor.process.ProcessExecParams {argv: ["printf", "provenance"], cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Unlimited})"#;
            let emits = start_shell_expression(&host, "strict", expression);
            let send = node_send(&emits, "graph.node.process_exec", "strict", "command");
            assert_eq!(
                send["params"]["argv"],
                serde_json::json!(["printf", "provenance"])
            );
            let reply = node_reply(
                send,
                "nefor.process.Result",
                serde_json::json!({
                    "stdout":"provenance", "stderr":"", "termination":{"kind":"code","code":0}
                }),
            );
            assert_eq!(
                host.external_done(&reply).unwrap().as_deref(),
                Some("strict")
            );
            assert!(host.take_run_failed("strict").unwrap().is_some());
            assert!(host.take_run_complete("strict").unwrap().is_none());
        }

        #[test]
        fn retry_gate_duplicate_cannot_answer_the_next_live_firing() {
            use serde_json::json;
            let host = shipped_host();
            let program = compile_mag_source(
                &host,
                "loop",
                r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.retry.{}
let start = nefor.graph.source("start", "task")
let gate = nefor.retry.retry_gate<String>("retry", nefor.retry.RetryGateConfig {max_retries: 1})
let result = nefor.graph.output<String>("result")
let branch: fn(String) -> List<nefor.graph.Transform> = |name| => [nefor.graph.Transform.Unpack(nefor.graph.AdtTransform {
  owner: type_evidence(type_tag<nefor.retry.RetryDecision<String>>()), payload: type_evidence(type_tag<String>()), constructor: name
})]
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [
  nefor.graph.edge(start, gate),
  nefor.graph.edge_with_steps(gate, gate, branch("Continue")),
  nefor.graph.edge_with_steps(gate, result, branch("Exhausted")),
])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
"#,
            );
            assert!(host.begin_run("loop", "loop", None).unwrap().ok);
            let started = host.start("loop", &program).unwrap();
            assert!(started.ok, "{:?}", started.error);
            let sends = host.drain_emits().unwrap();
            let first = node_send(&sends, "graph.node.retry_gate", "loop", "retry.retry-gate");
            assert_eq!(first["input"], "task");
            assert_eq!(first["params"]["max_retries"], 1);
            let again = node_reply(
                first,
                "nefor.retry.Result",
                json!({"constructor":"Continue","value":"task"}),
            );
            assert_eq!(host.external_done(&again).unwrap().as_deref(), Some("loop"));
            let next = host.drain_emits().unwrap();
            let second = node_send(&next, "graph.node.retry_gate", "loop", "retry.retry-gate");
            assert_eq!(second["input"], "task");
            assert_ne!(first["firing_id"], second["firing_id"]);
            assert_eq!(host.external_done(&again).unwrap(), None);
            assert!(host.drain_emits().unwrap().is_empty());
            assert!(host.take_run_complete("loop").unwrap().is_none());
            let done = node_reply(
                second,
                "nefor.retry.Result",
                json!({"constructor":"Exhausted","value":"task"}),
            );
            assert_eq!(host.external_done(&done).unwrap().as_deref(), Some("loop"));
            let completion = host.take_run_complete("loop").unwrap().unwrap();
            assert_eq!(completion.result.unwrap()["value"], "task");
        }

        #[test]
        fn shell_step_carries_authoritative_run_context() {
            let host = shipped_host();
            let run_id = "provenance-run";
            let expression = r#"nefor.shell.script("command", nefor.shell.ShellScriptParams {script: "printf provenance", cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Unlimited})"#;
            let modification = compile_mag_eval_expression(&host, run_id, expression);
            let begun = host
                .begin_run_with_metadata(crate::kernel::RunMetadata {
                    run_id,
                    run_name: "scout",
                    session_id: Some("session-1"),
                    principal: Some("subagent"),
                    conversation_id: Some("conversation-1"),
                    model_snapshot: None,
                    parent_run_id: None,
                })
                .expect("begin provenance run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(&host).expect("drain begin event");
            let outcome = host.start(run_id, &modification).expect("start run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            let emits = drain_canonical(&host).expect("drain start");
            let step = node_send(&emits, SHELL, run_id, "command");
            assert_eq!(step["params"]["script"], "printf provenance");
            let context = step["context"].as_object().expect("run context");
            assert_eq!(context["session_id"], "session-1");
            assert_eq!(context["principal"], "subagent");
            assert_eq!(context["conversation_id"], "conversation-1");
        }

        #[test]
        fn process_and_script_keep_structured_results_and_explicit_timeouts() {
            let host = shipped_host();
            let expression = r#"nefor.shell.script("script", nefor.shell.ShellScriptParams {script: "printf output", cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Milliseconds(30000)})"#;
            let emits = start_shell_expression(&host, "shell-script", expression);
            let step = node_send(&emits, SHELL, "shell-script", "script");
            assert_eq!(step["params"]["cwd"], ".");
            assert_eq!(
                step["params"]["timeout"],
                serde_json::json!({"present": true, "milliseconds": 30000})
            );
            let result = serde_json::json!({
                "stdout": "output", "stderr": "warning",
                "termination": {"kind": "code", "code": 9}
            });
            assert_eq!(
                finish_shell(&host, step, &result).as_deref(),
                Some("shell-script")
            );
            let completion = host
                .take_run_complete("shell-script")
                .expect("completion")
                .expect("nonzero process result completes normally");
            let value = completion.result.expect("typed result");
            assert_eq!(value["value"]["stdout"], "output");
            assert_eq!(value["value"]["stderr"], "warning");
            assert_eq!(
                value["value"]["termination"]["constructor"],
                "ProcessExited"
            );
            assert_eq!(value["value"]["termination"]["value"]["code"], 9);

            let expression = r#"nefor.process.exec("signaled", nefor.process.ProcessExecParams {argv: ["sleep", "5"], cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Unlimited})"#;
            let emits = start_shell_expression(&host, "process-signaled", expression);
            let send = node_send(
                &emits,
                "graph.node.process_exec",
                "process-signaled",
                "signaled",
            );
            assert_eq!(send["params"]["argv"], serde_json::json!(["sleep", "5"]));
            assert_eq!(send["params"]["cwd"], ".");
            assert_eq!(
                send["params"]["timeout"],
                serde_json::json!({"present":false,"milliseconds":0})
            );
            assert!(send["params"].get("exited_type").is_none());
            assert!(send["params"].get("signaled_type").is_none());
            let reply = node_reply(
                send,
                "nefor.process.Result",
                serde_json::json!({
                    "stdout": "partial", "stderr": "terminated",
                    "termination": {"constructor": "ProcessSignaled", "value": {"signal": 15}}
                }),
            );
            assert_eq!(
                host.external_done(&reply).unwrap().as_deref(),
                Some("process-signaled")
            );
            let completion = host
                .take_run_complete("process-signaled")
                .expect("completion")
                .expect("signal termination completes normally");
            let value = completion.result.expect("typed result");
            let signaled = &value["value"]["termination"];
            assert_eq!(signaled["constructor"], "ProcessSignaled");
            assert_eq!(signaled["value"]["signal"], 15);
        }

        #[test]
        fn malformed_and_nonpositive_process_params_fail_before_invocation() {
            let host = shipped_host();
            for milliseconds in [0, -1] {
                let source = format!(
                    r#"import nefor.artifact.{{}}
import nefor.contracts.{{}}
import nefor.process.{{}}
let operation = nefor.process.exec("invalid", nefor.process.ProcessExecParams {{argv: ["true"], cwd: ".", timeout: nefor.contracts.Timeout.Milliseconds({milliseconds})}})
nefor.artifact.compile_graph(operation)"#
                );
                let error = compile_mag_source_error(&host, &source);
                assert!(
                    error.contains("Timeout must be strictly positive"),
                    "{error}"
                );
            }

            let run_id = "process-empty";
            let expression = r#"nefor.process.exec("invalid", nefor.process.ProcessExecParams {argv: ([]: List<String>), cwd: ".", timeout: nefor.contracts.Timeout.Unlimited})"#;
            let emits = start_shell_expression(&host, run_id, expression);
            assert!(emits.iter().all(|event| {
                event.get("kind").and_then(JsonValue::as_str) != Some("tool.invoke")
            }));
            let send = node_send(&emits, "graph.node.process_exec", run_id, "invalid");
            assert_eq!(send["params"]["argv"], serde_json::json!([]));
            let mut reply = correlation(send);
            reply.insert(
                "error".into(),
                serde_json::json!("requires a non-empty argv"),
            );
            assert_eq!(host.external_done(&reply).unwrap().as_deref(), Some(run_id));
            assert!(host
                .take_run_failed(run_id)
                .expect("invalid run failure")
                .is_some());
        }

        #[test]
        fn ordinary_source_node_output_graph_executes_to_its_typed_result() {
            let host = shipped_host();
            let modification = compile_mag_source(
                &host,
                "ordinary-source-node-output",
                r#"
    import core.map.{}
    import nefor.artifact.{}
    import nefor.contracts.{}
    import nefor.graph.{}
    type MessageContent {content: String}

    let start = nefor.graph.source("start", MessageContent {content: "ordinary"})
    let input = nefor.graph.port("echo", type_tag<MessageContent>(), "stub.In")
    let output = nefor.graph.port("echo", type_tag<MessageContent>(), "stub.Out")
    let actor = nefor.graph.actor("echo", "nefor.factory.stub", [], core.map.empty<String, String>(), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
    let echo = nefor.graph.node("echo", "ordinary", [actor], ([]: List<nefor.graph.StoredRoute>), ([]: List<nefor.graph.Message>), input, output)
    let result = nefor.graph.output_for("result", echo)
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, echo), nefor.graph.edge(echo, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
                "#,
            );

            let begun = host
                .begin_run(
                    "ordinary-source-node-output",
                    "ordinary-source-node-output",
                    None,
                )
                .expect("begin ordinary run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(&host).expect("drain begin event");
            let outcome = host
                .start("ordinary-source-node-output", &modification)
                .expect("start ordinary run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            let completion = host
                .take_run_complete("ordinary-source-node-output")
                .expect("read completion")
                .expect("ordinary graph completes");
            let result = completion.result.expect("typed output result");
            assert_eq!(result["kind"], "out");
            assert_eq!(result["value"]["content"], "ordinary");
            assert!(host
                .take_run_failed("ordinary-source-node-output")
                .expect("read failure")
                .is_none());
        }

        #[test]
        fn factory_output_with_correct_type_id_but_malformed_value_fails_the_run() {
            let host = shipped_host();
            let modification = compile_mag_source(
                &host,
                "malformed-typed-output",
                r#"
    import core.map.{}
    import nefor.artifact.{}
    import nefor.contracts.{}
    import nefor.graph.{}
    type MessageContent {content: String}

    let start = nefor.graph.source("start", MessageContent {content: "valid"})
    let input = nefor.graph.port("broken", type_tag<MessageContent>(), "stub.In")
    let output = nefor.graph.port("broken", type_tag<MessageContent>(), "stub.Out")
    let actor = nefor.graph.actor("broken", "nefor.factory.stub", [], core.map.insert(core.map.empty<String, String>(), "value", "not-a-Text-record"), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
    let broken = nefor.graph.node("broken", "ordinary", [actor], ([]: List<nefor.graph.StoredRoute>), ([]: List<nefor.graph.Message>), input, output)
    let result = nefor.graph.output_for("result", broken)
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, broken), nefor.graph.edge(broken, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
                "#,
            );
            let run_id = "malformed-typed-output";
            assert!(host.begin_run(run_id, run_id, None).expect("begin").ok);
            drain_canonical(&host).expect("drain begin event");
            let outcome = host.start(run_id, &modification).expect("start");
            assert!(outcome.ok, "modification remains structurally valid");
            let failure = host
                .take_run_failed(run_id)
                .expect("read failure")
                .expect("malformed factory value fails");
            assert!(failure.contains("malformed semantic value"), "{failure}");
            assert!(
                failure.contains("expected main.MessageContent"),
                "{failure}"
            );
            assert!(host
                .take_run_complete(run_id)
                .expect("read completion")
                .is_none());
        }

        #[test]
        fn whole_product_reaches_output_through_ordinary_firing() {
            let host = shipped_host();
            let modification = compile_mag_source(
                &host,
                "whole-product-output",
                r#"
    import nefor.artifact.{}
    import nefor.contracts.{}
    import nefor.graph.{}
    type MessageContent {content: String}

    let start = nefor.graph.source("start", (MessageContent {content: "left"}, MessageContent {content: "right"}))
    let result = nefor.graph.output<(MessageContent, MessageContent)>("result")
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
                "#,
            );

            let begun = host
                .begin_run("whole-product-output", "whole-product-output", None)
                .expect("begin product run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(&host).expect("drain begin event");
            let outcome = host
                .start("whole-product-output", &modification)
                .expect("start product run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            let completion = host
                .take_run_complete("whole-product-output")
                .expect("read completion")
                .expect("whole product graph completes");
            let result = completion.result.expect("typed product result");
            assert_eq!(result["kind"], "out");
            assert_eq!(result["value"][0]["content"], "left");
            assert_eq!(result["value"][1]["content"], "right");
            assert!(result["semantic_type_id"].as_str().is_some());
            assert_eq!(result["constructor_id"], result["semantic_type_id"]);
        }

        #[test]
        fn adt_arrival_routes_only_to_its_explicit_branch_and_keeps_constructor_id() {
            let host = shipped_host();
            let modification = compile_mag_source(
                &host,
                "direct-sum-routing",
                r#"
    import core.map.{}
    import core.types.{}
    import nefor.artifact.{}
    import nefor.graph.{}
    import nefor.node.{}

    type Left {value: String}
    type Right {value: Int}

    let branch<T>: fn(String, TypeTag<T>) -> nefor.graph.Node<T, T> = |id, `type`| => {
      let input = nefor.graph.port(id, `type`, "stub.In")
      let output = nefor.graph.port(id, `type`, "stub.Out")
      let actor = nefor.graph.actor(id, "nefor.factory.stub", [], core.map.empty<String, String>(), nefor.graph.store_port(input), [nefor.graph.store_port(output)])
      nefor.graph.node(id, "ordinary", [actor], ([]: List<nefor.graph.StoredRoute>), ([]: List<nefor.graph.Message>), input, output)
    }

    let start = nefor.graph.source("start", core.types.Either<Left, Right>.Left(Left {value: "chosen"}))
    let left = branch("left", type_tag<Left>())
    let right = branch("right", type_tag<Right>())
    let selected = nefor.node.choose("selected", left, right)
    let result = nefor.graph.output<core.types.Either<Left, Right>>("result")
    nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, selected), nefor.graph.edge(selected, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
                "#,
            );
            let begun = host
                .begin_run("direct-sum-routing", "direct-sum-routing", None)
                .expect("begin direct sum run");
            assert!(begun.ok, "begin failed: {:?}", begun.error);
            drain_canonical(&host).expect("drain begin event");
            let outcome = host
                .start("direct-sum-routing", &modification)
                .expect("start direct sum run");
            assert!(outcome.ok, "start failed: {:?}", outcome.error);
            let emits = drain_canonical(&host).expect("drain direct sum events");
            assert!(
                emits.iter().any(|event| {
                    event.get("kind").and_then(JsonValue::as_str) == Some("mag.actor_ready")
                        && event.get("id").and_then(JsonValue::as_str) == Some("left")
                }),
                "{emits:?}"
            );
            assert!(!emits.iter().any(|event| {
                event.get("kind").and_then(JsonValue::as_str) == Some("mag.actor_ready")
                    && event.get("id").and_then(JsonValue::as_str) == Some("right")
            }));
            let completion = host
                .take_run_complete("direct-sum-routing")
                .expect("read completion");
            assert!(
                completion.is_some(),
                "sum graph did not complete: {emits:?}"
            );
            let completion = completion.expect("checked above");
            let result = completion.result.expect("typed ADT result");
            assert_eq!(result["value"]["constructor"], "Left");
            assert_eq!(result["value"]["value"]["value"], "chosen");
            let owner = mag::json::concrete_type_from_json(&result["semantic_type"]).unwrap();
            assert_eq!(
                result["constructor_id"],
                owner.constructor_id("Left").unwrap().as_str()
            );
            assert!(result["constructor_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("sha256:")));
        }

        #[test]
        fn result_bind_routes_ok_and_reconstructs_error_without_erasure() {
            let host = shipped_host();
            for (run_id, constructor, payload, expected) in [
                (
                    "result-bind-ok",
                    "Ok",
                    r#""accepted""#,
                    serde_json::json!({
                        "constructor":"Ok", "value":"accepted"
                    }),
                ),
                (
                    "result-bind-error",
                    "Error",
                    r#"Failure {message: "rejected"}"#,
                    serde_json::json!({"constructor":"Error","value":{"message":"rejected"}}),
                ),
            ] {
                let source = format!(
                    r#"
import core.types.{{}}
import nefor.artifact.{{}}
import nefor.graph.{{}}
import nefor.node.{{}}
import nefor.result.{{}}
type Failure {{message: String}}
let start = nefor.graph.source("start", core.types.Result<Failure, String>.{constructor}({payload}))
let continuation = nefor.result.lift<String, Failure, String>("continued", nefor.graph.identity<String>("right"))
let bound = nefor.result.`>=>`(start, continuation)
let result = nefor.graph.output_for("result", bound)
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(bound, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
"#
                );
                let modification = compile_mag_source(&host, run_id, &source);
                assert!(host.begin_run(run_id, run_id, None).expect("begin").ok);
                drain_canonical(&host).expect("drain begin");
                let outcome = host.start(run_id, &modification).expect("start");
                assert!(outcome.ok, "{run_id}: {:?}", outcome.error);
                drain_canonical(&host).expect("drain");
                let completion = host
                    .take_run_complete(run_id)
                    .expect("take")
                    .expect("complete");
                assert_eq!(completion.result.expect("result")["value"], expected);
                host.end_run(run_id, TeardownReason::RunComplete)
                    .expect("end");
                drain_canonical(&host).expect("drain end");
            }
        }

        #[test]
        fn result_map_error_transforms_error_and_preserves_ok() {
            let host = shipped_host();
            for (run_id, constructor, payload, expected) in [
                (
                    "result-map-error",
                    "Error",
                    r#"Failure {message: "rejected"}"#,
                    serde_json::json!({"constructor":"Error","value":"mapped"}),
                ),
                (
                    "result-map-ok",
                    "Ok",
                    r#""accepted""#,
                    serde_json::json!({"constructor":"Ok","value":"accepted"}),
                ),
            ] {
                let source = format!(
                    r#"
import core.map.{{}}
import core.types.{{}}
import nefor.artifact.{{}}
import nefor.graph.{{}}
import nefor.result.{{}}
type Failure {{message: String}}
let start = nefor.graph.source("start", core.types.Result<Failure, String>.{constructor}({payload}))
let mapper_input = nefor.graph.port("map-error", type_tag<Failure>(), "stub.In")
let mapper_output = nefor.graph.port("map-error", type_tag<String>(), "stub.Out")
let mapper_actor = nefor.graph.actor("map-error", "nefor.factory.stub", [], core.map.insert(core.map.empty<String, String>(), "value", "mapped"), nefor.graph.store_port(mapper_input), [nefor.graph.store_port(mapper_output)])
let mapper = nefor.graph.node("map-error", "ordinary", [mapper_actor], ([]: List<nefor.graph.StoredRoute>), ([]: List<nefor.graph.Message>), mapper_input, mapper_output)
let mapped = nefor.result.map_error(start, mapper)
let result = nefor.graph.output_for("result", mapped)
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(mapped, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
"#
                );
                let modification = compile_mag_source(&host, run_id, &source);
                assert!(host.begin_run(run_id, run_id, None).expect("begin").ok);
                drain_canonical(&host).expect("drain begin");
                let outcome = host.start(run_id, &modification).expect("start");
                assert!(outcome.ok, "{run_id}: {:?}", outcome.error);
                let emits = drain_canonical(&host).expect("drain");
                let completion = host
                    .take_run_complete(run_id)
                    .expect("take")
                    .unwrap_or_else(|| panic!("{run_id} did not complete: {emits:?}"));
                assert_eq!(completion.result.expect("result")["value"], expected);
                let mapper_ran = emits
                    .iter()
                    .any(|event| event["kind"] == "mag.actor_ready" && event["id"] == "map-error");
                assert_eq!(mapper_ran, constructor == "Error");
                host.end_run(run_id, TeardownReason::RunComplete)
                    .expect("end");
                drain_canonical(&host).expect("drain end");
            }
        }

        #[test]
        fn nonpositive_timeout_is_rejected_during_compilation() {
            let host = shipped_host();
            let source = r#"import nefor.artifact.{}
import nefor.contracts.{}
import nefor.process.{}
let operation = nefor.process.exec("broken", nefor.process.ProcessExecParams {argv: ["true"], cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Milliseconds(0)})
nefor.artifact.compile_graph(operation)"#;
            let error = compile_mag_source_error(&host, source);
            assert!(
                error.contains("Timeout must be strictly positive"),
                "{error}"
            );
        }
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
    use std::fs;

    #[tokio::test]
    async fn nested_agent_error_output_loads_with_runtime_validation() {
        let root =
            std::env::temp_dir().join(format!("mag-nested-agent-output-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("workspace");
        fs::write(
            root.join("main.mag"),
            r#"
import core.types.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}
type InvestigationInput {prompt: String}
let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |selected| => nefor.actors.AuthoredModel.ResolvedModel(selected)
let configured_model = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "mock-provider", model: "mock-model", reasoning_effort: nefor.actors.reasoning_effort("medium")}
let start = nefor.graph.source("task", InvestigationInput {prompt: "test"})
let worker = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("worker", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: configured_model, system: "Answer.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: ([]: List<String>)}}})
let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>> >("result")
nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, worker), nefor.graph.edge(worker, result)])): fn(nefor.graph.Graph) -> nefor.graph.Graph)
"#,
        )
        .expect("program");
        let module_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
        let config_module_root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent/mag/lib");
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[manifest.join("../../lua")],
            manifest.display().to_string(),
        )
        .expect("kernel");
        let body = serde_json::json!({
            "id": "load-nested-output",
            "source_dir": root,
            "module_roots": [crate::mag_checkout::root().join("lib"), module_root, config_module_root],
            "entry": "main.mag"
        });
        let (out_tx, mut out_rx) = mpsc::channel(CHANNEL_CAP);
        let (_in_tx, in_rx) = mpsc::channel(1);
        let mut compiler = CompilerQueue::default();
        compiler
            .admit(
                &out_tx,
                &in_rx,
                &host,
                LOAD_KIND,
                body.as_object().expect("load body"),
            )
            .await
            .expect("load admission");
        let completion = compiler.running.join_next().await.expect("load task");
        compiler
            .settle(&out_tx, &in_rx, &host, completion)
            .await
            .expect("load reply");

        let body = out_rx.try_recv().expect("load result");
        assert_eq!(body["kind"], LOADED_KIND, "{body:?}");
        let program = artifact_program(&body["artifact"]).expect("loaded program");
        preflight_output_schemas(&program).expect("runtime owns canonical output validation");
        assert!(
            host.drain_emits().expect("kernel emits").is_empty(),
            "loading cannot emit mag.run_started"
        );
        let actors = program.initial["actors"]
            .as_array()
            .expect("decoded actors");
        assert!(actors
            .iter()
            .any(|actor| actor["factory"] == "nefor.factory.structured-prompt"));
        fs::remove_dir_all(root).ok();
    }
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
