use crate::canonical_conversation_service::CanonicalConversation;
use crate::stock_turn::StockTurn;
use mlua::LuaSerdeExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::process::Child;

pub(crate) type ProcessStream = BufReader<DuplexStream>;

async fn line(writer: &mut (impl AsyncWriteExt + Unpin), text: &str) {
    writer.write_all(text.as_bytes()).await.unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
}

pub(crate) fn attach_with_routing(
    child: &mut Child,
    translator: &'static str,
    mut root: Option<&'static str>,
    mut observe: impl FnMut(&Map<String, Value>) + Send + 'static,
    mut forward: impl FnMut(&Value) -> bool + Send + 'static,
) -> (DuplexStream, ProcessStream) {
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (input, commands) = tokio::io::duplex(1024 * 1024);
    let (output, mut bus) = tokio::io::duplex(1024 * 1024);
    tokio::spawn(async move {
        let mut peer = CanonicalConversation::new(translator);
        let lua = &peer.lua.clone();
        let filter = lua
            .create_function_mut(move |lua, event: mlua::Value| {
                Ok(forward(&lua.from_value(event)?))
            })
            .unwrap();
        // Hold selected manager receipts before the actor sees them, not after step drains.
        lua.load(
            r#"
            local forward = ...
            local install = canonical_stock_install
            function canonical_stock_install(build, specs, translator)
              return install(function(ingress, catalog, name, handle)
                return build(ingress, catalog, name, function(...)
                  local result = handle(...)
                  local events = nefor.json.mark_array({})
                  for _, event in ipairs(result.events) do
                    if forward(event) then events[#events + 1] = event end
                  end
                  result.events = events
                  return result
                end)
              end, specs, translator)
            end
        "#,
        )
        .call::<()>(filter.clone())
        .unwrap();
        let specs = crate::gate_specs(lua);
        let stock = StockTurn::new(&peer, &specs);
        // The config's value nodes answer at once; play them with the
        // example's own actors.
        let value_nodes: mlua::Function = lua
            .load(
                r#"
                local answers
                local receivers = {}
                for i, name in ipairs({ "runtime.mag-options" }) do
                  local node = require(name)
                  receivers[i] = node.new(function(body)
                    answers[#answers + 1] = { from = node.name, body = body }
                  end)
                end
                return function(body)
                  answers = nefor.json.mark_array({})
                  for _, receive in ipairs(receivers) do receive(body) end
                  return answers
                end
            "#,
            )
            .eval()
            .unwrap();
        let mut requests = HashMap::new();
        let mut commands = BufReader::new(commands).lines();
        let mut events = BufReader::new(stdout).lines();
        loop {
            let rows = tokio::select! {
                command = commands.next_line() => {
                    let Some(text) = command.unwrap() else { break };
                    let mut input: Value = serde_json::from_str(&text).unwrap();
                    let body = &mut input["body"];
                    let conversation = body["request_id"].as_str().and_then(|id| requests.get(id));
                    let source = match body["kind"].as_str() {
                        Some("conversation.provider.event.reported") => {
                            assert!(conversation.is_some(), "unknown provider request: {body}");
                            body["provider"].as_str().unwrap()
                        }
                        Some("conversation.provider.event" | "conversation.provider.invoke.rejected") if conversation.is_some() => {
                            body.as_object_mut().unwrap().entry("conversation_id").or_insert_with(|| Value::clone(conversation.unwrap()));
                            "conversation-manager"
                        }
                        Some("tool.result") => {
                            stock.step(&peer, "tool-gate", body.as_object().unwrap());
                            line(&mut stdin, &text).await;
                            continue;
                        }
                        Some("conversation.fact.recorded") => "conversation-manager",
                        _ => {
                            line(&mut stdin, &text).await;
                            continue;
                        }
                    };
                    stock.step(&peer, source, body.as_object().unwrap())
                }
                event = events.next_line() => {
                    let Some(text) = event.unwrap() else { break };
                    // MAG's first line, `{"ready":true}`, is not a message: pass it on.
                    let body: Map<String, Value> = serde_json::from_str(&text).unwrap();
                    if !body.contains_key("kind") {
                        line(&mut bus, &text).await;
                        continue;
                    }
                    let mut route = |event: &Value| filter.call::<bool>(lua.to_value(event).unwrap()).unwrap();
                    if let Some(id) = root.take() {
                        let seed = json!({"kind":"conversation.fact.append","fact":{
                            "kind":"created","conversation_id":id,"event_id":format!("{id}:fixture-created")}});
                        peer.service(seed.as_object().unwrap(), &mut stdin, &mut route).await;
                    }
                    if body.get("invocation").and_then(|v| v.get("tool_slot")).is_some() {
                        stock.step(&peer, "mag", &body);
                    }
                    if body["kind"] == "graph.node.cancel" {
                        assert!(crate::canonical_conversation::nudges(lua, &body).is_none());
                    }
                    let answers: Vec<Value> = lua
                        .from_value(value_nodes.call(lua.to_value(&body).unwrap()).unwrap())
                        .unwrap();
                    if !answers.is_empty() {
                        line(&mut bus, &text).await;
                        for answer in answers {
                            line(&mut stdin, &answer.to_string()).await;
                        }
                        continue;
                    }
                    if matches!(body["kind"].as_str(), Some("mag.model_turn" | "graph.node.signal" | "graph.node.cancel")) {
                        line(&mut bus, &text).await;
                        stock.step(&peer, "mag", &body)
                    } else {
                        peer.service(&body, &mut stdin, &mut route).await;
                        if body["kind"] == "conversation.provider.invoke.request" {
                            let native = peer.native_request.take().unwrap();
                            check_native(&body, &native);
                            observe(&native);
                        }
                        line(&mut bus, &text).await;
                        continue;
                    }
                }
            };
            for row in rows {
                if let Some(done) = row.get("done") {
                    let input = json!({"from": done["from"], "body": done["body"]});
                    line(&mut stdin, &input.to_string()).await;
                }
                if let Some(append) = row.get("private_append") {
                    line(&mut bus, &append.to_string()).await;
                }
                let event = &row["event"];
                if event["from"] == "mag" || event["from"] == "conversation-manager" {
                    continue;
                }
                let body = event["body"].as_object().unwrap();
                if body["kind"] == "conversation.provider.invoke.request" {
                    let delivered = row["delivered"].as_array().unwrap();
                    assert_eq!(delivered.len(), 1, "{row}");
                    let native = delivered[0].as_object().unwrap();
                    check_native(body, native);
                    observe(native);
                    let id = body["request_id"].as_str().unwrap().to_owned();
                    assert!(requests
                        .insert(id, body["conversation_id"].clone())
                        .is_none());
                }
                line(&mut bus, &Value::Object(body.clone()).to_string()).await;
            }
        }
    });
    (input, BufReader::new(output))
}

fn check_native(body: &Map<String, Value>, native: &Map<String, Value>) {
    assert_eq!(native["request_id"], body["request_id"]);
    assert!(native["messages"].as_array().is_some_and(|m| !m.is_empty()));
}
