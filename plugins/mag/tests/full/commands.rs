use serde_json::{json, Value};

use crate::program::{answer, answer_to, compile, Event, Mag};
use crate::stage::{dispatched, mag, shell_step, Stage, EXEC, SHELL};

/// Starts a program that does the one thing `expression` says.
fn start(host: &Stage, run: &str, expression: &str) -> Vec<Event> {
    host.start(run, &program(host, expression));
    host.drain()
}

fn program(host: &Mag, expression: &str) -> Value {
    let source = format!(
        r#"import nefor.artifact.{{}}
    import nefor.contracts.{{}}
    import nefor.graph.{{}}
    import nefor.process.{{}}
    import nefor.shell.{{}}
    let start = nefor.graph.source("start", nil)
    let operation = {expression}
    let result = nefor.graph.output_for("result", operation)
    nefor.artifact.compile(|graph| => nefor.graph.add_edges(graph, [
      nefor.graph.edge(start, operation),
      nefor.graph.edge(operation, result),
    ]))
    "#
    );
    compile(host, &source).unwrap()
}

/// Runs the harmless command that a step asks for, and answers the step with its end.
fn run_command(host: &Stage, step: &Event) {
    let params = &step["params"];
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(params["script"].as_str().unwrap())
        .current_dir(params["cwd"].as_str().unwrap())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    let result = json!({
        "stdout": String::from_utf8(output.stdout).unwrap(),
        "stderr": String::from_utf8(output.stderr).unwrap(),
        "termination": {"kind": "code", "code": output.status.code().unwrap()}
    });
    assert!(host.finish_shell(step, &result));
}

/// The only step of `kind` among `events`, which has to be for this node.
fn only_step<'a>(events: &'a [Event], kind: &str, run: &str, node: &str) -> &'a Event {
    let mut steps = events.iter().filter(|event| event["kind"] == kind);
    let step = steps
        .next()
        .unwrap_or_else(|| panic!("missing {kind}: {events:#?}"));
    assert!(steps.next().is_none());
    assert_eq!(step["run_id"], run);
    assert_eq!(step["node_id"], node);
    assert!(!step["firing_id"].as_str().unwrap().is_empty());
    assert!(!events.iter().any(dispatched));
    step
}

fn count_steps(events: &[Event]) -> usize {
    events.iter().filter(|event| event["kind"] == SHELL).count()
}

#[test]
fn nefor_mag_single_command_guide_executes_without_agent() {
    let host = Stage::new();
    let guide = include_str!("../../../../mag/book/02. nefor/00. Nefor MAG in Five Minutes.md");
    let source = guide
        .split_once("\n```mag\n")
        .and_then(|(_, rest)| rest.split_once("\n```\n").map(|(source, _)| source))
        .expect("Nefor MAG in Five Minutes opens with a standalone single-command program");
    host.start("guide", &compile(&host, source).unwrap());
    let events = host.drain();
    assert_eq!(count_steps(&events), 1);
    assert!(!events.iter().any(dispatched));
    assert!(!host.has_ended("guide"));
    run_command(&host, shell_step(&events, None));
    let result = host.result("guide");
    assert_eq!(result["value"]["stdout"], "hello\n");
    assert_eq!(result["value"]["stderr"], "");
    let after = host.drain();
    assert_eq!(count_steps(&after), 0);
    assert!(!after.iter().any(dispatched));
}

#[test]
fn unit_accepting_roots_execute_once_and_dependencies_do_not_start_early() {
    let program = |operation: &str| {
        format!(
            r#"import nefor.artifact.{{}}
import nefor.graph.{{}}
import nefor.node.{{}}
import nefor.shell.{{}}
import nefor.contracts.{{}}
let params = nefor.shell.ShellScriptParams {{script: "printf root-ok", cwd: ".", timeout: nefor.contracts.Timeout.Unlimited}}
nefor.artifact.compile_graph({operation})"#
        )
    };
    let alone = r#"nefor.shell.script("command", params)"#;
    let dependent = r#"nefor.node.then("ordered", nefor.shell.script("dependency", params), nefor.shell.script("command", params))"#;
    for (operation, steps) in [
        (alone, vec!["command"]),
        (dependent, vec!["dependency", "command"]),
    ] {
        let host = Stage::new();
        host.start("run", &compile(&host, &program(operation)).unwrap());
        for node in steps {
            assert!(!host.has_ended("run"));
            let events = host.drain();
            assert_eq!(count_steps(&events), 1, "only {node} starts");
            assert!(!events.iter().any(dispatched));
            run_command(&host, shell_step(&events, Some(node)));
        }
        assert_eq!(host.result("run")["value"]["stdout"], "root-ok");
        assert_eq!(count_steps(&host.drain()), 0, "nothing runs again");
    }
}

#[test]
fn process_exec_rejects_untyped_termination() {
    let host = Stage::new();
    let expression = r#"nefor.process.exec("command", nefor.process.ProcessExecParams {argv: ["printf", "provenance"], cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Unlimited})"#;
    let events = start(&host, "strict", expression);
    let step = only_step(&events, EXEC, "strict", "command");
    assert_eq!(step["params"]["argv"], json!(["printf", "provenance"]));
    let untyped =
        json!({"stdout": "provenance", "stderr": "", "termination": {"kind": "code", "code": 0}});
    assert!(host.done(&answer(step, "nefor.process.Result", untyped)));
    host.failure("strict");
}

#[test]
fn retry_gate_duplicate_cannot_answer_the_next_live_firing() {
    const GATE: &str = "graph.node.retry_gate";
    let host = mag();
    let program = compile(
        &host,
        r#"
import nefor.artifact.{}
import nefor.graph.{}
import nefor.retry.{}
let start = nefor.graph.source("start", "task")
let gate = nefor.retry.retry_gate<String>("retry", nefor.retry.RetryGateConfig {max_retries: 1})
let result = nefor.graph.output<String>("result")
let branch: fn(String) -> List<nefor.graph.Transform> = |name| => [nefor.graph.Transform.Unpack(nefor.graph.AdtTransform {
  owner: type_evidence(type_tag<nefor.retry.RetryDecision<String>>()), payload: type_evidence(type_tag<String>()), constructor: name
})]
nefor.artifact.compile(|graph| => nefor.graph.add_edges(graph, [
  nefor.graph.edge(start, gate),
  nefor.graph.edge_with_steps(gate, gate, branch("Continue")),
  nefor.graph.edge_with_steps(gate, result, branch("Exhausted")),
]))
"#,
    )
    .unwrap();
    let decide = |step: &Event, decision: &str| {
        let value = json!({"constructor": decision, "value": "task"});
        host.done(&answer(step, "nefor.retry.Result", value))
    };
    host.start("loop", &program);
    let events = host.take_events();
    let first = only_step(&events, GATE, "loop", "retry.retry-gate");
    assert_eq!(first["input"], "task");
    assert_eq!(first["params"]["max_retries"], 1);
    assert!(decide(first, "Continue"));
    let events = host.take_events();
    let second = only_step(&events, GATE, "loop", "retry.retry-gate");
    assert_eq!(second["input"], "task");
    assert_ne!(first["firing_id"], second["firing_id"]);
    assert!(!decide(first, "Continue"));
    assert!(!host.has_ended("loop"));
    assert!(decide(second, "Exhausted"));
    assert_eq!(host.result("loop")["value"], "task");
}

#[test]
fn shell_step_carries_authoritative_run_context() {
    let host = Stage::new();
    let expression = r#"nefor.shell.script("command", nefor.shell.ShellScriptParams {script: "printf provenance", cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Unlimited})"#;
    let model =
        json!({"provider": "mock", "model": "mock", "compaction_policy": {"kind": "Disabled"}});
    let about = json!({"run_name": "scout", "session_id": "session-1", "principal": "subagent",
        "conversation_id": "conversation-1", "model_snapshot": model});
    host.execute("lead-workflow", "run", &program(&host, expression), about)
        .unwrap();
    let events = host.drain();
    let step = only_step(&events, SHELL, "run", "command");
    assert_eq!(step["params"]["script"], "printf provenance");
    assert_eq!(
        step["context"],
        json!({"scope": "r1", "session_id": "session-1", "principal": "subagent",
            "conversation_id": "conversation-1", "model_snapshot": model})
    );
}

#[test]
fn process_and_script_keep_structured_results_and_explicit_timeouts() {
    let host = Stage::new();
    let expression = r#"nefor.shell.script("script", nefor.shell.ShellScriptParams {script: "printf output", cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Milliseconds(30000)})"#;
    let events = start(&host, "script", expression);
    let step = only_step(&events, SHELL, "script", "script");
    assert_eq!(step["params"]["cwd"], ".");
    assert_eq!(
        step["params"]["timeout"],
        json!({"present": true, "milliseconds": 30000})
    );
    let failed = json!({"stdout": "output", "stderr": "warning",
        "termination": {"kind": "code", "code": 9}});
    assert!(host.finish_shell(step, &failed));
    assert_eq!(
        host.result("script")["value"],
        json!({"stdout": "output", "stderr": "warning",
            "termination": {"constructor": "ProcessExited", "value": {"code": 9}}})
    );

    let expression = r#"nefor.process.exec("signaled", nefor.process.ProcessExecParams {argv: ["sleep", "5"], cwd: nefor.process.cwd, timeout: nefor.contracts.Timeout.Unlimited})"#;
    let events = start(&host, "exec", expression);
    let step = only_step(&events, EXEC, "exec", "signaled");
    assert_eq!(step["params"]["argv"], json!(["sleep", "5"]));
    assert_eq!(step["params"]["cwd"], ".");
    assert_eq!(
        step["params"]["timeout"],
        json!({"present": false, "milliseconds": 0})
    );
    let killed = json!({"stdout": "partial", "stderr": "terminated",
        "termination": {"constructor": "ProcessSignaled", "value": {"signal": 15}}});
    assert!(host.done(&answer(step, "nefor.process.Result", killed.clone())));
    assert_eq!(host.result("exec")["value"], killed);
}

#[test]
fn malformed_and_nonpositive_process_params_fail_before_invocation() {
    let host = Stage::new();
    for milliseconds in [0, -1] {
        let source = format!(
            r#"import nefor.artifact.{{}}
import nefor.contracts.{{}}
import nefor.process.{{}}
let operation = nefor.process.exec("invalid", nefor.process.ProcessExecParams {{argv: ["true"], cwd: ".", timeout: nefor.contracts.Timeout.Milliseconds({milliseconds})}})
nefor.artifact.compile_graph(operation)"#
        );
        let error = compile(&host, &source).unwrap_err();
        assert!(
            error.contains("Timeout must be strictly positive"),
            "{error}"
        );
    }

    let expression = r#"nefor.process.exec("invalid", nefor.process.ProcessExecParams {argv: [], cwd: ".", timeout: nefor.contracts.Timeout.Unlimited})"#;
    let events = start(&host, "empty", expression);
    let step = only_step(&events, EXEC, "empty", "invalid");
    assert_eq!(step["params"]["argv"], json!([]));
    let mut refused = answer_to(step);
    refused.insert("error".into(), json!("requires a non-empty argv"));
    assert!(host.done(&refused));
    assert_eq!(host.failure("empty"), "requires a non-empty argv");
}
