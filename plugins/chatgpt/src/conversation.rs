//! A conversation the way the Responses API takes it: instructions, and a flat list of items
//! in which a tool call and its result are items of their own.

use serde_json::{json, Value};

use crate::text;

/// The API refuses a tool call without a result and a result without a call, and either can
/// be left over from an interrupted turn. So a call that is still open when the conversation
/// goes on gets a result here, and a result nobody waits for is dropped.
#[derive(Default)]
pub(crate) struct Conversation {
    instructions: Vec<String>,
    input: Vec<Value>,
    /// IDs of the calls without a result so far.
    open_calls: Vec<String>,
}

/// An item of the service, as it takes it back.
pub(crate) fn kept(mut item: Value) -> Value {
    let fields: &[&str] = match text(&item, "type") {
        "message" => &["type", "role", "content"],
        "function_call" => &["type", "id", "name", "arguments", "call_id"],
        "reasoning" => &["type", "id", "encrypted_content", "summary"],
        "compaction" => &["type", "encrypted_content"],
        "context_compaction" => &["type", "id", "encrypted_content"],
        _ => {
            // The service refuses the ID of a search that it made itself.
            if let Value::Object(fields) = &mut item {
                fields.shift_remove("id");
            }
            return item;
        }
    };
    let mut kept = only(&item, fields);
    if let Some(Value::Array(parts)) = kept.get_mut("content") {
        for part in parts {
            *part = only(part, &["type", "text", "refusal"]);
        }
    }
    kept
}

/// These fields in this order, if they are there.
fn only(object: &Value, fields: &[&str]) -> Value {
    let field = |name: &&str| Some(((*name).to_owned(), object.get(*name)?.clone()));
    let fields: serde_json::Map<_, _> = fields.iter().filter_map(field).collect();
    crate::known(fields.into())
}

impl Conversation {
    /// `returned` finds what this model returned with a message, for the service to read as
    /// it wrote it.
    pub(crate) fn read(
        asked: &Value,
        returned: impl Fn(&Value) -> Option<Vec<Value>>,
    ) -> Result<Self, String> {
        let mut conversation = Self::default();
        if let Some(checkpoint) = asked["checkpoint"].as_array() {
            conversation.push_items(checkpoint.clone());
        }
        for message in asked["messages"].as_array().into_iter().flatten() {
            match returned(message) {
                Some(items) => conversation.push_items(items),
                None => conversation.push(message)?,
            }
        }
        conversation.close_calls();
        Ok(conversation)
    }

    pub(crate) fn into_parts(self) -> (String, Vec<Value>) {
        (self.instructions.join("\n\n"), self.input)
    }

    fn push_items(&mut self, items: Vec<Value>) {
        for item in items {
            if item["type"] == "function_call" {
                self.open_calls
                    .push(item["call_id"].as_str().unwrap_or_default().to_owned());
            }
            self.input.push(kept(item));
        }
    }

    fn push(&mut self, message: &Value) -> Result<(), String> {
        // The result of a tool can be any value. The model reads it as JSON.
        let content = match &message["content"] {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        match text(message, "role") {
            "system" => {
                self.close_calls();
                if !content.is_empty() {
                    self.instructions.push(content);
                }
            }
            "user" => {
                self.close_calls();
                self.say("user", json!([{"type": "input_text", "text": content}]));
            }
            "assistant" => {
                let calls = message["tool_calls"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice);
                if calls.is_empty() || !content.is_empty() {
                    self.say(
                        "assistant",
                        json!([{"type": "output_text", "text": content}]),
                    );
                }
                for call in calls {
                    let id = call["id"].as_str().unwrap_or_default();
                    self.open_calls.push(id.to_owned());
                    self.input
                        .push(json!({"type": "function_call", "name": call["name"],
                        "arguments": arguments(call)?, "call_id": id}));
                }
            }
            "tool" => {
                let id = message["tool_call_id"].as_str().unwrap_or_default();
                self.push_result(id, content);
            }
            other => return Err(format!("a message has the unknown role `{other}`")),
        }
        Ok(())
    }

    /// The result is text. An image goes into a message of its own after it.
    fn push_result(&mut self, call_id: &str, content: String) {
        let Some(open) = self.open_calls.iter().position(|open| open == call_id) else {
            return tracing::warn!(call_id, "dropping a tool result without a call");
        };
        self.open_calls.remove(open);
        let Some((file, url)) = image(&content) else {
            return self.answer(call_id, &content);
        };
        let output = format!("Image result attached in the next input message: {file}.");
        self.answer(call_id, &output);
        let text = format!("Image returned by tool call {call_id}: {file}. Use this image to answer the user's request.");
        self.say(
            "user",
            json!([{"type": "input_text", "text": text}, {"type": "input_image", "image_url": url}]),
        );
    }

    fn say(&mut self, role: &str, content: Value) {
        self.input
            .push(json!({"type": "message", "role": role, "content": content}));
    }

    fn answer(&mut self, call_id: &str, output: &str) {
        self.input
            .push(json!({"type": "function_call_output", "call_id": call_id, "output": output}));
    }

    fn close_calls(&mut self) {
        for call_id in std::mem::take(&mut self.open_calls) {
            self.answer(
                &call_id,
                "Tool call was interrupted before producing output.",
            );
        }
    }
}

/// The API takes them as text. They are an object, or its JSON.
fn arguments(call: &Value) -> Result<String, String> {
    let arguments = match &call["arguments"] {
        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        arguments => arguments.clone(),
    };
    if arguments.is_object() {
        return Ok(arguments.to_string());
    }
    let id = call["id"].as_str().unwrap_or_default();
    Err(format!(
        "The arguments recorded for tool call `{id}` are not a JSON object"
    ))
}

/// The name and the data URL of an image that a tool returned.
fn image(content: &str) -> Option<(String, String)> {
    let value: Value = serde_json::from_str(content).ok()?;
    let (kind, data) = (text(&value, "media_type"), text(&value, "data"));
    if value["type"] != "media" || !kind.starts_with("image/") || data.is_empty() {
        return None;
    }
    let name = match text(&value, "filename") {
        "" => "image",
        name => name,
    };
    Some((
        format!("{name} ({kind})"),
        format!("data:{kind};base64,{data}"),
    ))
}
