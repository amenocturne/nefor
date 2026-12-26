//! Exercise the same conversation and retry budget through each wiring of the review workflow.
use mlua::{Function, LuaSerdeExt};
use serde_json::{json, Value};

use crate::program::{answer, inputs, module_roots, repository, Event};
use crate::stage::{dispatched, Stage, ASKED, EXEC, SHELL};

const VARIANTS: [&str; 3] = ["explicit", "inferred", "hierarchical"];

struct Trial {
    host: Stage,
    phase: Function,
    conversation: Option<Value>,
    answers: Vec<String>,
}

impl Trial {
    fn new(name: &str, limit: Option<u32>) -> Self {
        let dir = repository().join("examples/nefor-agent/tests/derive");
        let mut roots = module_roots().to_vec();
        roots.push(dir.join("lib"));
        let source = if let Some(limit) = limit {
            format!("import {name}.{{run}}\nimport nefor.{{compile_graph}}\ncompile_graph(run({limit}))")
        } else {
            std::fs::read_to_string(dir.join(format!("{name}.mag"))).unwrap()
        };
        let program = mag::compile(
            mag::CompileRequest {
                source: &source,
                source_dir: &dir,
                inputs: inputs(),
                module_roots: &roots,
                options: mag::CompilerOptions::default(),
            },
            None,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        let host = Stage::new();
        let phase = host
            .nodes
            .lua
            .load(include_str!("phase.lua"))
            .eval()
            .unwrap();
        host.start("review", &program);
        Self {
            host,
            phase,
            conversation: None,
            answers: Vec::new(),
        }
    }

    fn requests(&self) -> Vec<Event> {
        let lua = &self.host.nodes.lua;
        self.host
            .drain_with(|event| {
                assert_eq!(event["node_id"], "phase");
                let input = lua.to_value(&event["input"]).unwrap();
                let output = self.phase.call::<mlua::Value>(input).unwrap();
                answer(event, "stub.Out", lua.from_value(output).unwrap())
            })
            .into_iter()
            .filter(|e| dispatched(e) || e["kind"] == SHELL || e["kind"] == EXEC)
            .collect()
    }

    fn next(&self, kind: &str) -> Event {
        let mut requests = self.requests();
        assert_eq!(requests.len(), 1, "expected {kind}, got {requests:?}");
        let event = requests.pop().unwrap();
        assert_eq!(event["kind"], kind);
        event
    }

    fn implement(&mut self, work: Value, text: &str) {
        let request = self.next(ASKED);
        let id = &request["conversation_id"];
        assert!(id.as_str().unwrap().contains("implementer"));
        assert_eq!(self.conversation.get_or_insert_with(|| id.clone()), id);
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        let task: Value = serde_json::from_str(prompt).unwrap_or_else(|e| panic!("{e}: {prompt}"));
        assert_eq!(task["value"], work);
        let history: Vec<_> = request["conversation"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        assert_eq!(history, self.answers);
        self.host.say(&request, text);
        self.answers.push(text.to_owned());
    }

    fn review(&self, verdict: Value) {
        let request = self.next(ASKED);
        assert!(request["conversation_id"]
            .as_str()
            .unwrap()
            .contains("reviewer"));
        let path = self.host.data.path().join("review/reviewer/answer.json");
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        assert!(prompt.contains(self.answers.last().unwrap()));
        assert!(prompt.contains(path.to_str().unwrap()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, verdict.to_string()).unwrap();
        self.host.say(&request, "Review complete");
    }

    fn check(&self, code: u32, stderr: &str) -> Value {
        self.review(json!({"constructor":"Approved","value":null}));
        let step = self.next(SHELL);
        assert_eq!(step["params"]["script"], "cargo test");
        assert!(self.host.finish_shell(
            &step,
            &json!({
                "stdout":"tested", "stderr":stderr, "termination":{"kind":"code","code":code}
            })
        ));
        json!({"stdout":"tested", "stderr":stderr, "termination":{"constructor":"ProcessExited","value":{"code":code}}})
    }

    fn finish(&self, report: Value) {
        let extra = self.requests();
        assert!(extra.is_empty(), "unexpected requests: {extra:?}");
        assert_eq!(self.host.result("review")["value"], report);
    }
}

fn task() -> Value {
    json!({"constructor":"Task","value":{"task":"Add a quiet option."}})
}

fn changes(reason: &str) -> Value {
    json!({"constructor":"Changes","value":reason})
}

fn objection(work: &str, reason: &str) -> Value {
    json!({"constructor":work,"value":{"constructor":"Objection","value":reason}})
}

fn checks_failed(work: &str, details: Value) -> Value {
    json!({"constructor":work,"value":{"constructor":"ChecksFailed","value":details}})
}

#[test]
fn feedback_shares_one_budget_and_one_implementer() {
    for name in VARIANTS {
        let mut run = Trial::new(name, None);
        run.implement(task(), "patch one");
        run.review(changes("reason one"));
        run.implement(objection("Revise", "reason one"), "patch two");
        let details = run.check(1, "reason two");
        run.implement(checks_failed("Revise", details), "patch three");
        run.review(changes("reason three"));
        run.implement(objection("Revise", "reason three"), "patch four");
        let last = run.check(2, "reason four");
        run.implement(checks_failed("Reflect", last), "report");
        run.finish(json!({"constructor":"Stuck","value":"report"}));
    }
}

#[test]
fn checks_can_pass_after_both_kinds_of_feedback() {
    for name in VARIANTS {
        let mut run = Trial::new(name, Some(2));
        run.implement(task(), "first patch");
        run.review(changes("missing flag"));
        run.implement(objection("Revise", "missing flag"), "with flag");
        let failed = run.check(1, "still noisy");
        run.implement(checks_failed("Revise", failed), "quiet");
        let passed = run.check(0, "");
        run.finish(json!({"constructor":"Done","value":passed}));
    }
}

#[test]
fn no_retries_leaves_one_explanation() {
    for name in VARIANTS {
        let mut run = Trial::new(name, Some(0));
        run.implement(task(), "patch");
        run.review(changes("a missing test"));
        run.implement(objection("Reflect", "a missing test"), "cannot proceed");
        run.finish(json!({"constructor":"Stuck","value":"cannot proceed"}));
    }
}

fn fail_agent(run: &Trial, agent: &str) {
    let request = run.next(ASKED);
    assert!(request["conversation_id"].as_str().unwrap().contains(agent));
    assert!(run
        .host
        .provider_says(&request, "failed", json!("out of credits")));
    run.finish(json!({
        "constructor": "AgentFailed",
        "value": {
            "constructor": "Failed",
            "value": {"code":"provider_failed", "message":"out of credits"}
        }
    }));
}

#[test]
fn a_failed_implementer_ends_the_workflow() {
    for name in VARIANTS {
        fail_agent(&Trial::new(name, None), "implementer");
    }
}

#[test]
fn a_failed_review_does_not_request_changes_or_run_checks() {
    for name in VARIANTS {
        let mut run = Trial::new(name, None);
        run.implement(task(), "patch");
        fail_agent(&run, "reviewer");
    }
}
