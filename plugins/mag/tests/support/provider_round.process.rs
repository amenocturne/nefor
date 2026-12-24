use crate::example_nodes::ExampleNodes;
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
    kind: &'static str,
    mut root: Option<&'static str>,
    mut observe: impl FnMut(&Map<String, Value>) + Send + 'static,
    mut forward: impl FnMut(&Value) -> bool + Send + 'static,
) -> (DuplexStream, ProcessStream) {
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (input, commands) = tokio::io::duplex(1024 * 1024);
    let (output, mut bus) = tokio::io::duplex(1024 * 1024);
    tokio::spawn(async move {
        let data = tempfile::tempdir().unwrap();
        let nodes = ExampleNodes::new(kind, data.path(), |lua| {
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
                function canonical_stock_install(build, specs, kind)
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
                  end, specs, kind)
                end
            "#,
            )
            .call::<()>(filter)
            .unwrap();
            crate::gate_specs(lua)
        });
        let mut requests = HashMap::new();
        let mut commands = BufReader::new(commands).lines();
        let mut events = BufReader::new(stdout).lines();
        loop {
            let rows = tokio::select! {
                command = commands.next_line() => {
                    let Some(text) = command.unwrap() else { break };
                    let mut input: Value = serde_json::from_str(&text).unwrap();
                    let conversation = input["body"]["request_id"].as_str().and_then(|id| requests.get(id));
                    let mut source = input["from"].as_str().unwrap().to_owned();
                    let body = &mut input["body"];
                    match body["kind"].as_str() {
                        Some("conversation.provider.event.reported") => {
                            assert!(conversation.is_some(), "unknown provider request: {body}");
                            source = body["provider"].as_str().unwrap().to_owned();
                        }
                        Some("conversation.provider.event" | "conversation.provider.invoke.rejected") => {
                            if let Some(conversation) = conversation {
                                body.as_object_mut().unwrap().entry("conversation_id").or_insert_with(|| Value::clone(conversation));
                            }
                            source = "conversation-manager".into();
                        }
                        _ => {}
                    }
                    nodes.step(&source, body.as_object().unwrap())
                }
                event = events.next_line() => {
                    let Some(text) = event.unwrap() else { break };
                    // MAG's first line, `{"ready":true}`, is not a message: pass it on.
                    let body: Map<String, Value> = serde_json::from_str(&text).unwrap();
                    if !body.contains_key("kind") {
                        line(&mut bus, &text).await;
                        continue;
                    }
                    if let Some(id) = root.take() {
                        let seed = json!({"kind":"conversation.fact.append","fact":{
                            "kind":"created","conversation_id":id,"event_id":format!("{id}:fixture-created")}});
                        nodes.step("engine", seed.as_object().unwrap());
                    }
                    let rows = nodes.step("mag", &body);
                    if rows[0]["event"]["body"]["kind"] == "mag.model_turn.pending" {
                        line(&mut bus, &text).await;
                    }
                    rows
                }
            };
            for (i, row) in rows.iter().enumerate() {
                for message in row["to_mag"].as_array().into_iter().flatten() {
                    line(&mut stdin, &message.to_string()).await;
                }
                if let Some(append) = row.get("private_append") {
                    line(&mut bus, &append.to_string()).await;
                    continue;
                }
                let event = &row["event"];
                if event["from"] == "conversation-manager" {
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
                // The test knows what it sent.
                if i > 0 || event["from"] == "mag" {
                    line(&mut bus, &Value::Object(body.clone()).to_string()).await;
                }
            }
        }
    });
    (input, BufReader::new(output))
}

fn check_native(body: &Map<String, Value>, native: &Map<String, Value>) {
    assert_eq!(native["request_id"], body["request_id"]);
    assert!(native["messages"].as_array().is_some_and(|m| !m.is_empty()));
}
