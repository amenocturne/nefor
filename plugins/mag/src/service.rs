//! What this program does with each message it hears: it compiles workflows, runs
//! them, and passes tool calls on.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::check::checked_program;
use crate::compile::{Compiled, Job, Refusal};
use crate::execute::{apply_overlay, read_about};
use crate::host_ports::HostPorts;
use crate::lines::Lines;
use crate::nodes::NodeTypes;
use crate::program::{read_delta, Program};
use crate::run::{Outcome, Run};
use crate::schema;
use crate::tools::{text, Body, ToolCalls};

/// A message, and the actor that sent it.
#[derive(Debug, Deserialize)]
pub(crate) struct Message {
    from: String,
    body: Body,
}

#[derive(Debug)]
pub(crate) struct Service {
    types: Arc<NodeTypes>,
    tools: ToolCalls,
    compiler: Sender<Job>,
    /// The programs compiled with `keep`, by their hash.
    kept: HashMap<String, Arc<Program>>,
    runs: BTreeMap<String, LiveRun>,
    runs_begun: u64,
    /// What is still to be written out.
    pub(crate) lines: Lines,
}

#[derive(Debug)]
struct LiveRun {
    run: Run,
    /// The id of the request that started it.
    request_id: Option<String>,
    started_at: Instant,
}

impl Service {
    pub(crate) fn new(types: Arc<NodeTypes>, tools: ToolCalls, compiler: Sender<Job>) -> Self {
        Self {
            types,
            tools,
            compiler,
            kept: HashMap::new(),
            runs: BTreeMap::new(),
            runs_begun: 0,
            lines: Lines::default(),
        }
    }

    pub(crate) fn say_hello(&mut self) {
        self.lines.say(&json!({
            "kind": "mag.hello",
            "version": env!("CARGO_PKG_VERSION"),
            "kernel": "mag-kernel",
            "factories": self.types.names(),
            "factory_contracts": self.types.contracts(),
            "factory_approvals": self.types.approvals(),
        }));
    }

    pub(crate) fn hear(&mut self, Message { from, body }: &Message) {
        let Some(kind) = text(body, "kind") else {
            return;
        };
        let id = text(body, "id");
        let run_id = text(body, "run_id").unwrap_or_default();
        match kind {
            "mag.ping" => self.reply(id, "mag.pong", json!({})),
            "mag.schema" => self.lines.say(&schema::answer(body)),
            "mag.load" => self.compile(id, Job::load(body)),
            "mag.build" => self.compile(id, Job::build(body)),
            "mag.execute" => {
                if let Err(error) = self.execute(from, body) {
                    self.refuse(id, &error);
                }
            }
            "mag.kill_run" => self.end_run(run_id, Outcome::Killed),
            "mag.kill_all_runs" => {
                for run_id in self.runs.keys().cloned().collect::<Vec<_>>() {
                    self.end_run(&run_id, Outcome::Killed);
                }
            }
            "mag.interrupt_run" if body.get("terminate") == Some(&json!(true)) => {
                self.end_run(run_id, Outcome::Failed("interrupted by user".into()));
            }
            "mag.interrupt_run" => self.step(run_id, Run::interrupt),
            "graph.node.done" => self.step(run_id, |run| run.answer(body)),
            "mag.signal_node" => self.step(run_id, |run| run.signal(body)),
            "mag.host.input" => self.host_input(body),
            "mag.deferred_reply" => self.deferred_reply(run_id, body),
            "mag.resume_actor" => self.resume_actor(run_id, body),
            "mag.apply" => self.apply(body),
            "tool.invoke" => self.tools.invoke(body, &mut self.lines),
            "tool.cancel" => self.tools.cancel(body, &mut self.lines),
            _ if body.contains_key("file_approval_id") => {
                self.tools.preparing(from, kind, body, &mut self.lines);
            }
            "tool.file_allowed" => self.tools.allowed(from, body, &mut self.lines),
            "tool.result" => self.tools.result(from, body),
            "mag.tool_dependency_lost" => {
                if let Some(actor) = text(body, "dependency") {
                    self.tools.lost(actor, &mut self.lines);
                }
            }
            _ => {}
        }
    }

    /// Answers the request `id`, if it has one.
    fn reply(&mut self, id: Option<&str>, kind: &str, fields: impl Serialize) {
        #[derive(Serialize)]
        struct Reply<'a, T> {
            kind: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            in_reply_to: Option<&'a str>,
            #[serde(flatten)]
            fields: T,
        }
        self.lines.say(&Reply {
            kind,
            in_reply_to: id,
            fields,
        });
    }

    fn refuse(&mut self, id: Option<&str>, error: &str) {
        self.reply(id, "mag.error", json!({"message": error}));
    }

    fn compile(&mut self, id: Option<&str>, job: Result<Job, String>) {
        match job {
            // The compiler ends only with the program.
            Ok(job) => drop(self.compiler.send(job)),
            Err(error) => self.refuse(id, &error),
        }
    }

    /// Answers a request to compile.
    pub(crate) fn loaded(&mut self, Compiled { job, result }: Compiled) {
        let id = job.id.as_deref();
        let workflow = match result {
            Ok(workflow) => workflow,
            Err(Refusal::Reason(error)) => return self.refuse(id, &error),
            Err(Refusal::Compiler(error)) => {
                let mut fields = json!({"message": error.to_string()});
                if let mag::error::MagError::Syntax(diagnostic) = &error {
                    fields["diagnostic"] = json!(diagnostic);
                }
                return self.reply(id, "mag.error", fields);
            }
        };
        let mut loaded = json!({"hash": workflow.hash});
        match workflow.program.filter(|_| job.keep) {
            Some(program) => {
                self.kept.insert(workflow.hash, program);
            }
            None => {
                loaded["artifact"] = workflow.artifact;
                loaded["factories"] = json!(self.types.names());
                loaded["factory_contracts"] = self.types.contracts();
                loaded["factory_approvals"] = self.types.approvals();
            }
        }
        if let Some(build) = workflow.build {
            loaded["build"] = build;
        }
        self.reply(id, "mag.loaded", loaded);
    }

    /// Starts a run. It is answered when that ends, or at once when it cannot start.
    fn execute(&mut self, from: &str, body: &Body) -> Result<(), String> {
        let mut program = self.program_of(body)?;
        if let Some(overlay) = body.get("params_overlay").and_then(Value::as_object) {
            apply_overlay(from, Arc::make_mut(&mut program), overlay)?;
        }
        let binding = match body.get("host_binding") {
            None => None,
            Some(Value::String(binding)) if !binding.is_empty() => Some(binding.as_str()),
            Some(_) => return Err("host_binding must be a non-empty string".into()),
        };
        let host_ports = HostPorts::bind(&program.initial, binding)?;
        let scope = format!("r{}", self.runs_begun + 1);
        let about = read_about(from, body, scope)?;
        let run_id = about.run_id.clone();
        if self.runs.contains_key(&run_id) {
            return Err(format!("run '{run_id}' is already live"));
        }
        self.runs_begun += 1;
        let live = LiveRun {
            started_at: Instant::now(),
            request_id: text(body, "id").map(str::to_owned),
            run: Run::start(about, &program, host_ports, self.types.clone()),
        };
        self.runs.insert(run_id.clone(), live);
        self.settle(&run_id);
        Ok(())
    }

    fn program_of(&self, body: &Body) -> Result<Arc<Program>, String> {
        match (body.get("artifact"), text(body, "kept")) {
            (Some(artifact), None) => checked_program(artifact, &self.types).map(Arc::new),
            (None, Some(hash)) => {
                let program = self.kept.get(hash).cloned();
                program.ok_or_else(|| {
                    format!("mag.execute names a program that was not kept: {hash}")
                })
            }
            _ => Err("mag.execute requires either an inline nefor.mag program envelope or the hash of a kept program".into()),
        }
    }

    /// Does something with a run, if it lives.
    fn step(&mut self, run_id: &str, step: impl FnOnce(&mut Run)) {
        if let Some(live) = self.runs.get_mut(run_id) {
            step(&mut live.run);
            self.settle(run_id);
        }
    }

    /// Says what a run has said since the last time, and ends it if it is over.
    fn settle(&mut self, run_id: &str) {
        let Some(live) = self.runs.get_mut(run_id) else {
            return;
        };
        self.lines.append(live.run.take_lines());
        if let Some(outcome) = live.run.take_outcome() {
            self.end_run(run_id, outcome);
        }
    }

    fn end_run(&mut self, run_id: &str, outcome: Outcome) {
        if let Some(live) = self.runs.remove(run_id) {
            let result = live.result(run_id, &outcome);
            self.lines.append(live.run.end(&outcome));
            self.lines.say(&result);
        }
    }

    /// Ends all runs: nobody is there any more to answer their nodes.
    pub(crate) fn close(&mut self) {
        let mut results = Vec::new();
        for (run_id, live) in std::mem::take(&mut self.runs) {
            results.push(live.result(&run_id, &Outcome::Killed));
            self.lines.append(live.run.end(&Outcome::Killed));
        }
        for result in results {
            self.lines.say(&result);
        }
        self.lines
            .say(&json!({"kind": "mag.goodbye", "reason": "stream closed"}));
    }

    /// Feeds a packet of the host into its run.
    fn host_input(&mut self, body: &Body) {
        let id = text(body, "id");
        let filled = |field| text(body, field).filter(|text| !text.is_empty());
        let (Some(_), Some(run_id), Some(session_id), Some(binding), Some(port), Some(packet)) = (
            id,
            filled("run_id"),
            filled("session_id"),
            filled("host_binding"),
            filled("port"),
            body.get("packet"),
        ) else {
            let needed =
                "mag.host.input requires id, run_id, session_id, host_binding, port and packet";
            return self.refuse(id, needed);
        };
        let taken = match self.runs.get_mut(run_id) {
            Some(live) => live.run.host_input(session_id, binding, port, packet),
            None => Err(unknown_run(run_id)),
        };
        match taken {
            Ok(()) => self.settle(run_id),
            Err(error) => {
                let rejected = json!({"run_id": run_id, "error": error});
                self.reply(id, "mag.host.rejected", rejected);
            }
        }
    }

    /// Hands the reply of a workflow to the node that waits for it, or says that none does.
    fn deferred_reply(&mut self, run_id: &str, body: &Body) {
        let Some(id) = text(body, "id") else { return };
        let taken = match (
            self.runs.get_mut(run_id),
            text(body, "node_id"),
            body.get("value"),
        ) {
            (Some(live), Some(node), Some(value)) => live.run.deferred_reply(node, value),
            _ => false,
        };
        if taken {
            self.settle(run_id);
        } else {
            self.lines
                .say(&json!({"kind": "mag.deferred_reply_received", "accepted": false, "id": id}));
        }
    }

    fn resume_actor(&mut self, run_id: &str, body: &Body) {
        let actor = text(body, "actor_id").unwrap_or_default();
        let message = body.get("message").cloned().unwrap_or_default();
        let resumed = match self.runs.get_mut(run_id) {
            Some(live) => live.run.resume(actor, message),
            None => false,
        };
        if resumed {
            return self.settle(run_id);
        }
        let refused = json!({"run_id": run_id, "actor_id": actor, "accepted": false});
        self.reply(text(body, "id"), "mag.actor_resumed", refused);
    }

    /// Changes the graph of a run: the one named, or the only one there is.
    fn apply(&mut self, body: &Body) {
        let id = text(body, "id");
        let mut runs = self.runs.keys();
        let run_id = match (text(body, "run_id"), runs.next(), runs.next()) {
            (Some(run_id), ..) if self.runs.contains_key(run_id) => Ok(run_id.to_owned()),
            (Some(run_id), ..) => Err(format!("run '{run_id}' is not live")),
            (None, Some(only), None) => Ok(only.clone()),
            (None, None, _) => Err("no live run".into()),
            (None, ..) => Err("several runs are live, so name one with run_id".into()),
        };
        let run_id = match run_id {
            Ok(run_id) => run_id,
            Err(error) => {
                let error = format!("mag.apply rejected: {error}");
                return self.reply(id, "mag.applied", json!({"ok": false, "error": error}));
            }
        };
        let delta = match read_delta(body.get("artifact").unwrap_or(&Value::Null)) {
            Ok(delta) => delta,
            Err(error) => return self.refuse(id, &error),
        };
        let Some(live) = self.runs.get_mut(&run_id) else {
            return;
        };
        let applied = match live.run.apply(&delta) {
            Ok(()) => json!({"ok": true}),
            Err(error) => json!({"ok": false, "error": error}),
        };
        self.lines.append(live.run.take_lines());
        self.reply(id, "mag.applied", applied);
        self.settle(&run_id);
    }
}

impl LiveRun {
    /// The answer to the request that started it.
    fn result(&self, run_id: &str, outcome: &Outcome) -> Value {
        let mut result = json!({"kind": "mag.run_result"});
        if let Some(id) = &self.request_id {
            result["in_reply_to"] = json!(id);
        }
        let status = match outcome {
            Outcome::Completed(_) => "completed",
            Outcome::Failed(_) => "failed",
            Outcome::Killed => "killed",
        };
        result["run_id"] = json!(run_id);
        result["status"] = json!(status);
        result["duration_ms"] = json!(self.started_at.elapsed().as_millis() as u64);
        match outcome {
            Outcome::Completed(value) => result["result"] = value.clone(),
            Outcome::Failed(error) => result["error"] = json!(error),
            Outcome::Killed => {}
        }
        result
    }
}

fn unknown_run(run_id: &str) -> String {
    format!("unknown run '{run_id}' (not begun, or already ended)")
}
