//! A conversation the way the Responses API takes it: instructions, and a flat
//! list of items in which a tool call and its result are items of their own.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::responses::request::{MessageContent, ResponseItem};

/// The API refuses a tool call without a result and a result without a call,
/// and either can be left over from an interrupted turn. So a call that is
/// still open when the conversation goes on gets a result here, and a result
/// nobody waits for is dropped.
#[derive(Default)]
pub(crate) struct Conversation {
    instructions: Vec<String>,
    input: Vec<ResponseItem>,
    /// IDs of the calls without a result so far.
    open_calls: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
enum Message {
    System {
        #[serde(default, deserialize_with = "text")]
        content: String,
    },
    User {
        #[serde(default, deserialize_with = "text")]
        content: String,
    },
    Assistant {
        #[serde(default, deserialize_with = "text")]
        content: String,
        #[serde(default, deserialize_with = "list")]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        #[serde(default, deserialize_with = "text")]
        content: String,
        #[serde(default)]
        tool_call_id: String,
    },
}

#[derive(Deserialize)]
struct ToolCall {
    id: String,
    name: String,
    /// An object, or its JSON as text.
    arguments: Value,
}

impl ToolCall {
    /// The API takes them as text.
    fn arguments(&self) -> Result<String, String> {
        let parsed = match &self.arguments {
            Value::String(text) => serde_json::from_str(text).ok(),
            arguments => Some(arguments.clone()),
        };
        parsed
            .filter(Value::is_object)
            .map(|arguments| arguments.to_string())
            .ok_or_else(|| {
                format!(
                    "The arguments recorded for tool call `{}` are not a JSON object",
                    self.id
                )
            })
    }
}

/// Lua cannot tell an empty list from an empty table, and writes `{}`.
fn list<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ToolCall>, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Object(empty) if empty.is_empty() => Ok(Vec::new()),
        calls => serde_json::from_value(calls).map_err(serde::de::Error::custom),
    }
}

/// A tool's result can be any value; the model reads it as JSON.
fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Null => String::new(),
        Value::String(text) => text,
        other => other.to_string(),
    })
}

impl Conversation {
    /// Goes on after a checkpoint, if there is one.
    pub(crate) fn after(checkpoint: Option<&Value>) -> Result<Self, String> {
        let mut conversation = Self::default();
        if let Some(items) = checkpoint {
            let items: Vec<ResponseItem> = serde_json::from_value(items.clone())
                .map_err(|error| format!("invalid checkpoint: {error}"))?;
            // Without it, the model would see only the end of the conversation.
            if items.is_empty() {
                return Err("empty checkpoint".into());
            }
            conversation.push_items(items);
        }
        Ok(conversation)
    }

    fn instruct(&mut self, text: &str) {
        if !text.is_empty() {
            self.instructions.push(text.to_owned());
        }
    }

    /// Items the service returned earlier, exactly as it returned them.
    pub(crate) fn push_items(&mut self, items: Vec<ResponseItem>) {
        for item in items {
            match &item {
                ResponseItem::FunctionCall { call_id, .. } => {
                    self.open_calls.push(call_id.clone());
                }
                ResponseItem::FunctionCallOutput { call_id, .. } if !self.answers(call_id) => {
                    continue;
                }
                _ => {}
            }
            self.input.push(item);
        }
    }

    pub(crate) fn push_message(&mut self, message: &Value) -> Result<(), String> {
        let message = Message::deserialize(message)
            .map_err(|error| format!("a message cannot be read: {error}"))?;
        match message {
            Message::System { content } => {
                self.close_calls();
                self.instruct(&content);
            }
            Message::User { content } => {
                self.close_calls();
                self.say("user", vec![MessageContent::InputText { text: content }]);
            }
            Message::Assistant {
                content,
                tool_calls,
            } => {
                if tool_calls.is_empty() || !content.is_empty() {
                    self.say(
                        "assistant",
                        vec![MessageContent::OutputText { text: content }],
                    );
                }
                for call in tool_calls {
                    let arguments = call.arguments()?;
                    self.open_calls.push(call.id.clone());
                    self.input.push(ResponseItem::FunctionCall {
                        id: None,
                        call_id: call.id,
                        name: call.name,
                        arguments,
                    });
                }
            }
            Message::Tool {
                content,
                tool_call_id,
            } => {
                if self.answers(&tool_call_id) {
                    self.push_result(tool_call_id, content);
                }
            }
        }
        Ok(())
    }

    /// The instructions and the input.
    pub(crate) fn finish(mut self) -> (String, Vec<ResponseItem>) {
        self.close_calls();
        (self.instructions.join("\n\n"), self.input)
    }

    fn say(&mut self, role: &str, content: Vec<MessageContent>) {
        self.input.push(ResponseItem::Message {
            role: role.into(),
            content,
        });
    }

    fn answers(&mut self, call_id: &str) -> bool {
        let open = self.open_calls.iter().position(|open| open == call_id);
        match open {
            Some(open) => {
                self.open_calls.remove(open);
            }
            None => tracing::warn!(%call_id, "dropping a tool result without a call"),
        }
        open.is_some()
    }

    fn close_calls(&mut self) {
        for call_id in std::mem::take(&mut self.open_calls) {
            let output = "Tool call was interrupted before producing output.".into();
            self.input
                .push(ResponseItem::FunctionCallOutput { call_id, output });
        }
    }

    /// A result is text. An image goes into a message of its own after it.
    fn push_result(&mut self, call_id: String, content: String) {
        let Some((file, image_url)) = image(&content) else {
            self.input.push(ResponseItem::FunctionCallOutput {
                call_id,
                output: content,
            });
            return;
        };
        let output = format!("Image result attached in the next input message: {file}.");
        let text = format!(
            "Image returned by tool call {call_id}: {file}. Use this image to answer the user's request."
        );
        self.input
            .push(ResponseItem::FunctionCallOutput { call_id, output });
        self.say(
            "user",
            vec![
                MessageContent::InputText { text },
                MessageContent::InputImage { image_url },
            ],
        );
    }
}

/// The name and the data URL of an image that a tool returned.
fn image(content: &str) -> Option<(String, String)> {
    let value: Value = serde_json::from_str(content).ok()?;
    let media_type = value["media_type"]
        .as_str()
        .filter(|kind| kind.starts_with("image/"))?;
    let data = value["data"].as_str().filter(|data| !data.is_empty())?;
    if value["type"] != "media" {
        return None;
    }
    let file = value["filename"]
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or("image");
    Some((
        format!("{file} ({media_type})"),
        format!("data:{media_type};base64,{data}"),
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(messages: Value) -> (String, Value) {
        let mut conversation = Conversation::default();
        for message in messages.as_array().unwrap() {
            match message.get("items") {
                Some(items) => {
                    conversation.push_items(serde_json::from_value(items.clone()).unwrap());
                }
                None => conversation.push_message(message).unwrap(),
            }
        }
        let (instructions, input) = conversation.finish();
        (instructions, json!(input))
    }

    fn call(id: &str) -> Value {
        json!({ "role": "assistant", "tool_calls": [
            { "id": id, "name": "read", "arguments": {} }] })
    }

    fn result(id: &str, content: Value) -> Value {
        json!({ "role": "tool", "tool_call_id": id, "content": content })
    }

    fn item_call(id: &str) -> Value {
        json!({ "type": "function_call", "call_id": id, "name": "read", "arguments": "{}" })
    }

    fn item_result(id: &str, output: &str) -> Value {
        json!({ "type": "function_call_output", "call_id": id, "output": output })
    }

    fn item_text(role: &str, text: &str) -> Value {
        let kind = if role == "user" {
            "input_text"
        } else {
            "output_text"
        };
        json!({ "type": "message", "role": role, "content": [{ "type": kind, "text": text }] })
    }

    #[test]
    fn system_messages_become_instructions_and_the_rest_items() {
        let mut said = call("c");
        said["content"] = "I'll read it.".into();
        let (instructions, input) = read(json!([
            { "role": "system", "content": "first" },
            { "role": "user", "content": "hi" },
            { "role": "system", "content": "second" },
            said,
            result("c", json!("text")),
            { "role": "assistant", "content": null, "tool_calls": {} },
        ]));
        assert_eq!(instructions, "first\n\nsecond");
        assert_eq!(
            input,
            json!([
                item_text("user", "hi"),
                item_text("assistant", "I'll read it."),
                item_call("c"),
                item_result("c", "text"),
                item_text("assistant", ""),
            ])
        );
    }

    #[test]
    fn every_call_has_one_result_and_every_result_a_call() {
        let interrupted = "Tool call was interrupted before producing output.";
        for (messages, expected) in [
            (json!([result("gone", json!("late"))]), json!([])),
            (
                json!([
                    call("c"),
                    result("c", json!("first")),
                    result("c", json!("second"))
                ]),
                json!([item_call("c"), item_result("c", "first")]),
            ),
            (
                json!([call("c"), { "role": "user", "content": "stop" }, result("c", json!("late"))]),
                json!([
                    item_call("c"),
                    item_result("c", interrupted),
                    item_text("user", "stop")
                ]),
            ),
            (
                json!([call("c")]),
                json!([item_call("c"), item_result("c", interrupted)]),
            ),
            (
                json!([{ "items": [
                    { "type": "reasoning", "encrypted_content": "sealed", "summary": [] },
                    item_call("c"),
                ] }, result("c", json!({ "lines": 2 }))]),
                json!([
                    { "type": "reasoning", "encrypted_content": "sealed", "summary": [] },
                    item_call("c"),
                    item_result("c", r#"{"lines":2}"#),
                ]),
            ),
            (
                json!([{ "items": [item_result("gone", "late")] }]),
                json!([]),
            ),
        ] {
            assert_eq!(read(messages.clone()).1, expected, "{messages}");
        }
    }

    #[test]
    fn an_image_a_tool_returned_follows_its_result_as_an_image() {
        let media = json!({ "type": "media", "media_type": "image/png", "filename": "x.png",
            "data": "abc123" });
        for content in [media.clone(), json!(media.to_string())] {
            let (_, input) = read(json!([call("c"), result("c", content)]));
            let output = "Image result attached in the next input message: x.png (image/png).";
            assert_eq!(input[1], item_result("c", output));
            assert_eq!(input[2]["role"], "user");
            assert_eq!(
                input[2]["content"][1],
                json!({ "type": "input_image", "image_url": "data:image/png;base64,abc123" })
            );
        }
    }

    #[test]
    fn a_message_that_makes_no_sense_is_an_error() {
        for message in [
            json!(42),
            json!({ "content": "x" }),
            json!({ "role": "narrator", "content": "x" }),
            json!({ "role": "assistant", "tool_calls": [{ "id": "c", "garbage": true }] }),
            json!({ "role": "assistant", "tool_calls": [
                { "id": "c", "name": "read", "arguments": "not JSON" }] }),
            json!({ "role": "assistant", "tool_calls": [
                { "id": "c", "name": "read", "arguments": [1] }] }),
        ] {
            assert!(
                Conversation::default().push_message(&message).is_err(),
                "{message}"
            );
        }
    }
}
