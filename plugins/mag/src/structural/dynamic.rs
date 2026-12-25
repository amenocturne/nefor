//! The nodes that carry a `DynamicList`. It travels as a stream: its items, then
//! their count, all with the name the list got when it was published.
//!
//! * `dynamic-publish` begins a stream from a list an agent answered with.
//! * `dynamic-each` hands out the items, each to an instance of a template, and then the count.
//! * `dynamic-index` marks what came of one item with the item's place.
//! * `dynamic-output` makes a stream of the marked values once it has all of a list.
//! * `dynamic-all` makes a stream one message for a model.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::{Broken, Output};
use crate::arrival::{Payload, StreamEvent};

/// Begins a stream only from an accepted list. An error stays one ordinary answer.
pub(super) fn publish(id: &str, lists: &mut u64, input: Payload) -> Result<Vec<Output>, Broken> {
    const RESULT: &str = "nefor.agent.Result";
    let answer = input.value.unwrap_or_default();
    if answer["constructor"] == "Error" {
        return Ok(vec![Output {
            wire: RESULT,
            payload: Payload::of(answer),
        }]);
    }
    let Some(items) = answer["value"]["collection"]["items"].as_array() else {
        return Err(Broken {
            kind: "invalid_collection_draft",
            field: "draft",
            value: Some(answer),
        });
    };
    let accepted = |value: &Value| Some(json!({"constructor": "Ok", "value": value}));
    let items = items
        .iter()
        .map(|item| (accepted(item), Some(item.clone())))
        .collect();
    *lists += 1;
    let collection = format!("{id}@{lists}");
    let end = accepted(&Value::Null);
    Ok(stream(RESULT, collection, items, end))
}

/// The items of a list and their count, as one stream. An item is what its node
/// says and, beside it, the item alone.
fn stream(
    wire: &'static str,
    collection: String,
    items: Vec<(Option<Value>, Option<Value>)>,
    end: Option<Value>,
) -> Vec<Output> {
    let count = items.len() as u64;
    let mut outputs: Vec<Output> = (0..)
        .zip(items)
        .map(|(index, (value, semantic))| Output {
            wire,
            payload: Payload {
                value,
                semantic,
                stream: Some(StreamEvent::Item {
                    collection: collection.clone(),
                    index,
                }),
            },
        })
        .collect();
    outputs.push(Output {
        wire,
        payload: Payload {
            value: end,
            semantic: None,
            stream: Some(StreamEvent::Complete { collection, count }),
        },
    });
    outputs
}

pub(super) fn each(input: Payload) -> Result<Vec<Output>, Broken> {
    let output = match input.stream {
        Some(StreamEvent::Item { collection, index }) => {
            let indexed = |value: &Option<Value>| {
                Some(json!({"collection": collection, "index": index, "value": value}))
            };
            let semantic = input.semantic.or_else(|| input.value.clone());
            Output {
                wire: "nefor.dynamic.Indexed",
                payload: Payload {
                    value: indexed(&input.value),
                    semantic: indexed(&semantic),
                    stream: None,
                },
            }
        }
        Some(StreamEvent::Complete { collection, count }) => Output {
            wire: "nefor.dynamic.Complete",
            payload: Payload::of(json!({"collection": collection, "count": count})),
        },
        None => return Err(not_a_stream("dynamic_each_invalid_protocol")),
    };
    Ok(vec![output])
}

fn not_a_stream(kind: &'static str) -> Broken {
    Broken {
        kind,
        field: "protocol",
        value: None,
    }
}

/// `dynamic-index`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Index {
    answered: bool,
}

impl Index {
    pub(super) fn mark(&mut self, params: &Value, input: Payload) -> Result<Vec<Output>, Broken> {
        if std::mem::replace(&mut self.answered, true) {
            return Err(Broken {
                kind: "dynamic_index_second_value",
                field: "value",
                value: input.value,
            });
        }
        let item = |value: Option<Value>| {
            Some(json!({"constructor": "Item", "value": {
                "collection": params["collection"], "index": params["index"], "value": value,
            }}))
        };
        let semantic = input.semantic.or_else(|| input.value.clone());
        Ok(vec![Output {
            wire: "nefor.dynamic.Event",
            payload: Payload {
                value: item(input.value),
                semantic: item(semantic),
                stream: None,
            },
        }])
    }
}

/// `dynamic-output`: the lists whose items are still being worked on, by their names.
/// The next one can come before the workers of the last are done.
#[derive(Debug, Clone, Default)]
pub(crate) struct Joining(BTreeMap<String, Marked>);

#[derive(Debug, Clone, Default)]
struct Marked {
    /// Known once the stream has ended.
    count: Option<u64>,
    /// What came of each item: what its node said, and the value alone.
    values: BTreeMap<u64, (Value, Value)>,
}

impl Joining {
    pub(super) fn join(&mut self, input: Payload) -> Result<Vec<Output>, Broken> {
        let event = input.value.unwrap_or_default();
        let marked = &event["value"];
        let collection = marked["collection"].as_str().unwrap_or_default().to_owned();
        let joined = self.0.entry(collection.clone()).or_default();
        if let Some(count) = marked["count"].as_u64() {
            joined.count = Some(count);
        } else if let Some(index) = marked["index"].as_u64() {
            let value = marked["value"].clone();
            let semantic = match input.semantic {
                Some(mut event) => event["value"]["value"].take(),
                None => value.clone(),
            };
            joined.values.insert(index, (value, semantic));
        } else {
            return Err(Broken {
                kind: "dynamic_output_invalid_item",
                field: "value",
                value: Some(marked.clone()),
            });
        }
        if joined.count != Some(joined.values.len() as u64) {
            return Ok(Vec::new());
        }
        let joined = self.0.remove(&collection).unwrap_or_default();
        let items = joined
            .values
            .into_values()
            .map(|(value, semantic)| (Some(value), Some(semantic)))
            .collect();
        Ok(stream("nefor.dynamic.Output", collection, items, None))
    }
}

/// `dynamic-all`: the items that have come.
#[derive(Debug, Clone, Default)]
pub(crate) struct Collected(Vec<Value>);

impl Collected {
    pub(super) fn collect(
        &mut self,
        params: &Value,
        input: Payload,
    ) -> Result<Vec<Output>, Broken> {
        match input.stream {
            Some(StreamEvent::Item { .. }) => {
                self.0.push(input.typed_value().clone());
                Ok(Vec::new())
            }
            Some(StreamEvent::Complete { .. }) => {
                let schema = &params["item_schema"];
                let content = json!({
                    "mag_type": {
                        "version": schema["version"],
                        "root": {"kind": "list", "item": schema["root"]},
                    },
                    "value": std::mem::take(&mut self.0),
                });
                Ok(vec![Output {
                    wire: "generic-provider.ProviderOut",
                    payload: Payload::of(json!({"content": content})),
                }])
            }
            None => Err(not_a_stream("dynamic_all_invalid_protocol")),
        }
    }
}
