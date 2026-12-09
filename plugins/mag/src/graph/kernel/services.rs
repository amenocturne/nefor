//! What one run shares between the kernel, routing's hooks and its work host:
//! the run-stamped event channel, the bus, arrival-artifact persistence and
//! the run's DynamicList collection numbering.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::super::host_ports::HostPorts;
use super::super::work::Answer;
use super::settle::{Completion, Settlement};

/// Milliseconds for `at_ms` stamps and busy windows.
pub(crate) type Clock = Rc<dyn Fn() -> i64>;

/// Where arrival artifacts are written.
pub(crate) trait OutputSink {
    /// Creates `dir` and its parents; false on failure.
    fn mkdir_p(&mut self, dir: &str) -> bool;

    /// Creates `path` holding `bytes`, never replacing an existing file. An
    /// `atomic` write publishes the complete file at once. The error is a
    /// code: `already_exists` or `write_failed`.
    fn write_new(&mut self, path: &str, bytes: &[u8], atomic: bool) -> Result<(), String>;
}

/// Arrival artifacts on the local filesystem.
pub(crate) struct FsSink;

impl OutputSink for FsSink {
    fn mkdir_p(&mut self, dir: &str) -> bool {
        std::fs::create_dir_all(dir).is_ok()
    }

    fn write_new(&mut self, path: &str, bytes: &[u8], atomic: bool) -> Result<(), String> {
        use std::io::Write as _;
        let written = if atomic {
            crate::kernel::publish_arrival_file(std::path::Path::new(path), |file| {
                file.write_all(bytes)
            })
        } else {
            std::fs::File::create_new(path).and_then(|mut file| file.write_all(bytes))
        };
        written.map_err(|error| {
            if atomic && error.kind() == std::io::ErrorKind::AlreadyExists {
                "already_exists".into()
            } else {
                "write_failed".into()
            }
        })
    }
}

/// The sink and the sessions root arrival artifacts are laid out under:
/// `<root>/<session>/mag/runs/<run>/@arrival-<ordinal>.output`.
pub(crate) struct Persistence {
    pub(crate) sink: Box<dyn OutputSink>,
    pub(crate) sessions_root: Option<String>,
}

/// An arrival artifact captured before routing can change the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Captured {
    pub(crate) dir: String,
    pub(crate) path: String,
    pub(crate) relpath: String,
    pub(crate) bytes: Vec<u8>,
}

/// Lua's `gsub("[^%w%._%-]+", "-")` with the dashes trimmed from both ends.
fn safe_segment(value: &str, fallback: &str) -> String {
    let mut segment = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
            segment.push(character);
        } else if !segment.ends_with('-') {
            segment.push('-');
        }
    }
    let trimmed = segment.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn output_text(output: &Map<String, Value>) -> Vec<u8> {
    match output.get("text") {
        Some(Value::String(text)) => text.clone().into_bytes(),
        _ => Value::Object(output.clone()).to_string().into_bytes(),
    }
}

/// The artifact one output arrival is written to, or `None` without a
/// sessions root, session or ids.
pub(crate) fn capture(
    sessions_root: Option<&str>,
    run_id: &str,
    session_id: Option<&str>,
    node_id: &str,
    output: &Map<String, Value>,
    ordinal: u64,
) -> Option<Captured> {
    let root = sessions_root.filter(|root| !root.is_empty())?;
    let session_id = session_id.filter(|session| !session.is_empty())?;
    if run_id.is_empty() || node_id.is_empty() {
        return None;
    }
    // The run directory is keyed by run id: concurrent runs of one program
    // share a name, never an id.
    let run_segment = safe_segment(run_id, &safe_segment(run_id, "run"));
    let relpath = format!("runs/{run_segment}/@arrival-{ordinal}.output");
    Some(Captured {
        dir: format!("{root}/{session_id}/mag/runs/{run_segment}"),
        path: format!("{root}/{session_id}/mag/{relpath}"),
        relpath,
        bytes: output_text(output),
    })
}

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
    pub(crate) last_output_path: Option<String>,
    pub(crate) last_output_ordinal: u64,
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
/// uses it for run-stamped observations, bus envelopes, arrival artifacts and
/// collection numbers.
#[derive(Clone)]
pub(crate) struct RunServices {
    pub(crate) state: Rc<RefCell<RunState>>,
    pub(crate) outbox: Rc<Outbox>,
    pub(crate) persistence: Rc<RefCell<Option<Persistence>>>,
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

    /// An observation event the work host emitted. A written arrival
    /// artifact of deferred feedback becomes the run's output evidence when
    /// it is the newest one, as an eagerly persisted arrival does.
    pub(crate) fn host_event(&self, event: Map<String, Value>) {
        if event.get("kind").and_then(Value::as_str) == Some("mag.arrival_artifact")
            && event.get("status").and_then(Value::as_str) == Some("written")
        {
            if let (Some(path), Some(ordinal)) = (
                event.get("output_path").and_then(Value::as_str),
                event.get("ordinal").and_then(Value::as_u64),
            ) {
                let mut state = self.state.borrow_mut();
                if ordinal >= state.last_output_ordinal {
                    state.last_output_ordinal = ordinal;
                    state.last_output_path = Some(path.to_owned());
                }
            }
        }
        self.observe(event);
    }

    /// Puts an envelope on the bus with the run id and no stamp.
    pub(crate) fn bus(&self, mut envelope: Map<String, Value>) {
        let run_id = self.state.borrow().run_id.clone();
        envelope.insert("run_id".into(), json!(run_id));
        self.outbox.queue.borrow_mut().push(envelope);
    }

    /// Captures one output arrival of `node_id` without writing it.
    pub(crate) fn capture(
        &self,
        node_id: &str,
        output: &Map<String, Value>,
        ordinal: u64,
    ) -> Option<Captured> {
        let persistence = self.persistence.borrow();
        let persistence = persistence.as_ref()?;
        let state = self.state.borrow();
        capture(
            persistence.sessions_root.as_deref(),
            &state.run_id,
            state.session_id.as_deref(),
            node_id,
            output,
            ordinal,
        )
    }

    /// Writes a captured artifact and returns `{output_path, output_relpath}`.
    /// The newest ordinal written becomes the run's output evidence.
    pub(crate) fn persist_captured(
        &self,
        captured: &Captured,
        ordinal: u64,
        atomic: bool,
    ) -> Result<Value, String> {
        {
            let mut persistence = self.persistence.borrow_mut();
            let Some(persistence) = persistence.as_mut() else {
                return Err("unavailable".into());
            };
            if !persistence.sink.mkdir_p(&captured.dir) {
                return Err("directory_failed".into());
            }
            persistence
                .sink
                .write_new(&captured.path, &captured.bytes, atomic)?;
        }
        let mut state = self.state.borrow_mut();
        if ordinal >= state.last_output_ordinal {
            state.last_output_ordinal = ordinal;
            state.last_output_path = Some(captured.path.clone());
        }
        Ok(json!({"output_path": captured.path, "output_relpath": captured.relpath}))
    }

    /// Captures and writes one output arrival; `None` when nothing was
    /// written.
    pub(crate) fn persist_output(
        &self,
        node_id: &str,
        output: &Map<String, Value>,
        ordinal: u64,
    ) -> Option<Value> {
        let captured = self.capture(node_id, output, ordinal)?;
        self.persist_captured(&captured, ordinal, false).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_keep_safe_characters_and_collapse_the_rest() {
        assert_eq!(safe_segment("run/A b", "run"), "run-A-b");
        assert_eq!(safe_segment("--x--", "run"), "x");
        assert_eq!(safe_segment("///", "run"), "run");
        assert_eq!(safe_segment("café.v1", "run"), "caf-.v1");
    }
}
