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

use serde_json::{Map, Value};

use super::run::{Done, WorkHost};
use super::value::{DiscardToken, FeedbackToken, TypedArrival};

/// A value from outside the graph that the host asks the run to admit through
/// an outside-fed input node (a deferred workflow reply).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Admission {
    pub(crate) actor: String,
    pub(crate) value: Value,
}

/// What a bus reply did to the run's work.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Settled {
    /// The reply belonged to this run.
    pub(crate) claimed: bool,
    pub(crate) answers: Vec<Done>,
    pub(crate) admissions: Vec<Admission>,
}

/// One run's work host.
pub(crate) trait WorkRun: WorkHost {
    /// A routed value carrying this tool batch was dropped.
    fn discard_tool_batch(&mut self, token: DiscardToken, reason: &str, answers: &mut Vec<Done>);

    /// A feedback hand-off reached its destination.
    fn arrival_routed(&mut self, token: FeedbackToken, answers: &mut Vec<Done>);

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

    fn steer(&mut self, id: &str, message: &Value, answers: &mut Vec<Done>) -> bool;

    /// Graceful interrupt of in-flight work, compaction included. Returns the
    /// number of requests settled.
    fn interrupt(&mut self, failure: &str, answers: &mut Vec<Done>) -> u64;

    fn bus_observation(&mut self, observation: &Map<String, Value>) -> Settled;
    fn bus_response(&mut self, response: &Map<String, Value>) -> Settled;
    fn bus_deferred_reply(&mut self, reply: &Map<String, Value>) -> Settled;
    fn record_prepared_write(&mut self, id: &str, output: &Value) -> Option<Map<String, Value>>;

    /// A conversation or compaction event; true when this run's work claimed it.
    fn event(&mut self, from: &str, body: &Map<String, Value>, answers: &mut Vec<Done>) -> bool;

    /// Moves deferred feedback and compaction forward; true when anything moved.
    fn pump(&mut self, answers: &mut Vec<Done>) -> bool;
    fn flush_feedback(&mut self);

    /// Image occurrences bound to provider calls, for the run's result.
    fn image_bindings(&self) -> Value;

    /// The run ended; release everything the host holds for it.
    fn close(&mut self);
}
