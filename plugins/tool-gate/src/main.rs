//! tool-gate: decides whether a tool call runs.
//!
//! A JSON-lines program between the agents that call tools and the sources
//! that run them. It reads one bus message per line, `{"from", "body"}`, and
//! writes one message body per line. Its actor
//! (`libs.compositors.tools.gate_spec`) carries both to and from the bus.
//!
//! ```text
//! source  tools.advertise ─▶ [registry] ─▶ tool.register           what can be called
//! caller  tool.invoke ─────▶ [calls] ────▶ <source>.tool.prepare   what does this call mean?
//! source  tool.prepared ───▶ [policy] ─┬─▶ <source>.tool.invoke    it runs
//!                                      ├─▶ chat.tool.permission_request
//!                                      │     tool.permission_response decides
//!                                      └─▶ tool.result {error}     it does not run
//! source  tool.result ─────▶ [calls] ────▶ tool.result             under the caller's id
//! ```
//!
//! The README describes the messages.

mod calls;
mod messages;
mod policy;
mod registry;
mod senders;

use std::io::{BufRead, Write};

use serde_json::{json, Value};

use calls::Calls;
use messages::text;
use policy::Mode;
use registry::Registry;
use senders::{Check, Senders};

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let gate = Gate::new(calls_from_args());
    if let Err(error) = run(gate, std::io::stdin().lock(), std::io::stdout().lock()) {
        eprintln!("tool-gate: {error}");
        std::process::exit(1);
    }
}

fn calls_from_args() -> Calls {
    use clap::{Arg, ArgAction, Command};
    let mut args = Command::new("tool-gate")
        .arg(
            Arg::new("deny")
                .long("deny")
                .action(ArgAction::Append)
                .help("Deny every call of <tool>, whatever the tool says."),
        )
        .arg(
            Arg::new("file-tool-source")
                .long("file-tool-source")
                .help("The source whose approved file calls MAG starts itself."),
        )
        .get_matches();
    Calls::new(
        args.remove_many("deny").into_iter().flatten().collect(),
        args.remove_one("file-tool-source"),
    )
}

fn run(mut gate: Gate, input: impl BufRead, mut out: impl Write) -> std::io::Result<()> {
    writeln!(out, "{}", json!({ "ready": true }))?;
    writeln!(out, "{}", gate.mode_changed())?;
    let read = answer_lines(&mut gate, input, &mut out);
    for body in gate.calls.abandon() {
        writeln!(out, "{body}")?;
    }
    read
}

/// Reads until the input closes. Nothing here waits for anything but the next
/// line: whatever takes time happens in a source, or with the person asked.
fn answer_lines(gate: &mut Gate, input: impl BufRead, out: &mut impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        let message: Value = serde_json::from_str(&line).unwrap_or_default();
        let (Some(from), Some(body)) = (text(&message, "from"), message.get("body")) else {
            tracing::warn!(line = %line.chars().take(200).collect::<String>(),
                "ignoring a line that is not {{\"from\": string, \"body\": object}}");
            continue;
        };
        for body in gate.receive(from, body) {
            writeln!(out, "{body}")?;
        }
    }
    Ok(())
}

struct Gate {
    mode: Mode,
    registry: Registry,
    calls: Calls,
    senders: Senders,
}

impl Gate {
    fn new(calls: Calls) -> Self {
        Self {
            mode: Mode::Safe,
            registry: Registry::default(),
            calls,
            senders: Senders::default(),
        }
    }

    /// What one message makes the gate say.
    fn receive(&mut self, from: &str, body: &Value) -> Vec<Value> {
        match self.senders.check(from, body, &self.calls) {
            Check::Passed => {}
            Check::Ignored => return Vec::new(),
            Check::Refused(answer) => return vec![answer],
        }
        match (text(body, "kind").unwrap_or_default(), text(body, "id")) {
            ("tool-gate.tools.advertise", _) => self.registry.advertise(body).into_iter().collect(),
            ("tool-gate.set_mode", _) => self.set_mode(body),
            ("tool-gate.tool.invoke", Some(id)) => {
                self.calls.invoke(id, body, &self.registry, self.mode)
            }
            ("tool-gate.tool.cancel", Some(id)) => self.calls.cancel(id),
            ("tool.prepared", Some(id)) => self.calls.prepared(id, body, self.mode),
            ("tool.permission_response", Some(id)) => self.calls.answered(id, body),
            ("tool.stream", Some(id)) => self.calls.stream(id, body),
            ("tool.result", Some(id)) => self.calls.result(id, body),
            ("tool.file_source_lost", _) => self.calls.source_lost(body),
            _ => Vec::new(),
        }
    }

    fn set_mode(&mut self, body: &Value) -> Vec<Value> {
        let Some(mode) = text(body, "mode").and_then(Mode::parse) else {
            tracing::warn!(mode = %body["mode"], "tool-gate.set_mode expects safe, auto or yolo");
            return Vec::new();
        };
        self.mode = mode;
        vec![self.mode_changed()]
    }

    /// Also said at the start, for whoever shows the mode.
    fn mode_changed(&self) -> Value {
        json!({ "kind": "tool-gate.mode_changed", "mode": self.mode.as_str() })
    }
}

#[cfg(test)]
mod tests;
