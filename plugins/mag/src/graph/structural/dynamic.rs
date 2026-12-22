//! The DynamicList nodes. A DynamicList travels as a stream of item events
//! and one completion that counts them, all carrying the collection sequence
//! the run numbered the collection with:
//!
//! * `dynamic-publish` opens a stream from a released collection.
//! * `dynamic-each` turns a stream into one indexed value per item, for a
//!   template instance each, and then the count.
//! * `dynamic-index` tags one instance's result with its position, in the
//!   collection the operation spawned the instance for.
//! * `dynamic-output` joins indexed results and the count back into a stream,
//!   in source order, as a new collection.
//! * `dynamic-all` collects a whole stream into one provider input.
//!
//! A node that sees a stream it cannot follow fails the firing, and every
//! later one: the stream is broken from then on.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::super::run::Status;
use super::Input;

const INDEXED: &str = "nefor.dynamic.Indexed";
const COMPLETE: &str = "nefor.dynamic.Complete";
const EVENT: &str = "nefor.dynamic.Event";
const OUTPUT: &str = "nefor.dynamic.Output";
const PROVIDER_INPUT: &str = "generic-provider.ProviderOut";
const FAILED: &str = "mag.Failed";

type Answer = (Status, Vec<Value>);

fn ok(outputs: Vec<Value>) -> Answer {
    (Status::Ok, outputs)
}

fn failed(kind: &str, id: &str, field: &str, detail: Option<&Value>) -> Answer {
    let mut value = Map::new();
    value.insert("kind".into(), json!(kind));
    value.insert("actor".into(), json!(id));
    if let Some(detail) = detail {
        value.insert(field.into(), detail.clone());
    }
    (
        Status::Failed {
            failure: Some(FAILED.to_owned()),
            value: Some(Value::Object(value)),
        },
        Vec::new(),
    )
}

/// A non-negative integral number.
fn whole(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_f64()?;
    (number >= 0.0 && number.fract() == 0.0).then_some(number as u64)
}

fn is_table(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Object(_) | Value::Array(_)))
}

/// A field a falsy value does not count for: absent or `false`.
fn truthy<'v>(value: &'v Value, field: &str) -> Option<&'v Value> {
    value
        .get(field)
        .filter(|value| **value != Value::Bool(false))
}

/// The stream one node is following.
#[derive(Debug)]
struct Stream {
    collection: String,
    sequence: u64,
    next_index: u64,
}

/// The protocol event of a stream message, once it fits the stream: its
/// `dynamic` field and the collection sequence it arrived with.
struct Event<'a> {
    message: &'a Value,
    protocol: &'a Value,
    sequence: u64,
}

/// What `dynamic-each` and `dynamic-all` share: the stream they follow, the
/// last collection they completed, and whether the stream broke.
#[derive(Debug, Default)]
struct Follower {
    active: Option<Stream>,
    cursor: u64,
    stopped: bool,
}

impl Follower {
    /// Follows one stream message, or names how it breaks the stream.
    fn follow<'a>(&mut self, input: Input<'a>) -> Result<Event<'a>, &'static str> {
        let message = input.message.unwrap_or(&Value::Null);
        let protocol = message.get("dynamic");
        let collection = protocol
            .and_then(|p| p.get("collection"))
            .and_then(Value::as_str);
        let (false, true, Some(collection), Some(sequence)) = (
            self.stopped,
            is_table(protocol),
            collection,
            input
                .collection_seq
                .filter(|sequence| *sequence > self.cursor),
        ) else {
            return Err("invalid_protocol");
        };
        let active = self.active.get_or_insert_with(|| Stream {
            collection: collection.to_owned(),
            sequence,
            next_index: 0,
        });
        if active.collection != collection || active.sequence != sequence {
            return Err("collection_changed");
        }
        Ok(Event {
            message,
            protocol: protocol.unwrap_or(&Value::Null),
            sequence,
        })
    }

    /// Whether `protocol` is the stream's next item and carries a value.
    fn next_item(&self, event: &Event<'_>) -> Option<u64> {
        let next = self.active.as_ref()?.next_index;
        (event.protocol.get("index").and_then(Value::as_f64) == Some(next as f64)
            && event.message.get("value").is_some())
        .then_some(next)
    }

    fn counts(&self, event: &Event<'_>) -> bool {
        let next = self.active.as_ref().map_or(0, |active| active.next_index);
        event.protocol.get("count").and_then(Value::as_f64) == Some(next as f64)
    }

    fn complete(&mut self, sequence: u64) {
        self.cursor = sequence;
        self.active = None;
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.active = None;
    }
}

/// Only an accepted collection receives a sequence. An error is a single
/// ordinary result and never starts a stream.
pub(super) fn publish(
    id: &str,
    input: Input<'_>,
    next_collection_seq: &mut dyn FnMut() -> u64,
) -> Answer {
    const RESULT: &str = "nefor.agent.Result";
    let answer = input.message.and_then(|m| m.get("value"));
    let constructor = answer
        .and_then(|v| v.get("constructor"))
        .and_then(Value::as_str);
    if constructor == Some("Error") {
        return ok(vec![json!({"kind": RESULT, "from": id, "value": answer})]);
    }
    let items = answer
        .and_then(|v| v.pointer("/value/collection/items"))
        .and_then(Value::as_array);
    let (Some("Ok"), Some(items)) = (constructor, items) else {
        return failed("invalid_collection_draft", id, "draft", answer);
    };
    let sequence = next_collection_seq();
    let collection = format!("{id}@{sequence}");
    let mut outputs = Vec::with_capacity(items.len() + 1);
    for (index, item) in items.iter().enumerate() {
        outputs.push(json!({
            "kind": RESULT, "from": id, "collection_seq": sequence,
            "value": {"constructor": "Ok", "value": item}, "semantic_value": item,
            "dynamic": {"kind": "item", "collection": collection, "index": index},
        }));
    }
    outputs.push(json!({
        "kind": RESULT, "from": id, "collection_seq": sequence,
        "value": {"constructor": "Ok", "value": null},
        "dynamic": {"kind": "complete", "collection": collection, "count": items.len()},
    }));
    ok(outputs)
}

/// `dynamic-each`.
#[derive(Debug, Default)]
pub(crate) struct Each(Follower);

impl Each {
    pub(super) fn fire(&mut self, id: &str, input: Input<'_>) -> Answer {
        let event = match self.0.follow(input) {
            Ok(event) => event,
            Err(broken) => return self.fail(id, broken, input),
        };
        match event.protocol.get("kind").and_then(Value::as_str) {
            Some("item") => {
                let Some(index) = self.0.next_item(&event) else {
                    return self.fail(id, "noncontiguous_item", input);
                };
                let stream = self.0.active.as_mut().map(|stream| {
                    stream.next_index += 1;
                    stream.collection.clone()
                });
                let value = event.message.get("value").cloned();
                let semantic = event
                    .message
                    .get("semantic_value")
                    .cloned()
                    .or(value.clone());
                ok(vec![json!({
                    "kind": INDEXED, "from": id, "collection_seq": event.sequence,
                    "value": {"collection": stream, "index": index, "value": value},
                    "semantic_value": {"collection": stream, "index": index, "value": semantic},
                })])
            }
            Some("complete") => {
                if !self.0.counts(&event) {
                    return self.fail(id, "wrong_final_count", input);
                }
                self.0.complete(event.sequence);
                ok(vec![json!({
                    "kind": COMPLETE, "from": id, "collection_seq": event.sequence,
                    "value": {"collection": event.protocol.get("collection"),
                        "count": event.protocol.get("count")},
                })])
            }
            _ => self.fail(id, "unknown_event", input),
        }
    }

    fn fail(&mut self, id: &str, broken: &str, input: Input<'_>) -> Answer {
        self.0.stop();
        let protocol = input.message.and_then(|message| message.get("dynamic"));
        failed(&format!("dynamic_each_{broken}"), id, "protocol", protocol)
    }
}

/// `dynamic-all`.
#[derive(Debug)]
pub(crate) struct All {
    stream: Follower,
    values: Vec<Value>,
    item_schema: Value,
}

impl All {
    pub(super) fn open(id: &str, params: &Value) -> Result<Self, String> {
        let item_schema = params
            .get("item_schema")
            .filter(|schema| is_table(Some(schema)));
        match item_schema {
            Some(schema) if is_table(schema.get("root")) => Ok(Self {
                stream: Follower::default(),
                values: Vec::new(),
                item_schema: schema.clone(),
            }),
            _ => Err(format!("dynamic-all '{id}': item_schema is required")),
        }
    }

    pub(super) fn fire(&mut self, id: &str, input: Input<'_>) -> Answer {
        let event = match self.stream.follow(input) {
            Ok(event) => event,
            Err(broken) => return self.fail(id, broken, input),
        };
        if event.protocol.get("kind").and_then(Value::as_str) == Some("item") {
            if self.stream.next_item(&event).is_none() {
                return self.fail(id, "noncontiguous_item", input);
            }
            let value = event
                .message
                .get("semantic_value")
                .or(event.message.get("value"));
            self.values.push(value.cloned().unwrap_or(Value::Null));
            if let Some(stream) = self.stream.active.as_mut() {
                stream.next_index += 1;
            }
            return ok(Vec::new());
        }
        if event.protocol.get("kind").and_then(Value::as_str) != Some("complete")
            || !self.stream.counts(&event)
        {
            return self.fail(id, "invalid_completion", input);
        }
        let version = truthy(&self.item_schema, "version")
            .cloned()
            .unwrap_or(json!(1));
        let content = json!({
            "mag_type": {"version": version,
                "root": {"kind": "list", "item": self.item_schema.get("root")}},
            "value": std::mem::take(&mut self.values),
        });
        self.stream.complete(event.sequence);
        ok(vec![json!({
            "kind": PROVIDER_INPUT, "from": id, "value": {"content": content},
            "messages": [{"role": "user", "content": content}],
        })])
    }

    fn fail(&mut self, id: &str, broken: &str, input: Input<'_>) -> Answer {
        self.stream.stop();
        self.values.clear();
        let protocol = input.message.and_then(|message| message.get("dynamic"));
        failed(&format!("dynamic_all_{broken}"), id, "protocol", protocol)
    }
}

/// `dynamic-index`: the collection and position it was spawned for, and the
/// operation's collection sequence until its first result carries it.
#[derive(Debug)]
pub(crate) struct Index {
    collection: Value,
    index: Value,
    sequence: Option<u64>,
}

impl Index {
    pub(super) fn open(
        id: &str,
        params: &Value,
        operation_collection_seq: Option<u64>,
    ) -> Result<Self, String> {
        let collection = params.get("collection").filter(|c| c.is_string());
        let index = params
            .get("index")
            .filter(|index| whole(Some(index)).is_some());
        let (Some(collection), Some(index)) = (collection, index) else {
            return Err(format!("dynamic-index '{id}': invalid collection/index"));
        };
        let Some(sequence) = operation_collection_seq.filter(|sequence| *sequence >= 1) else {
            return Err(format!(
                "dynamic-index '{id}': missing operation collection sequence"
            ));
        };
        Ok(Self {
            collection: collection.clone(),
            index: index.clone(),
            sequence: Some(sequence),
        })
    }

    pub(super) fn fire(&mut self, id: &str, input: Input<'_>) -> Answer {
        let message = input.message.cloned().unwrap_or_else(|| json!({}));
        let value = message
            .get("value")
            .cloned()
            .unwrap_or_else(|| message.clone());
        let semantic = truthy(&message, "semantic_value")
            .cloned()
            .unwrap_or(value.clone());
        let indexed = |value| {
            json!({"constructor": "Item", "value": {"collection": self.collection,
                "index": self.index, "value": value}})
        };
        let mut output = json!({"kind": EVENT, "from": id, "value": indexed(value),
            "semantic_value": indexed(semantic)});
        if let Some(sequence) = self.sequence.take() {
            output["collection_seq"] = json!(sequence);
        }
        ok(vec![output])
    }
}

/// One collection `dynamic-output` is joining.
#[derive(Debug)]
struct Joining {
    collection: String,
    count: Option<u64>,
    max_index: Option<u64>,
    /// index -> (value, semantic value).
    values: BTreeMap<u64, (Value, Option<Value>)>,
}

/// `dynamic-output`. A traversal can deliver the next collection while
/// earlier workers still run, so results and counts join per collection.
#[derive(Debug, Default)]
pub(crate) struct Output {
    pending: BTreeMap<u64, Joining>,
    cursor: u64,
    stopped: bool,
}

impl Output {
    pub(super) fn fire(
        &mut self,
        id: &str,
        input: Input<'_>,
        next_collection_seq: &mut dyn FnMut() -> u64,
    ) -> Answer {
        let message = input.message.unwrap_or(&Value::Null);
        let envelope = message.get("value").filter(|value| is_table(Some(value)));
        let value = envelope.and_then(|envelope| envelope.get("value"));
        let constructor = envelope
            .and_then(|envelope| envelope.get("constructor"))
            .and_then(Value::as_str);
        let collection = value
            .and_then(|value| value.get("collection"))
            .and_then(Value::as_str);
        let (
            false,
            Some(constructor @ ("Item" | "Complete")),
            true,
            Some(collection),
            Some(sequence),
        ) = (
            self.stopped,
            constructor,
            is_table(value),
            collection,
            input.collection_seq.filter(|sequence| *sequence >= 1),
        )
        else {
            return self.fail(id, "dynamic_output_invalid_value", value);
        };
        let value = value.unwrap_or(&Value::Null);
        if !self.pending.contains_key(&sequence) {
            // Counts arrive in stream order, before queued workers finish;
            // an older collection still takes results only while pending.
            if sequence <= self.cursor {
                return self.fail(id, "dynamic_output_invalid_value", Some(value));
            }
            self.cursor = sequence;
            self.pending.insert(
                sequence,
                Joining {
                    collection: collection.to_owned(),
                    count: None,
                    max_index: None,
                    values: BTreeMap::new(),
                },
            );
        }
        let Some(joining) = self.pending.get_mut(&sequence) else {
            return ok(Vec::new());
        };
        if joining.collection != collection {
            return self.fail(id, "dynamic_output_invalid_value", Some(value));
        }
        if constructor == "Item" {
            let index = whole(value.get("index"));
            let item = value.get("value");
            let (Some(index), Some(item)) = (index, item) else {
                return self.fail(id, "dynamic_output_invalid_item", Some(value));
            };
            if joining.values.contains_key(&index)
                || joining.count.is_some_and(|count| index >= count)
            {
                return self.fail(id, "dynamic_output_invalid_item", Some(value));
            }
            let semantic = match message.get("semantic_value").and_then(|s| s.get("value")) {
                Some(indexed @ (Value::Object(_) | Value::Array(_))) => {
                    indexed.get("value").cloned()
                }
                _ => Some(item.clone()),
            };
            joining.values.insert(index, (item.clone(), semantic));
            joining.max_index = joining.max_index.max(Some(index));
        } else {
            let count = whole(value.get("count"));
            let Some(count) = count.filter(|count| {
                joining.count.is_none() && joining.max_index.is_none_or(|max| max < *count)
            }) else {
                return self.fail(id, "dynamic_output_invalid_count", Some(value));
            };
            joining.count = Some(count);
        }
        if joining.count != Some(joining.values.len() as u64) {
            return ok(Vec::new());
        }
        let Some(joining) = self.pending.remove(&sequence) else {
            return ok(Vec::new());
        };
        // A new stream: workers finishing can reorder input collections.
        let output_sequence = next_collection_seq();
        let count = joining.values.len();
        let mut outputs = Vec::with_capacity(count + 1);
        for (index, (value, semantic)) in joining.values {
            let mut item = json!({"kind": OUTPUT, "from": id, "collection_seq": output_sequence,
                "value": value, "dynamic": {"kind": "item",
                    "collection": joining.collection, "index": index}});
            if let Some(semantic) = semantic {
                item["semantic_value"] = semantic;
            }
            outputs.push(item);
        }
        outputs.push(
            json!({"kind": OUTPUT, "from": id, "collection_seq": output_sequence,
            "dynamic": {"kind": "complete", "collection": joining.collection, "count": count}}),
        );
        ok(outputs)
    }

    fn fail(&mut self, id: &str, kind: &str, value: Option<&Value>) -> Answer {
        self.stopped = true;
        self.pending.clear();
        failed(kind, id, "value", value)
    }
}

#[cfg(test)]
mod tests;
