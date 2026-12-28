//! Exercise the same conversation and retry budget through each wiring of the review workflow.
use serde_json::{json, Value};

use crate::program::{compile, inputs, module_roots, repository, Event};
use crate::stage::{dispatched, Stage, ASKED, EXEC, SHELL};

const VARIANTS: [&str; 3] = ["explicit", "inferred", "hierarchical"];

struct Trial {
    host: Stage,
    conversation: Option<Value>,
    answers: Vec<String>,
}

impl Trial {
    fn new(name: &str, limit: Option<u32>) -> Self {
        let dir = repository().join("examples/nefor-agent/mag/review");
        let source = if let Some(limit) = limit {
            format!("import review.{name}.{{run}}\nimport nefor.{{compile_graph}}\nimport review.steps.{{example}}\ncompile_graph(run(assoc(example, \"retries\", {limit})))")
        } else {
            std::fs::read_to_string(dir.join(format!("{name}.mag"))).unwrap()
        };
        let program = mag::compile(
            mag::CompileRequest {
                source: &source,
                source_dir: &dir,
                inputs: inputs(),
                module_roots: &module_roots(),
                options: mag::CompilerOptions::default(),
            },
            None,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        let host = Stage::new();
        host.execute("test", "review", &program, json!({
            "model_snapshot": {"profiles": {"current": {"provider":"mock-provider", "model":"mock-model"}}}
        })).unwrap();
        Self {
            host,
            conversation: None,
            answers: Vec::new(),
        }
    }

    fn requests(&self) -> Vec<Event> {
        self.host
            .drain()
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
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        assert!(prompt.contains(self.answers.last().unwrap()));
        answer_review(&self.host, &request, verdict);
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

fn answer_review(host: &Stage, request: &Event, verdict: Value) {
    let prompt = request["messages"][0]["content"].as_str().unwrap();
    let path = prompt
        .lines()
        .map(|line| std::path::Path::new(line.trim()))
        .find(|path| path.ends_with("answer.json"))
        .unwrap();
    assert!(path.starts_with(host.data.path().join("review")));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, verdict.to_string()).unwrap();
    host.say(request, "Review complete");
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
        run.implement(
            objection("Reflect", "a missing test"),
            "I fixed it. Submit for another review.",
        );
        run.finish(json!({"constructor":"Stuck","value":"I fixed it. Submit for another review."}));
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

#[test]
fn a_composed_lens_preserves_the_rest_of_the_job() {
    let laws = compile(
        r#"
import nefor.{Timeout}
import nefor.lens as lens
import review.inferred as loop
import review.steps.{example}
let focus = lens.compose(loop.test, loop.timeout)
let before = lens.get(focus, example)
let short = Timeout.Seconds(10)
let changed = lens.set(focus, short, example)
let longer = lens.modify(focus, |limit| => match limit {
  case Minutes(n) => Timeout.Minutes(int_mul(n, 2)),
  case _ => limit,
}, example)
artifact([
  (=)(lens.set(focus, before, example), example),
  (=)(lens.get(focus, changed), short),
  (=)(lens.set(focus, before, changed), lens.set(focus, before, example)),
  (=)(longer, lens.set(focus, Timeout.Minutes(40), example)),
])
"#,
    )
    .unwrap();
    assert_eq!(laws, json!([true, true, true, true]));
}

#[test]
fn lens_operators_apply_nested_edits_in_order() {
    let limits = compile(
        r#"
import nefor.{Timeout}
import nefor.lens.{%, ^@, @~, %~, &}
import review.inferred as loop
import review.steps.{example}
let original = loop.recipe(example)
let duration = loop.job % loop.test % loop.timeout
let longer = original & (duration %~ |limit| => match limit {
  case Minutes(n) => Timeout.Minutes(int_mul(n, 2)),
  case _ => limit,
})
let short = longer & (duration @~ Timeout.Seconds(10)) & (duration %~ |limit| => match limit {
  case Seconds(n) => Timeout.Seconds(int_mul(n, 2)),
  case _ => limit,
})
artifact([original ^@ duration, longer ^@ loop.test_timeout, short ^@ duration])
"#,
    )
    .unwrap();
    assert_eq!(
        limits,
        json!([
            {"constructor":"Minutes","value":20},
            {"constructor":"Minutes","value":40},
            {"constructor":"Seconds","value":20},
        ])
    );
}

#[test]
fn replacing_a_reviewer_requires_both_of_its_port_types() {
    for wrong in ["TextAnswer", "Reviewed"] {
        let error = compile(&format!(
            r#"
import nefor.{{TextAnswer, compile_graph, identity}}
import nefor.lens as lens
import review.inferred as loop
import review.steps.{{Reviewed, example}}
let changed = lens.set(loop.reviewer, identity<{wrong}>("wrong"), loop.recipe(example))
compile_graph(loop.build("work", changed))
"#
        ))
        .unwrap_err();
        assert!(error.contains("lens.set"), "{error}");
    }
}

#[test]
fn two_recipes_keep_their_own_reviewers() {
    let graph = compile(
        r#"
import nefor.{compile_graph, sequence}
import nefor.lens as lens
import review.inferred as loop
import review.steps.{example, review_with}
let original = loop.recipe(example)
let custom = lens.set(loop.reviewer, review_with("Review tests."), original)
compile_graph(sequence([loop.build("normal", original), loop.build("quick", custom)]))
"#,
    )
    .unwrap();
    let actors = graph["program"]["actors"].as_array().unwrap();
    let reviewer = |instructions: &str| {
        actors
            .iter()
            .find(|actor| actor["params"]["value"]["system"] == instructions)
            .unwrap()["id"]
            .as_str()
            .unwrap()
    };
    assert_ne!(
        reviewer("Review the patch. Approve or explain the changes needed."),
        reviewer("Review tests.")
    );
}

#[test]
fn a_replacement_reviewer_can_approve_a_shorter_check() {
    let mut run = Trial::new("custom", None);
    run.implement(task(), "quiet patch");
    run.review(json!({"constructor":"Approved","value":null}));
    let step = run.next(SHELL);
    assert_eq!(step["params"]["timeout"]["milliseconds"], 10_000);
    assert!(run.host.finish_shell(
        &step,
        &json!({"stdout":"ok", "stderr":"", "termination":{"kind":"code","code":0}})
    ));
    run.finish(json!({
        "constructor":"Done",
        "value":{"stdout":"ok", "stderr":"", "termination":{"constructor":"ProcessExited","value":{"code":0}}}
    }));
}

#[test]
fn independent_review_runs_keep_their_own_conversations_and_results() {
    let graph = compile(
        r#"
import nefor.{compile_graph, sequence, node_named}
import review.inferred.{run}
import review.steps.{example}
compile_graph(sequence(map(|id| => node_named(id, run(example)), ["a", "b"])))
"#,
    )
    .unwrap();
    let host = Stage::new();
    host.execute("test", "review", &graph, json!({
        "model_snapshot": {"profiles": {"current": {"provider":"mock-provider", "model":"mock-model"}}}
    })).unwrap();
    let requests = |kind: &str| {
        let mut events: Vec<_> = host
            .drain()
            .into_iter()
            .filter(|e| e["kind"] == kind)
            .collect();
        assert_eq!(events.len(), 2, "{kind}");
        if kind == ASKED {
            events.sort_by_key(|e| e["conversation_id"].to_string());
            assert_ne!(events[0]["conversation_id"], events[1]["conversation_id"]);
        }
        events
    };
    let implementers = requests(ASKED);
    host.say(&implementers[1], "second patch");
    host.say(&implementers[0], "first patch");
    let reviewers = requests(ASKED);
    for (reviewer, expected) in reviewers.iter().zip(["first patch", "second patch"]) {
        let prompt = reviewer["messages"][0]["content"].as_str().unwrap();
        assert!(prompt.contains(expected), "{prompt}");
        answer_review(
            &host,
            reviewer,
            json!({"constructor":"Approved","value":null}),
        );
    }
    for step in requests(SHELL).iter().rev() {
        let id = step["node_id"].as_str().unwrap();
        assert!(host.finish_shell(
            step,
            &json!({
                "stdout":id, "stderr":"", "termination":{"kind":"code","code":0}
            })
        ));
    }
    host.drain();
    let reports = host.result("review")["value"].clone();
    assert_eq!(reports[0]["value"]["stdout"], "a/work/test/checks");
    assert_eq!(reports[1]["value"]["stdout"], "b/work/test/checks");
}
