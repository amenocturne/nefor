//! What one run shares between the kernel, routing's hooks and its work host:
//! the run-stamped event channel, the bus and the run's DynamicList
//! collection numbering.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::super::host_ports::HostPorts;
use super::super::work::Answer;
use super::settle::{Completion, Settlement};

/// Milliseconds for `at_ms` stamps and busy windows.
pub(crate) type Clock = Rc<dyn Fn() -> i64>;

/// The kernel-wide emit queue and clock.
pub(crate) struct Outbox {
    pub(crate) queue: RefCell<Vec<Map<String, Value>>>,
    pub(crate) clock: Clock,
}

/// An operation trigger waiting for the queue to drain.
#[derive(Debug, Clone)]
pub(crate) struct Trigger {
    pub(crate) collection_seq: Option<u64>,
    pub(crate) operation: Value,
    pub(crate) value: Value,
}

/// The run state routing's hooks and the kernel both reach.
#[derive(Default)]
pub(crate) struct RunState {
    pub(crate) run_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) observation_seq: u64,
    /// The unhandled failure the host has not taken yet.
    pub(crate) run_failed: Option<String>,
    pub(crate) host_ports: Option<HostPorts>,
    pub(crate) operations: Vec<Value>,
    pub(crate) operation_queue: VecDeque<Trigger>,
    pub(crate) operation_draining: bool,
    pub(crate) operation_error: Option<String>,
    pub(crate) operation_failed: bool,
    pub(crate) pending_completion: Option<Settlement>,
    /// Who settled the run, once it did.
    pub(crate) terminal_from: Option<String>,
    pub(crate) run_complete: Option<Completion>,
    pub(crate) run_complete_taken: bool,
    /// Answers the host gave inside a routing hook, applied once routing
    /// returns.
    pub(crate) pending_answers: Vec<Answer>,
    /// An error a routing hook could not return.
    pub(crate) hook_error: Option<super::super::run::RunError>,
}

/// One run's shared services. Its work host gets a clone at creation and
/// uses it for run-stamped observations, bus envelopes and collection
/// numbers.
#[derive(Clone)]
pub(crate) struct RunServices {
    pub(crate) state: Rc<RefCell<RunState>>,
    pub(crate) outbox: Rc<Outbox>,
    pub(crate) collections: Collections,
}

/// A run's DynamicList collection numbering: every collection a node of the
/// run starts gets the next number, whichever node starts it.
#[derive(Clone, Default)]
pub(crate) struct Collections(Arc<AtomicU64>);

impl Collections {
    pub(crate) fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }
}

impl RunServices {
    /// Stamps a lifecycle event with the run id, the run's next observation
    /// sequence and the clock.
    pub(crate) fn stamp(&self, mut event: Map<String, Value>) -> Map<String, Value> {
        let at_ms = (self.outbox.clock)();
        let mut state = self.state.borrow_mut();
        state.observation_seq += 1;
        event.insert("run_id".into(), json!(state.run_id));
        event.insert("observation_seq".into(), json!(state.observation_seq));
        event.insert("at_ms".into(), json!(at_ms));
        event
    }

    /// Emits a run-stamped lifecycle event. A `mag.run_failed` is also kept
    /// for the host to take.
    pub(crate) fn observe(&self, event: Map<String, Value>) {
        let event = self.stamp(event);
        if event.get("kind").and_then(Value::as_str) == Some("mag.run_failed") {
            let error = event
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("mag run failed")
                .to_owned();
            self.state.borrow_mut().run_failed = Some(error);
        }
        self.outbox.queue.borrow_mut().push(event);
    }

    /// Puts an envelope on the bus with the run id and no stamp.
    pub(crate) fn bus(&self, mut envelope: Map<String, Value>) {
        let run_id = self.state.borrow().run_id.clone();
        envelope.insert("run_id".into(), json!(run_id));
        self.outbox.queue.borrow_mut().push(envelope);
    }
}
