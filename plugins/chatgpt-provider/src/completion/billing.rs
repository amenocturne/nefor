//! What a request cost: the usage of each response it took, and their sum.

use serde_json::{json, Map, Value};

#[derive(Default)]
pub(super) struct Billing {
    /// One for each response, `None` for one that did not say.
    responses: Vec<Option<Map<String, Value>>>,
    /// How much of the context window the last complete response took. Unlike
    /// the sum, this is about one response.
    pub(super) latest: Option<Value>,
}

impl Billing {
    pub(super) fn record(&mut self, usage: Option<Map<String, Value>>) {
        self.responses.push(usage);
    }

    /// `None` when nothing was sent. The sum is there only when every response
    /// said what it used: a sum that misses one would be taken for the cost.
    pub(super) fn total(&self, provider: &str, model: &str, duration_ms: u64) -> Option<Value> {
        let last = self.responses.last()?;
        let missing = json!({ "usage_available": false });
        let components: Vec<_> = self
            .responses
            .iter()
            .map(|usage| usage.clone().map_or_else(|| missing.clone(), Value::Object))
            .collect();
        let complete = self.responses.iter().all(Option::is_some);
        let mut total = json!({
            "billing_components": components,
            "billing_components_complete": complete,
            "aggregate_totals_exact": complete,
            "provider": provider,
            "model": model,
            "duration_ms": duration_ms,
        });
        if let Some(tokens) = last.as_ref().and_then(|usage| usage.get("input_tokens")) {
            total["context_input_tokens"] = tokens.clone();
        }
        let sum = |field: &str| -> Option<u64> {
            self.responses
                .iter()
                .map(|usage| usage.as_ref()?.get(field)?.as_u64())
                .sum()
        };
        if let (Some(input), Some(output)) = (sum("input_tokens"), sum("output_tokens")) {
            for (field, tokens) in [
                ("prompt_tokens", input),
                ("input_tokens", input),
                ("completion_tokens", output),
                ("output_tokens", output),
                ("total_tokens", input + output),
            ] {
                total[field] = tokens.into();
            }
            total["input_tokens_include_cache_read"] = true.into();
            for field in [
                "cache_read_input_tokens",
                "cache_write_input_tokens",
                "reasoning_tokens",
            ] {
                if let Some(tokens) = sum(field) {
                    total[field] = tokens.into();
                }
            }
        }
        Some(total)
    }
}

/// The usage a response reports, in the names the bill uses.
pub(super) fn component(response: &Value) -> Option<Map<String, Value>> {
    let usage = &response["usage"];
    let mut component = Map::from_iter([
        ("usage_available".into(), true.into()),
        (
            "input_tokens".into(),
            usage["input_tokens"].as_u64()?.into(),
        ),
        (
            "output_tokens".into(),
            usage["output_tokens"].as_u64()?.into(),
        ),
        ("input_tokens_include_cache_read".into(), true.into()),
    ]);
    for (field, tokens) in [
        (
            "cache_read_input_tokens",
            &usage["input_tokens_details"]["cached_tokens"],
        ),
        (
            "cache_write_input_tokens",
            &usage["input_tokens_details"]["cache_write_tokens"],
        ),
        (
            "reasoning_tokens",
            &usage["output_tokens_details"]["reasoning_tokens"],
        ),
    ] {
        if tokens.is_u64() {
            component.insert(field.into(), tokens.clone());
        }
    }
    if response["service_tier"].is_string() {
        component.insert("service_tier".into(), response["service_tier"].clone());
    }
    Some(component)
}

/// How much of the context window a complete response took.
pub(super) fn measured(response: &Value) -> Option<Value> {
    let usage = &response["usage"];
    let (input, output) = (
        usage["input_tokens"].as_u64(),
        usage["output_tokens"].as_u64(),
    );
    let total = usage["total_tokens"]
        .as_u64()
        .or_else(|| input?.checked_add(output?))?;
    let mut measured = json!({ "kind": "completed_response", "total_tokens": total });
    for (field, tokens) in [("input_tokens", input), ("output_tokens", output)] {
        if let Some(tokens) = tokens {
            measured[field] = tokens.into();
        }
    }
    Some(measured)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(input: u64, output: u64, details: Value, tier: &str) -> Value {
        json!({ "service_tier": tier, "usage": {
            "input_tokens": input, "output_tokens": output,
            "input_tokens_details": details,
            "output_tokens_details": { "reasoning_tokens": 2 },
        } })
    }

    #[test]
    fn the_sum_keeps_each_response_beside_it() {
        let first = response(271_999, 7, json!({ "cached_tokens": 20 }), "standard");
        let last = response(
            105,
            4,
            json!({ "cached_tokens": 0, "cache_write_tokens": 17 }),
            "priority",
        );
        let mut billing = Billing::default();
        assert_eq!(billing.total("chatgpt", "m", 42), None, "nothing was sent");
        billing.record(component(&first));
        billing.record(component(&last));
        assert_eq!(
            billing.total("chatgpt", "m", 42).unwrap(),
            json!({
                "billing_components": [
                    { "usage_available": true, "input_tokens": 271_999, "output_tokens": 7,
                        "input_tokens_include_cache_read": true, "cache_read_input_tokens": 20,
                        "reasoning_tokens": 2, "service_tier": "standard" },
                    { "usage_available": true, "input_tokens": 105, "output_tokens": 4,
                        "input_tokens_include_cache_read": true, "cache_read_input_tokens": 0,
                        "cache_write_input_tokens": 17, "reasoning_tokens": 2,
                        "service_tier": "priority" },
                ],
                "billing_components_complete": true, "aggregate_totals_exact": true,
                "provider": "chatgpt", "model": "m", "duration_ms": 42,
                "context_input_tokens": 105,
                "prompt_tokens": 272_104, "input_tokens": 272_104,
                "completion_tokens": 11, "output_tokens": 11, "total_tokens": 272_115,
                "input_tokens_include_cache_read": true,
                // Only one of them said how much it wrote to the cache.
                "cache_read_input_tokens": 20, "reasoning_tokens": 4,
            })
        );
    }

    #[test]
    fn a_response_without_usage_leaves_no_sum() {
        let known = component(&response(105, 4, json!({}), "standard"));
        for (responses, context) in [
            (vec![known.clone(), None], Value::Null),
            (vec![None, known], json!(105)),
        ] {
            let mut billing = Billing::default();
            responses
                .into_iter()
                .for_each(|usage| billing.record(usage));
            let total = billing.total("chatgpt", "m", 1).unwrap();
            assert_eq!(total["aggregate_totals_exact"], false);
            assert_eq!(total["billing_components"].as_array().unwrap().len(), 2);
            assert!(total.get("input_tokens").is_none());
            assert_eq!(total["context_input_tokens"], context);
        }
    }

    #[test]
    fn details_the_service_does_not_give_are_left_out() {
        let usage = |usage: Value| component(&json!({ "service_tier": 7, "usage": usage }));
        let bare = usage(json!({ "input_tokens": 0, "output_tokens": 0,
            "input_tokens_details": { "cached_tokens": "unknown" }, "output_tokens_details": [] }));
        assert_eq!(
            json!(bare),
            json!({ "usage_available": true, "input_tokens": 0, "output_tokens": 0,
                "input_tokens_include_cache_read": true })
        );
        assert_eq!(usage(json!({ "input_tokens": 1 })), None);
        assert_eq!(component(&json!({})), None);
    }

    #[test]
    fn a_complete_response_measures_the_context() {
        for (usage, expected) in [
            (
                json!({ "total_tokens": 108, "input_tokens": 100, "output_tokens": 7 }),
                Some(json!({ "kind": "completed_response", "total_tokens": 108,
                    "input_tokens": 100, "output_tokens": 7 })),
            ),
            (
                json!({ "input_tokens": 100, "output_tokens": 7 }),
                Some(json!({ "kind": "completed_response", "total_tokens": 107,
                    "input_tokens": 100, "output_tokens": 7 })),
            ),
            (
                json!({ "total_tokens": 0 }),
                Some(json!({ "kind": "completed_response", "total_tokens": 0 })),
            ),
            (json!({ "input_tokens": 1 }), None),
            (json!({ "total_tokens": -1 }), None),
            (json!({ "input_tokens": "1", "output_tokens": 2 }), None),
        ] {
            assert_eq!(measured(&json!({ "usage": usage })), expected, "{usage}");
        }
        assert_eq!(measured(&json!({})), None);
    }
}
