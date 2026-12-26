//! Nodes run by the plugin itself. A traversal hands out items in order. Each
//! worker stamps its reply with the item's position, so replies can come back
//! in any order, even while another list is in progress.

use std::collections::BTreeMap;

use serde_json::{json, Value};

pub(crate) const DECLARATIONS: &str = include_str!("structural-nodes.json");

#[derive(Debug, Clone)]
pub(crate) enum Structural {
    Source,
    WorkflowResults,
    Each(u64),
    Index { answered: bool },
    Output(BTreeMap<String, Pending>),
    All,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Pending {
    count: Option<u64>,
    items: BTreeMap<u64, Value>,
}

type Output = (&'static str, Value);

impl Structural {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "source" => Self::Source,
            "workflow-results" => Self::WorkflowResults,
            "dynamic-each" => Self::Each(0),
            "dynamic-index" => Self::Index { answered: false },
            "dynamic-output" => Self::Output(BTreeMap::new()),
            "dynamic-all" => Self::All,
            _ => return None,
        })
    }

    pub(crate) fn fire(
        &mut self,
        id: &str,
        params: &Value,
        input: &Value,
    ) -> Result<Vec<Output>, &'static str> {
        let output = match self {
            Self::Source => ("nefor.graph.Value", constant(params)),
            Self::WorkflowResults => ("nefor.turn.WorkflowResult", input.clone()),
            Self::Each(sequence) => {
                *sequence += 1;
                let collection = format!("{id}@{sequence}");
                let items = input["items"]
                    .as_array()
                    .ok_or("expected a list of items")?;
                let mut outputs: Vec<_> = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        (
                            "nefor.dynamic.Indexed",
                            json!({
                                "collection": collection, "index": index, "value": item
                            }),
                        )
                    })
                    .collect();
                outputs.push((
                    "nefor.dynamic.Complete",
                    json!({
                        "collection": collection, "count": items.len()
                    }),
                ));
                return Ok(outputs);
            }
            Self::Index { answered } => {
                if std::mem::replace(answered, true) {
                    return Err("a worker gave more than one result for one item");
                }
                (
                    "nefor.dynamic.Event",
                    json!({"constructor": "Item", "value": {
                        "collection": params["collection"], "index": params["index"], "value": input
                    }}),
                )
            }
            Self::Output(lists) => return collect(lists, input),
            Self::All => {
                let schema = &params["item_schema"];
                (
                    "generic-provider.ProviderOut",
                    json!({"content": {
                        "mag_type": {"version": schema["version"], "root": {"kind":"list", "item":schema["root"]}},
                        "value": input["items"]
                    }}),
                )
            }
        };
        Ok(vec![output])
    }
}

/// A worker that finishes synchronously may answer before the count arrives.
fn collect(
    lists: &mut BTreeMap<String, Pending>,
    input: &Value,
) -> Result<Vec<Output>, &'static str> {
    let marked = &input["value"];
    let collection = marked["collection"].as_str().ok_or("missing collection")?;
    let pending = lists.entry(collection.to_owned()).or_default();
    match input["constructor"].as_str() {
        Some("Complete") => {
            pending.count = Some(marked["count"].as_u64().ok_or("invalid item count")?)
        }
        Some("Item") => {
            let index = marked["index"].as_u64().ok_or("invalid item index")?;
            if pending
                .items
                .insert(index, marked["value"].clone())
                .is_some()
            {
                return Err("duplicate item index");
            }
        }
        _ => return Err("expected an item or the end of the list"),
    }
    if pending.count != Some(pending.items.len() as u64) {
        return Ok(Vec::new());
    }
    let items = std::mem::take(&mut pending.items)
        .into_values()
        .collect::<Vec<_>>();
    lists.remove(collection);
    Ok(vec![("nefor.dynamic.Output", json!({"items":items}))])
}

/// The value a source says. It is stored with its type, unless the author wrote it bare.
fn constant(params: &Value) -> Value {
    let value = &params["value"];
    if value.get("type") == params.get("value_type") {
        if let Some(stored) = value.get("value") {
            return stored.clone();
        }
    }
    value.clone()
}
