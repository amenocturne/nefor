//! Writes in two steps, so that a question about the path can be answered in between.
//! `write.prepare` gives a handle, and `write.execute` with that handle writes.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::path::Path;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::ToolError;
use crate::prepared_target::PreparedWrite;
use crate::write::bad_args;
use crate::{Call, Line};

/// Each one keeps two files open.
const MOST_PREPARED: usize = 16;
const MOST_ID_BYTES: usize = 1024;

/// One request after another, in the order they came: a write can depend on the one before it.
pub(crate) fn serve(mut requests: mpsc::UnboundedReceiver<(Call, Line)>) {
    let mut prepared = Prepared::default();
    while let Some((call, request)) = requests.blocking_recv() {
        match request.get("operation").and_then(Value::as_str) {
            Some("write.prepare") => call.answer(prepared.prepare(&call.id, &request)),
            Some("write.execute") => call.answer(prepared.execute(&call.id, &request)),
            _ => prepared.discard(&call.id),
        }
        // The program quits. What has not begun yet stays undone.
        if requests.is_closed() {
            return;
        }
    }
}

#[derive(Default)]
struct Prepared {
    /// By the ID of the request, with the handle that executes it.
    writes: HashMap<String, (String, PreparedWrite)>,
    made: u64,
}

impl Prepared {
    fn prepare(&mut self, id: &str, request: &Line) -> Result<Value, ToolError> {
        if id.len() > MOST_ID_BYTES {
            return Err(bad_args("write preparation id exceeds the byte limit"));
        }
        if self.writes.contains_key(id) {
            return Err(bad_args("duplicate write preparation"));
        }
        if self.writes.len() >= MOST_PREPARED {
            return Err(bad_args("write preparation limit reached"));
        }
        let cwd = request.get("cwd").and_then(Value::as_str).map(Path::new);
        let cwd = cwd
            .filter(|cwd| cwd.is_absolute())
            .ok_or_else(|| bad_args("write preparation requires an absolute launch cwd"))?;
        let write = PreparedWrite::new(request.get("args").unwrap_or(&Value::Null), cwd)?;
        let resolved = write
            .resolved()
            .to_str()
            .ok_or_else(|| bad_args("resolved path is not UTF-8"))?;
        // The number makes it different from every other one of this process, and the random part
        // from those of other processes.
        self.made += 1;
        let handle = format!("{:016x}-{}", RandomState::new().hash_one(id), self.made);
        let answer = json!({"handle": handle, "resolved": resolved});
        self.writes.insert(id.to_owned(), (handle, write));
        Ok(answer)
    }

    /// Each preparation is good for one try.
    fn execute(&mut self, id: &str, request: &Line) -> Result<Value, ToolError> {
        let (handle, write) = self
            .writes
            .remove(id)
            .ok_or_else(|| bad_args("write preparation unavailable"))?;
        if request.get("handle").and_then(Value::as_str) != Some(&handle) {
            return Err(bad_args("write preparation handle mismatch"));
        }
        write
            .execute(request.get("args").unwrap_or(&Value::Null))
            .map(Value::String)
    }

    fn discard(&mut self, id: &str) {
        self.writes.remove(id);
    }
}
