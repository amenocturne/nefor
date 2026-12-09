//! What a run exchanges with its work host beyond firings: bus replies that
//! settle node work, feedback hand-offs, steering, interrupts and the
//! conversation and compaction events the host's nodes subscribe to.
//!
//! In step 1 the work host is the Lua one (work.lua and work-run.lua), reached
//! through mlua. Every call that can make nodes produce `done` answers pushes
//! them onto `answers`; the run applies them when the call returns. Facts about
//! the graph the host used to look up through callbacks (whether an output is
//! routed, where stock tool feedback goes) are passed in, so the host never
//! calls back into the run while the run is mid-call.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::kernel::RunServices;
use super::run::{Done, WorkHost};
use super::value::{DiscardToken, FeedbackToken, TypedArrival};

/// One node's answer from a call that may answer several nodes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answer {
    pub(crate) id: String,
    pub(crate) done: Done,
}

/// A value from outside the graph that the host asks the run to admit through
/// an outside-fed input node (a deferred workflow reply).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Admission {
    pub(crate) actor: String,
    pub(crate) value: Value,
    /// The deferred reply this admits. The run receipts it with
    /// `mag.deferred_reply_received` once it knows whether the node took it.
    pub(crate) reply_id: Option<String>,
}

/// What a bus reply did to the run's work.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Settled {
    /// The reply belonged to this run.
    pub(crate) claimed: bool,
    pub(crate) answers: Vec<Answer>,
    pub(crate) admissions: Vec<Admission>,
}

/// One run's work host.
pub(crate) trait WorkRun: WorkHost {
    /// A routed value carrying this tool batch was dropped.
    fn discard_tool_batch(&mut self, token: DiscardToken, reason: &str, answers: &mut Vec<Answer>);

    /// A feedback hand-off reached its destination.
    fn arrival_routed(&mut self, token: FeedbackToken, answers: &mut Vec<Answer>);

    /// Offers a ToolHandle arrival whose stock feedback goes to `destination`
    /// (computed by the run from the topology); the host may hold its file
    /// until the conversation saved it and returns the hand-off token.
    fn claim_arrival(
        &mut self,
        sender: &str,
        wire: &str,
        output: &Map<String, Value>,
        arrival: &TypedArrival,
        ordinal: u64,
        destination: Option<&str>,
    ) -> Option<FeedbackToken>;

    /// Whether each live run-tool's ToolHandle output is consumed (by a route,
    /// the result boundary or an operation). Sent after every applied
    /// modification, before its initial messages.
    fn tool_handles_routed(&mut self, routed: &BTreeMap<String, bool>);

    fn steer(&mut self, id: &str, message: &Value, answers: &mut Vec<Answer>) -> bool;

    /// Graceful interrupt of in-flight work, compaction included. Returns the
    /// number of requests settled.
    fn interrupt(&mut self, failure: &str, answers: &mut Vec<Answer>) -> u64;

    fn bus_observation(&mut self, observation: &Map<String, Value>) -> Settled;
    fn bus_response(&mut self, response: &Map<String, Value>) -> Settled;
    fn bus_deferred_reply(&mut self, reply: &Map<String, Value>) -> Settled;
    fn record_prepared_write(&mut self, id: &str, output: &Value) -> Option<Map<String, Value>>;

    /// A conversation or compaction event; true when this run's work claimed it.
    fn event(&mut self, from: &str, body: &Map<String, Value>, answers: &mut Vec<Answer>) -> bool;

    /// Moves compaction forward.
    fn pump(&mut self, answers: &mut Vec<Answer>);

    /// Writes deferred feedback whose hand-off fell back; true when any was
    /// pending.
    fn pump_feedback(&mut self) -> bool;
    fn flush_feedback(&mut self);

    /// Image occurrences bound to provider calls, for the run's result.
    fn image_bindings(&self) -> Value;

    /// The run ended; release everything the host holds for it.
    fn close(&mut self);
}

/// A run's identity, as the host supplied it at `begin_run`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RunMeta {
    pub(crate) run_id: String,
    /// `r<K>`: the prefix of every wire id the run puts on the shared bus.
    pub(crate) scope: String,
    pub(crate) parent_run_id: Option<String>,
    pub(crate) run_name: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) principal: Option<String>,
    pub(crate) conversation_id: Option<String>,
    pub(crate) model_snapshot: Option<Value>,
}

/// Makes each run's work host.
pub(crate) trait WorkRuns {
    type Run: WorkRun;

    /// The work host of a new run. `services` is how it emits run-stamped
    /// observations and bus envelopes, persists arrival artifacts and numbers
    /// collections.
    fn open(&mut self, meta: &RunMeta, services: RunServices) -> Self::Run;

    /// A sessions-actor boundary event, seen by every live run's host. True
    /// when `body` was a session boundary; the kernel then offers it no
    /// further.
    fn session_boundary(
        &mut self,
        from: &str,
        body: &Map<String, Value>,
        runs: &mut [&mut Self::Run],
    ) -> bool;
}
