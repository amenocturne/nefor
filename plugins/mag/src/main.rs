//! The runtime of MAG workflows: it compiles them, runs their graphs, and passes the
//! tool calls of their nodes on.
//!
//! It reads `{ "from", "body" }` lines, the messages of the bus that are for it, and
//! writes the bodies of its own. The first line is `{"ready":true}`, the second
//! `mag.hello` with the node types.
//!
//! The runs are one state machine, so everything is done in turn, in the main
//! thread. Only reading the input and compiling have threads of their own.

mod arrival;
mod check;
mod compile;
mod error;
mod execute;
mod graph;
mod host_ports;
mod lines;
mod nodes;
mod operation;
mod program;
mod run;
mod schema;
mod service;
mod structural;
mod tools;
mod transform;
mod types;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread;

use clap::Parser;
use serde_json::json;

use compile::Compiled;
use error::MagError;
use lines::Lines;
use nodes::NodeTypes;
use service::{Message, Service};
use tools::ToolCalls;

#[derive(Debug, Parser)]
#[command(
    name = "mag-plugin",
    about = "Compiles and runs MAG workflows over JSON lines."
)]
struct Config {
    /// The declarations of the config's node types, as JSON.
    #[arg(long)]
    nodes: PathBuf,

    /// The actor that decides which tool calls may run.
    #[arg(long, default_value = "tool-gate")]
    tool_gate: String,

    /// The actor that reads and writes files. Calls for that go to it once they are allowed.
    #[arg(long)]
    file_tool_source: Option<String>,
}

/// What the main thread waits for.
#[derive(Debug)]
pub(crate) enum Event {
    Heard(Message),
    Compiled(Box<Compiled>),
    InputFailed(std::io::Error),
    InputClosed,
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    end_with_any_thread();

    if let Err(error) = run(Config::parse()) {
        eprintln!("mag: {error}");
        std::process::exit(1);
    }
}

/// Makes a panic in one thread end the program: the main one would wait for it forever.
fn end_with_any_thread() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::exit(101);
    }));
}

fn run(config: Config) -> Result<(), MagError> {
    let types = Arc::new(read_node_types(&config.nodes)?);
    let (events, next_event) = channel();
    let input = events.clone();
    thread::spawn(move || read_input(&input));
    let compiler = compile::start(types.clone(), events).map_err(MagError::Thread)?;
    let tools = ToolCalls::new(config.tool_gate, config.file_tool_source);
    let mut service = Service::new(types, tools, compiler);
    service.lines.say(&json!({"ready": true}));
    service.say_hello();
    write(&mut service.lines)?;

    for event in next_event {
        match event {
            Event::Heard(message) => service.hear(&message),
            Event::Compiled(compiled) => service.loaded(*compiled),
            Event::InputFailed(error) => return Err(MagError::Input(error)),
            Event::InputClosed => break,
        }
        write(&mut service.lines)?;
    }
    service.close();
    write(&mut service.lines)
}

fn read_node_types(path: &PathBuf) -> Result<NodeTypes, MagError> {
    let failed = |reason: String| MagError::Nodes {
        path: path.display().to_string(),
        reason,
    };
    let json = std::fs::read_to_string(path).map_err(|error| failed(error.to_string()))?;
    NodeTypes::read(&json).map_err(failed)
}

/// Writes out what is there to say.
fn write(lines: &mut Lines) -> Result<(), MagError> {
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&lines.take())
        .and_then(|()| stdout.flush())
        .map_err(MagError::Output)
}

/// Passes on each message of the input. A line that is none is skipped.
fn read_input(events: &Sender<Event>) {
    for line in std::io::stdin().lock().lines() {
        let event = match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => match serde_json::from_str(&line) {
                Ok(message) => Event::Heard(message),
                Err(error) => {
                    let line: String = line.chars().take(200).collect();
                    tracing::warn!(%error, line, "skipped a line that is not a message");
                    continue;
                }
            },
            Err(error) => Event::InputFailed(error),
        };
        if events.send(event).is_err() {
            return;
        }
    }
    // The program ends whether this gets there or not.
    let _ = events.send(Event::InputClosed);
}
