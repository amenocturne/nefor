//! What a request cost: the usage of each answer it took, and their sum.

use serde_json::{json, Value};

use crate::known;

#[derive(Default)]
pub(crate) struct Billing {
    /// One for each answer, `None` for one that did not say.
    answers: Vec<Option<Value>>,
    /// How much of the context window the last complete answer took. Unlike the sum, this
    /// is about one answer.
    pub(crate) latest: Option<Value>,
}

impl Billing {
    pub(crate) fn add(&mut self, usage: Option<Value>, measured: Option<Value>) {
        self.answers.push(usage);
        self.latest = measured;
    }

    /// `None` when nothing was used. The sum is there only when every answer said what it
    /// used: one that misses some would be taken for the cost.
    pub(crate) fn total(&self) -> Option<Value> {
        let last = self.answers.last()?;
        let exact = self.answers.iter().all(Option::is_some);
        let missing = json!({"usage_available": false});
        let components: Vec<_> = self
            .answers
            .iter()
            .map(|usage| usage.as_ref().unwrap_or(&missing))
            .collect();
        let sum = |field: &str| -> Option<u64> {
            let tokens = self
                .answers
                .iter()
                .map(|usage| usage.as_ref()?[field].as_u64());
            tokens.sum()
        };
        let (input, output) = (sum("input_tokens"), sum("output_tokens"));
        Some(known(json!({
            "billing_components": components,
            "billing_components_complete": exact,
            "aggregate_totals_exact": exact,
            "context_input_tokens": last.as_ref().map(|usage| &usage["input_tokens"]),
            "prompt_tokens": input,
            "input_tokens": input,
            "completion_tokens": output,
            "output_tokens": output,
            "total_tokens": input.zip(output).map(|(input, output)| input + output),
            "input_tokens_include_cache_read": exact.then_some(true),
            "cache_read_input_tokens": sum("cache_read_input_tokens"),
            "cache_write_input_tokens": sum("cache_write_input_tokens"),
            "reasoning_tokens": sum("reasoning_tokens"),
        })))
    }
}

/// The usage that an answer reports, in the names of the bill.
pub(crate) fn component(response: &Value) -> Option<Value> {
    let usage = &response["usage"];
    let (input, output) = (&usage["input_tokens"], &usage["output_tokens"]);
    (input.is_u64() && output.is_u64()).then(|| {
        known(json!({
            "usage_available": true,
            "input_tokens": input,
            "output_tokens": output,
            "input_tokens_include_cache_read": true,
            "cache_read_input_tokens": usage["input_tokens_details"]["cached_tokens"],
            "cache_write_input_tokens": usage["input_tokens_details"]["cache_write_tokens"],
            "reasoning_tokens": usage["output_tokens_details"]["reasoning_tokens"],
            "service_tier": response["service_tier"],
        }))
    })
}

/// How much of the context window a complete answer took.
pub(crate) fn measured(response: &Value) -> Option<Value> {
    let usage = &response["usage"];
    let (input, output) = (
        usage["input_tokens"].as_u64(),
        usage["output_tokens"].as_u64(),
    );
    let sum = || input?.checked_add(output?);
    let total = usage["total_tokens"].as_u64().or_else(sum)?;
    Some(known(json!({
        "kind": "completed_response", "total_tokens": total, "input_tokens": input, "output_tokens": output,
    })))
}
