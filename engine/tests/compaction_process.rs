//! Real executor VM (manager/compositor/gate), production MAG process and opaque native mock.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

fn run_case_with_resume(case: &str, resume: bool) -> (PathBuf, Value, Vec<Value>) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let bin = if target.is_absolute() {
        target
    } else {
        root.join(target)
    }
    .join("debug");
    for name in ["nefor", "mag-plugin", "mock-plugin", "tool-gate"] {
        assert!(
            bin.join(name).is_file(),
            "run just build headless first: {name}"
        );
    }
    fs::create_dir_all(root.join("tmp")).unwrap();
    let dir = tempfile::Builder::new()
        .prefix(&format!("compaction-{case}-"))
        .tempdir_in(root.join("tmp"))
        .unwrap()
        .keep();
    let preamble = format!(
        "MAG={}\nROOT={}\nBIN={}\nDIR={}\nCASE={}\n",
        serde_json::to_string(mag_checkout::root()).unwrap(),
        serde_json::to_string(&root).unwrap(),
        serde_json::to_string(&bin).unwrap(),
        serde_json::to_string(&dir).unwrap(),
        serde_json::to_string(case).unwrap()
    );
    let init = if case == "rewind-admission" {
        "rewind"
    } else {
        "init"
    };
    fs::write(
        dir.join("init.lua"),
        format!("{preamble}dofile(ROOT..'/engine/tests/compaction_process/{init}.lua')\n"),
    )
    .unwrap();
    fs::write(
        dir.join("provider.lua"),
        if case == "rewind-admission" {
            "nefor.on_ready_ok(function() nefor.emit_raw('rewind-fixture.ready', {}) end)\n".into()
        } else {
            format!("{preamble}dofile(ROOT..'/engine/tests/compaction_process/provider.lua')\n")
        },
    )
    .unwrap();
    let mut source =
        fs::read_to_string(root.join("engine/tests/compaction_process/program.mag")).unwrap();
    if case == "compile-pressure" {
        source = source.replace("[\"echo\"]", "[]");
        fs::write(dir.join("broken.mag"), "let =").unwrap();
        project_manifest_fifo(&dir);
        let sibling = dir.join("sibling");
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("program.mag"), &source).unwrap();
        fs::write(sibling.join("mag.toml"), "version = 1\n").unwrap();
    } else if case == "authored-cancel" {
        source = include_str!("../../examples/nefor-agent/agentic-loop/lead.mag").to_owned();
    } else if case == "tool-batch" {
        source = include_str!("compaction_process/tool-batch.mag").to_owned();
    } else if case == "structured" {
        source = format!(
            "type Reply {{answer:String}}\n{}",
            source.replace(
                "agent<Unit, String, TextAnswer>",
                "agent<Unit, String, Reply>"
            )
        );
    } else if case == "dynamic" {
        source = format!("import nefor.dynamic.{{DynamicList}}\nimport nefor.{{result_map, traverse}}\n{}", source.replace("agent<Unit, String, TextAnswer>", "agent<Unit, String, DynamicList<String>>").replace("compile_graph(source(\"task\", \"begin\") >>> worker)", "let child = agent<Unit, String, TextAnswer>(\"expanded-child\", resolve, WorkerConfig<Unit> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<Unit>{model:nil,system:\"expanded worker\",toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}}})\ncompile_graph(result_map(source(\"task\", \"begin\") >>> worker, traverse(\"workers\", child)))"));
    }
    fs::write(dir.join("program.mag"), source).unwrap();
    let run = |phase: &str| {
        let child = Command::new(bin.join("nefor"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &dir)
            .env("COMPACTION_TEST_PHASE", phase)
            .env("NEFOR_LOG_STDERR", "1")
            .args([
                "--config",
                dir.to_str().unwrap(),
                "--data-dir",
                dir.to_str().unwrap(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                fs::File::create(dir.join(format!("stderr-{phase}.log"))).unwrap(),
            ))
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let barrier = (case == "compile-pressure").then(|| {
            let dir = dir.clone();
            std::thread::spawn(move || drive_compile_barrier(&dir))
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let out = match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(out) => out.unwrap(),
            Err(error) => {
                Command::new("/bin/kill")
                    .args(["-KILL", "--", &format!("-{pid}")])
                    .status()
                    .unwrap();
                panic!("{error}: artifacts {}", dir.display())
            }
        };
        assert!(out.status.success(), "artifacts {}", dir.display());
        if let Some(barrier) = barrier {
            barrier
                .join()
                .unwrap()
                .unwrap_or_else(|error| panic!("{error}: artifacts {}", dir.display()));
        }
    };
    run("seed");
    if resume {
        run("resume");
    }
    let result: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("result.json")).expect("result artifact"),
    )
    .unwrap();
    let native = fs::read_to_string(dir.join("native.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    eprintln!("{case} process witness: {}", dir.display());
    (dir, result, native)
}

fn run_case(case: &str) -> (PathBuf, Value, Vec<Value>) {
    run_case_with_resume(case, false)
}

#[test]
fn addressed_cancel_during_hard_compaction_does_not_commit_or_strand_next_turn() {
    let (_, witness, native) = run_case("authored-cancel");
    assert_eq!(
        witness["answer"],
        "Fresh answer after hard-compaction cancellation"
    );
    let requested = witness["cancelled_request"]
        .as_str()
        .expect("held actual request ID");
    assert_eq!(
        native.iter().filter(|row| row["kind"] == "cancel").count(),
        1
    );
    let provider_requests: Vec<_> = native
        .iter()
        .filter(|row| row["kind"] == "request")
        .collect();
    assert_eq!(
        provider_requests.len(),
        2,
        "seed and fresh only: {native:?}"
    );
    let facts: Vec<_> = witness["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "conversation.fact.recorded")
        .map(|row| &row["event"])
        .collect();
    assert!(facts
        .iter()
        .any(|e| e["kind"] == "context_compaction_requested"
            && e["trigger"] == "hard"
            && e["request_id"] == requested));
    assert!(facts
        .iter()
        .any(|e| e["kind"] == "context_compaction_failed" && e["request_id"] == requested));
    assert!(!facts
        .iter()
        .any(|e| e["kind"] == "context_compaction_committed" && e["request_id"] == requested));
    assert_eq!(
        facts
            .iter()
            .filter(|e| e["kind"] == "turn_interrupted" && e["turn_id"] == "held-turn")
            .count(),
        1
    );
    assert!(facts
        .iter()
        .any(|e| e["kind"] == "turn_completed" && e["turn_id"] == "fresh-turn"));
    assert!(!facts.iter().any(|e| e["kind"] == "turn_failed"));
}

#[test]
fn resume_compacted_history_before_next_request() {
    let (_, result, native) = run_case_with_resume("resume-compacted", true);
    assert_eq!(result["answer"], "mock answer");
    let requests: Vec<_> = native
        .iter()
        .filter(|row| row["kind"] == "request")
        .collect();
    assert_eq!(requests.len(), 2);
    let body = &requests[1]["body"]["request"];
    assert!(body.get("messages").is_none());
    let context = &body["conversation_context"];
    assert_eq!(
        context["compaction"]["checkpoint"]["artifact"]["items"][0]["encrypted_content"],
        "opaque-native-test"
    );
    let tail = context["tail_messages"].as_array().unwrap();
    assert_eq!(tail.len(), 6);
    assert_eq!(tail.last().unwrap()["content"], "continued");
}

#[test]
fn resumed_oversized_effective_context_fails_at_provider_admission() {
    let (_, result, native) = run_case_with_resume("resume-oversized", true);
    assert_eq!(
        result["diagnostic"],
        "The conversation is too large to send. Try /compact or start a new session."
    );
    assert_eq!(
        native.iter().filter(|row| row["kind"] == "request").count(),
        1,
        "oversized continuation never reached the mock"
    );
}

fn assert_barriers(result: &Value) {
    let mut pending = HashSet::new();
    let mut recorded = HashMap::new();
    let mut delivery = false;
    let mut notice_commands = HashSet::new();
    let mut compactions = HashSet::new();
    let mut committed_ids = HashSet::new();
    for e in result["events"].as_array().unwrap() {
        let body = &e["body"];
        match body["kind"].as_str().unwrap_or("") {
            "conversation.fact.append" => {
                pending.insert(body["fact"]["event_id"].as_str().unwrap().to_owned());
            }
            "conversation.fact.recorded" => {
                pending.remove(body["event"]["event_id"].as_str().unwrap());
                if body["event"]["kind"] == "context_compaction_completed"
                    || body["event"]["kind"] == "context_compaction_failed"
                {
                    compactions.remove(body["event"]["request_id"].as_str().unwrap());
                    if body["event"]["kind"] == "context_compaction_completed" {
                        committed_ids.insert(body["event"]["request_id"].as_str().unwrap());
                    }
                }
                if body["event"]["kind"] == "tool_result_recorded" {
                    if let Ok(value) = serde_json::from_str::<Value>(
                        body["event"]["result"].as_str().unwrap_or(""),
                    ) {
                        if value["status"] == "compacted" {
                            assert!(
                                committed_ids.contains(value["request_id"].as_str().unwrap()),
                                "self result before canonical commit"
                            );
                            assert_eq!(value["epoch_id"], value["request_id"]);
                        }
                    }
                }
                recorded.insert(
                    body["event"]["conversation_id"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    body["event"]["sequence"].as_u64().unwrap(),
                );
                if body["event"]["kind"] == "context_notice_delivered" {
                    delivery = true;
                }
            }
            "conversation.provider.invoke.request" => {
                assert!(
                    notice_commands.is_empty(),
                    "model invoke before notice command ACK"
                );
                assert!(
                    compactions.is_empty(),
                    "model invoke at compaction admission rather than COMMIT"
                );
                assert!(
                    pending.is_empty(),
                    "invoke before preceding write ACK: {pending:?}"
                );
                let cid = body["conversation_id"].as_str().unwrap();
                assert!(body["context_watermark"].as_u64().unwrap() <= recorded[cid]);
            }
            "conversation.context.compact.request" => {
                if body["trigger"] == "self" {
                    assert!(delivery, "self before canonical delivery");
                }
                compactions.insert(body["request_id"].as_str().unwrap());
            }
            "conversation.context.notice.append"
            | "conversation.context.notice.bind"
            | "conversation.context.notice.acknowledge" => {
                notice_commands.insert(body["command_id"].as_str().unwrap());
            }
            "conversation.context.notice.accepted" | "conversation.context.notice.rejected" => {
                notice_commands.remove(body["command_id"].as_str().unwrap());
            }
            _ => {}
        }
    }
}

fn assert_pairing(messages: &[Value]) {
    let mut calls = HashSet::new();
    let mut paired = HashSet::new();
    for m in messages {
        if let Some(items) = m["tool_calls"].as_array() {
            for call in items {
                calls.insert(call["id"].as_str().unwrap());
            }
        }
        if m["role"] == "tool" {
            let id = m["tool_call_id"].as_str().unwrap();
            assert!(calls.contains(id), "orphan tool result {id}");
            assert!(paired.insert(id), "duplicate tool result {id}");
        }
    }
    assert_eq!(calls, paired, "incomplete tool pairing");
}

fn assert_worker_tool_batches(case: &str, events: &[Value]) {
    use serde_json::json;

    const TURN: &str = "nefor.llm.TurnOutput";
    const CALLS: &str = "nefor.tools.ToolCalls";
    let direct = matches!(case, "structured" | "dynamic");
    let mut batches = Vec::new();
    for event in events {
        let body = &event["body"];
        if body["kind"] != "mag.arrival" || body["from"] != "worker.llm" {
            continue;
        }
        if direct && body["wire"] == "nefor.agent.Result" {
            continue;
        }
        let wire = if direct { CALLS } else { TURN };
        assert_eq!(body["wire"], wire, "{case}");
        assert_eq!(body["value"]["kind"], wire, "{case}");
        let ty = &body["semantic_type"];
        assert_eq!(ty["name"], wire, "{case}");
        let output = &body["value"]["value"];
        if direct {
            batches.push(output);
        } else {
            assert_eq!(ty["kind"], "adt", "{case}");
            if output["constructor"] != "ToolCalls" {
                continue;
            }
            let variant = ty["constructors"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == "ToolCalls")
                .expect("TurnOutput.ToolCalls");
            assert_eq!(variant["payload"]["name"], CALLS, "{case}");
            batches.push(&output["value"]);
        }
    }

    let empty = json!({"calls": []});
    let sibling = json!({"calls": [{"id": "sibling", "name": "echo", "args": {}}]});
    let expected = match case {
        "missing" => vec![],
        "hard" | "partial" => vec![&empty],
        "soft" | "disabled" | "unsupported" | "cancel" => vec![&empty, &sibling],
        "structured" | "dynamic" => vec![&empty, &sibling, &empty],
        _ => unreachable!(),
    };
    assert_eq!(batches, expected, "{case}: ordered worker ToolCalls");
}

#[test]
fn production_compaction_process() {
    for case in [
        "soft",
        "hard",
        "disabled",
        "unsupported",
        "missing",
        "partial",
        "structured",
        "dynamic",
        "cancel",
    ] {
        let (dir, result, native) = run_case(case);
        let terminal = &result["result"];
        let expected = if case == "cancel" {
            "killed"
        } else if case == "missing" {
            "failed"
        } else {
            "completed"
        };
        if case != "missing" && case != "cancel" && case != "dynamic" {
            assert_eq!(
                terminal["result"]["value"]["constructor"],
                if case == "partial" { "Error" } else { "Ok" },
                "typed outcome"
            );
        }
        assert_eq!(
            terminal["status"],
            expected,
            "{}: {terminal}",
            dir.display()
        );
        if case == "dynamic" {
            assert_eq!(terminal["result"]["dynamic"]["count"], 1);
            assert!(
                native.last().unwrap()["body"]["request"]
                    .to_string()
                    .contains("expanded worker"),
                "dynamic child uses production lazy construction"
            );
        }
        assert_barriers(&result);
        let events = result["events"].as_array().unwrap();
        assert_worker_tool_batches(case, events);
        for event in events {
            let body = &event["body"];
            if body["kind"] == "conversation.compaction.prepared"
                && body["outcome"]["regular_window"].is_number()
            {
                assert_eq!(
                    body["outcome"]["regular_window"], 100,
                    "policy uses regular, not advertised maximum 1000"
                );
            }
        }
        let mut seen = HashSet::new();
        let facts: Vec<_> = events
            .iter()
            .filter(|e| e["body"]["kind"] == "conversation.fact.recorded")
            .map(|e| &e["body"]["event"])
            .filter(|f| seen.insert(f["event_id"].as_str().unwrap()))
            .collect();
        let commits: Vec<_> = facts
            .iter()
            .filter(|f| f["kind"] == "context_compaction_completed")
            .collect();
        let compact_count = native.iter().filter(|e| e["kind"] == "compact").count();
        let requests: Vec<_> = native.iter().filter(|e| e["kind"] == "request").collect();
        if ["soft", "hard", "structured", "dynamic"].contains(&case) {
            assert_eq!(commits.len(), 1, "{}: canonical COMMIT", dir.display());
            assert_eq!(compact_count, 1, "coalesced native operation");
            let last = &requests[if case == "dynamic" {
                2
            } else {
                requests.len() - 1
            }]["body"]["request"];
            let context = &last["conversation_context"];
            assert!(context["compaction"]["checkpoint"]["artifact"]["items"].is_array());
            if let Some(tail) = context["tail_messages"].as_array() {
                assert_pairing(tail);
            } else {
                assert_eq!(context["tail_messages"], serde_json::json!({}));
            }
            if case != "hard" {
                assert!(
                    facts
                        .iter()
                        .any(|f| f["kind"] == "tool_result_recorded"
                            && f["result"] == "sibling done"),
                    "real sibling result must be accepted"
                );
                assert!(requests[1]["body"]["request"]
                    .to_string()
                    .contains("Context usage is 65%"));
                let frozen: Vec<_> = native
                    .iter()
                    .filter(|e| e["kind"] == "frozen_message")
                    .collect();
                assert!(
                    !serde_json::to_string(&frozen).unwrap().contains("self1"),
                    "batch excluded from frozen prefix"
                );
                assert_eq!(
                    requests.len(),
                    if case == "soft" {
                        3
                    } else if case == "dynamic" {
                        5
                    } else {
                        4
                    }
                );
            } else {
                assert_eq!(requests.len(), 2);
                assert!(
                    facts
                        .iter()
                        .any(|f| f["kind"] == "context_compaction_requested"
                            && f["trigger"] == "hard")
                );
            }
        } else {
            assert!(commits.is_empty(), "unexpected commit: {}", dir.display());
            if case != "cancel" {
                assert_eq!(compact_count, 0);
            }
            let text = result.to_string();
            match case {
                "disabled" => assert!(text.contains("compaction_notification_required")),
                "unsupported" => assert!(text.contains("compaction_unsupported")),
                "missing" => {
                    assert!(requests.is_empty());
                    assert!(text.contains("compaction_capacity_missing"));
                }
                "partial" => {
                    assert_eq!(requests.len(), 2);
                    assert!(facts
                        .iter()
                        .any(|f| f["kind"] == "context_notice_delivered"));
                }
                "cancel" => {
                    assert!(text.contains("compaction_interrupted"));
                    assert_eq!(native.iter().filter(|e| e["kind"] == "cancel").count(), 1);
                    assert_eq!(requests.len(), 2, "no resume after cancel");
                    let final_trace = fs::read_to_string(dir.join("trace.jsonl")).unwrap();
                    assert!(
                        !final_trace.contains("context_compaction_completed"),
                        "late native COMMIT must not become canonical"
                    );
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn full_conversation_admission_settles_waiters() {
    for (case, expected_effects) in [
        ("admission-model", &["request", "compact", "request"][..]),
        ("admission-facet", &["compact"][..]),
        ("admission-terminal", &["request"][..]),
        ("admission-recovery", &["compact", "request"][..]),
    ] {
        let (_, result, native) = run_case(case);
        assert_eq!(result["case"], case);
        let effects: Vec<_> = native
            .iter()
            .filter_map(|row| match row["kind"].as_str() {
                kind @ Some("request" | "compact") => kind,
                _ => None,
            })
            .collect();
        assert_eq!(effects.first(), Some(&"request"));
        assert_eq!(&effects[1..], expected_effects, "{case}");
    }
}

#[test]
fn continuation_image_completion_fits_live() {
    use nefor_protocol::frame::MAX_LINE_BYTES;

    let (dir, row, native) = run_case("admission-image");
    let session_id = row["session_id"].as_str().unwrap().to_owned();
    let data = format!("{}A==", "a".repeat(5_592_405));
    assert!(
        3 * data.len() > MAX_LINE_BYTES,
        "three old copies alone exceeded the cap"
    );
    eprintln!("live: {row}");
    let canonical = row["canonical"].as_u64().unwrap() as usize;
    assert!((data.len()..=MAX_LINE_BYTES).contains(&canonical));
    let completion = row["completion"].as_u64().unwrap() as usize;
    assert!(
        (1..4096).contains(&completion),
        "completion was not admitted as metadata: {row}"
    );
    let settlement = row["settlement"].as_u64().unwrap() as usize;
    assert!(
        (1..4096).contains(&settlement),
        "settlement carried the image: {row}"
    );
    let persisted =
        fs::read_to_string(dir.join("sessions").join(format!("{session_id}.jsonl"))).unwrap();
    assert_eq!(
        persisted.matches(&data).count(),
        1,
        "only the canonical fact persists the image"
    );
    assert_eq!(native.len(), 1, "one native request");
    let body = &native[0]["body"]["request"];
    assert_eq!(body["request_id"], "seed");
    let tool = &body["messages"][1];
    assert_eq!(tool["role"], "tool");
    assert_eq!(tool["tool_call_id"], "call-image");
    assert_eq!(tool["content"]["type"], "media");
    assert_eq!(tool["content"]["media_type"], "image/png");
    assert_eq!(tool["content"]["filename"], "fixture.png");
    assert!(
        tool["content"]["data"].as_str() == Some(data.as_str()),
        "exact image bytes"
    );
    assert_eq!(
        body.to_string().matches(&data).count(),
        1,
        "image not duplicated"
    );
}

#[test]
fn oversized_native_compaction_input_settles_waiters() {
    for case in [
        "admission-native-oversized",
        "admission-native-oversized-facet",
    ] {
        let (_, result, native) = run_case(case);
        assert_eq!(
            native.iter().filter(|row| row["kind"] == "request").count(),
            1
        );
        assert!(native.iter().all(|row| row["kind"] != "compact"));
        assert_eq!(
            result["code"], "conversation_context_too_large",
            "{case}: {result}"
        );
        let diagnostic = result["diagnostic"].as_str().unwrap();
        assert_eq!(
            diagnostic
                .strip_prefix("conversation_context_too_large: ")
                .unwrap_or(diagnostic),
            "The conversation is too large to compact. Start a new session.",
            "{case}"
        );
    }
}

#[test]
fn manual_compaction_beyond_old_frame_limit() {
    use nefor_protocol::frame::MAX_LINE_BYTES;

    let (dir, result, native) = run_case("large-session");
    for key in [
        "session_id",
        "conversation_id",
        "compaction_id",
        "continued_turn",
    ] {
        assert!(result[key].as_str().is_some_and(|s| !s.is_empty()), "{key}");
    }
    let mut frames = HashMap::new();
    for line in fs::read_to_string(dir.join("frames.jsonl"))
        .unwrap()
        .lines()
    {
        let row: Value = serde_json::from_str(line).unwrap();
        let new = row["wire_bytes"].as_u64().unwrap() as usize;
        let old = row["old_wire_bytes"].as_u64().map(|n| n as usize);
        eprintln!("{line}");
        assert!(new <= MAX_LINE_BYTES, "{line}");
        assert!(frames
            .insert(row["label"].as_str().unwrap().to_owned(), (old, new))
            .is_none());
    }
    assert!(frames["pending"].0.unwrap() > MAX_LINE_BYTES);
    assert!(frames.contains_key("history_before_compaction"));
    assert!(frames.contains_key("completed"));
    assert!(frames.contains_key("history_after_commit"));
    let effects: Vec<_> = native
        .iter()
        .filter(|e| matches!(e["kind"].as_str(), Some("request" | "compact")))
        .collect();
    assert_eq!(
        effects
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["request", "compact", "request"]
    );
    let chat_id = &effects[1]["body"]["chat_id"];
    let seed_appends: Vec<_> = native
        .iter()
        .filter(|row| row["kind"] == "frozen_message" && &row["body"]["chat_id"] == chat_id)
        .filter_map(|row| row["body"]["message"]["content"].as_str())
        .filter(|content| content.len() == 1024 * 1024)
        .collect();
    assert_eq!(
        seed_appends.len(),
        5,
        "all seeded messages reach the native mock"
    );
    for (index, content) in seed_appends.iter().enumerate() {
        assert!(content.bytes().all(|byte| byte == b'1' + index as u8));
    }
    let context = &effects[2]["body"]["request"]["conversation_context"];
    assert!(context.get("messages").is_none());
    assert_eq!(
        context["compaction"]["checkpoint"]["artifact"]["items"][0]["encrypted_content"],
        "opaque-native-test"
    );
    let tail = context["tail_messages"].as_array().unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0]["content"], "continued");
}

#[test]
fn history_free_rewind_retains_prefix_beyond_frame_limit() {
    use nefor_protocol::frame::MAX_LINE_BYTES;

    let (dir, result, native) = run_case_with_resume("rewind-admission", true);
    assert!(
        native.is_empty(),
        "offline rewind must not invoke a provider"
    );
    let path = dir
        .join("sessions")
        .join(format!("{}.jsonl", result["session_id"].as_str().unwrap()));
    let log = fs::read_to_string(path).unwrap();
    let mut rewinds = Vec::new();
    let mut retained_chunks = HashSet::new();
    let mut retained_bytes = 0;
    for line in log.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        assert!(payload.len() < MAX_LINE_BYTES, "durable frame plus LF fits");
        let frame: Value = serde_json::from_str(payload).unwrap();
        let body = &frame["body"];
        if body["kind"] != "conversation.fact.recorded" {
            continue;
        }
        let event = &body["event"];
        // The full bus also records the acknowledgement of a duplicate.
        // It does not create another committed history fact.
        if body["duplicate"] == true {
            continue;
        }
        assert_eq!(body["duplicate"], false);
        match event["kind"].as_str().unwrap() {
            "rewind_committed" => rewinds.push(event.clone()),
            "content_chunk_appended"
                if event["message_id"].as_str().unwrap().starts_with("large-") =>
            {
                assert!(retained_chunks.insert(event["message_id"].as_str().unwrap().to_owned()));
                retained_bytes += event["chunk"]["data"].as_str().unwrap().len();
            }
            _ => {}
        }
    }
    assert_eq!(retained_chunks.len(), 18);
    assert!(
        retained_bytes > MAX_LINE_BYTES,
        "raw retained text bytes: {retained_bytes}"
    );
    assert_eq!(
        rewinds.len(),
        1,
        "duplicates and stale requests do not commit another rewind"
    );
    assert_eq!(
        rewinds[0]["target_history_id"],
        serde_json::json!(vec![1; 19])
    );
    assert_eq!(rewinds[0]["expected_head"], serde_json::json!(vec![1; 20]));
    assert_eq!(rewinds[0]["sequence"], result["sequence"]);
    assert!(rewinds[0].get("message_id").is_none());
    let mut sibling = vec![1; 18];
    sibling.push(2);
    assert_eq!(result["edited_head"], serde_json::json!(sibling));
    let max_frame = result["max_frame_bytes"].as_u64().unwrap() as usize;
    assert!(max_frame <= MAX_LINE_BYTES);
    let bytes = result["live_delta_bytes"].as_u64().unwrap();
    assert!((1..1024).contains(&bytes), "live_delta_bytes: {bytes}");
    eprintln!("raw retained text: {retained_bytes} B; largest observed frame: {max_frame} B; live rewind delta: {bytes} B");
}

#[test]
fn authored_tool_batch_reaches_real_gate_with_selected_model_context() {
    let (_, witness, native) = run_case("tool-batch");
    assert_eq!(native[0]["body"]["request"]["model"], "gpt-test");
    assert_eq!(native[1]["body"]["request"]["model"], "gpt-changed");
    let events = witness["events"].as_array().unwrap();
    let generation = events
        .iter()
        .filter(|event| event["body"]["kind"] == "conversation.provider.invoke.request")
        .nth(1)
        .unwrap();
    let request = &generation["body"];
    let invokes: Vec<_> = events
        .iter()
        .filter(|event| event["body"]["kind"] == "tool-gate.tool.invoke")
        .map(|event| &event["body"])
        .collect();
    assert_eq!(invokes.len(), 3);
    for (index, call) in invokes.iter().enumerate() {
        assert_eq!(call["allowlist"], serde_json::json!(["echo"]));
        assert_eq!(
            call["request_local_tools"],
            serde_json::json!(["self_compact"])
        );
        assert_eq!(call["from"], "execute");
        assert_eq!(call["approval_policy"], "ReadOnly");
        let invocation = &call["invocation"];
        assert_eq!(invocation["conversation_id"], request["conversation_id"]);
        assert_ne!(invocation["conversation_id"], Value::Null);
        assert_eq!(invocation["provider"], "gpt");
        assert_eq!(invocation["model"], "gpt-changed");
        assert_eq!(invocation["actor_id"], "execute");
        assert_eq!(invocation["run_id"], "acceptance");
        assert_eq!(invocation["session_id"], "test-session");
        assert_eq!(invocation["capability_id"], call["id"]);
        assert_eq!(invocation["tool_slot"]["index"], index + 1);
    }
    let prepared: Vec<_> = events
        .iter()
        .map(|event| &event["body"])
        .filter(|body| body["kind"] == "test-tools.tool.prepare")
        .collect();
    assert_eq!(prepared.len(), 2);
    for (prepare, call) in prepared.iter().zip(&invokes) {
        assert_eq!(prepare["caller_id"], call["id"]);
        assert_eq!(prepare["invocation"], call["invocation"]);
    }
    let replies: Vec<_> = events
        .iter()
        .map(|event| &event["body"])
        .filter(|body| {
            body["kind"] == "tool.result" && invokes.iter().any(|call| call["id"] == body["id"])
        })
        .filter_map(|body| body["output"].as_str())
        .collect();
    assert_eq!(replies, ["second reply", "first reply"]);
    assert_eq!(
        witness["result"]["status"], "completed",
        "{}",
        witness["result"]
    );
    let results = witness["result"]["result"]["value"]["results"]
        .as_array()
        .unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["id"], "first");
    assert_eq!(results[0]["output"], "first reply");
    assert_eq!(results[1]["id"], "second");
    assert_eq!(results[1]["output"], "second reply");
    assert_eq!(results[2]["id"], "rejected");
    assert!(results[2]["error"]
        .as_str()
        .unwrap()
        .contains("self_compact"));
}

fn project_manifest_fifo(dir: &std::path::Path) -> PathBuf {
    let path = dir.join("mag.toml");
    let fifo = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: fifo is a valid, NUL-terminated path in this test's private directory.
    let result = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
    assert_eq!(result, 0, "mkfifo: {}", std::io::Error::last_os_error());
    path
}

fn await_manifest_reader(
    path: &std::path::Path,
    deadline: std::time::Instant,
) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
        {
            Err(error)
                if error.raw_os_error() == Some(libc::ENXIO)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn drive_compile_barrier(dir: &std::path::Path) -> Result<(), String> {
    use std::io::Write;
    use std::time::Instant;

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut writer = await_manifest_reader(&dir.join("mag.toml"), deadline)
        .map_err(|error| format!("compiler never opened the FIFO: {error}"))?;
    let held = Instant::now();
    // A nonblocking writer can only open once the compiler has opened for reading.
    // While this writer remains open, read_to_string cannot see EOF.
    fs::write(dir.join("stream-provider"), b"").map_err(|e| e.to_string())?;
    loop {
        if dir.join("provider-settled").exists() && held.elapsed() >= Duration::from_secs(2) {
            eprintln!(
                "provider settled while project read held for {:?}",
                held.elapsed()
            );
            return writer
                .write_all(b"version = 1\n")
                .map_err(|e| e.to_string());
        }
        if dir.join("result.json").exists() || Instant::now() >= deadline {
            return Err("provider did not settle during the held project read".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn provider_stream_and_settlement_progress_during_held_mag_build() {
    let (_, outcome, _) = run_case_with_resume("compile-pressure", false);
    let events = outcome["events"].as_array().unwrap();
    let matching = |kind: &str| {
        events
            .iter()
            .filter(|e| e["body"]["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let reply = |id: &str| {
        let replies: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e["from"] == "mag" && e["body"]["in_reply_to"] == id)
            .collect();
        assert_eq!(replies.len(), 1, "reply count for {id}");
        (replies[0].0, &replies[0].1["body"])
    };
    let (built, build) = reply("held-build");
    assert_eq!(build["kind"], "mag.loaded");
    assert_eq!(build["build"]["status"], "bypass");
    assert_eq!(build["artifact"], reply("initialize").1["artifact"]);
    let (sibling_built, sibling_build) = reply("sibling-build");
    assert_eq!(sibling_build["kind"], "mag.loaded");
    assert_eq!(sibling_build["build"]["status"], "bypass");
    assert_eq!(sibling_build["artifact"], build["artifact"]);
    let (sibling_loaded, sibling_load) = reply("sibling-load");
    assert_eq!(sibling_load["kind"], "mag.loaded");
    assert!(sibling_load["build"].is_null());
    assert_eq!(sibling_load["artifact"], build["artifact"]);
    let (pong, ping_reply) = reply("during-build");
    assert_eq!(ping_reply["kind"], "mag.pong");
    let (settled, run) = reply("execute");
    assert_eq!(run["run_id"], "pressure");
    assert_eq!(run["status"], "completed");
    assert_eq!(run["result"]["value"]["constructor"], "Ok");
    let (failed, syntax) = reply("broken-load");
    assert_eq!(syntax["kind"], "mag.error");
    assert!(syntax["diagnostic"].is_object());
    assert!(pong < settled && settled < built);
    assert!(built < sibling_built && sibling_built < sibling_loaded && sibling_loaded < failed);
    assert_eq!(&outcome["result"], syntax);

    let invokes = matching("conversation.provider.invoke.request");
    assert_eq!(invokes.len(), 1);
    let request = &invokes[0]["body"]["request_id"];
    assert!(request.is_string());
    let canonical = matching("conversation.provider.event");
    let deltas: Vec<_> = canonical
        .iter()
        .filter(|e| e["body"]["event"] == "text_delta")
        .collect();
    let terminal: Vec<_> = canonical
        .iter()
        .filter(|e| e["body"]["event"] == "completed")
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(&terminal[0]["body"]["request_id"], request);
    let facts = matching("conversation.fact.recorded");
    assert_eq!(deltas.len(), 1600);
    assert_eq!(facts.len(), deltas.len());
    let mut answer = String::new();
    for (i, (delta, fact)) in deltas.iter().zip(facts).enumerate() {
        let text = format!("{:04}:{}\n", i + 1, "x".repeat(256));
        assert_eq!(&delta["body"]["request_id"], request);
        assert_eq!(delta["body"]["text"], text);
        assert_eq!(fact["body"]["event"]["chunk"]["data"], text);
        answer.push_str(&text);
    }
    assert_eq!(run["result"]["value"]["value"], answer);
}

#[test]
fn mag_compile_queue_is_correlated_and_accepted_work_drains() {
    witness_held_compile_queue(AfterHold::Drain);
}

#[test]
fn mag_shutdown_does_not_wait_for_held_compile_or_reply() {
    witness_held_compile_queue(AfterHold::Shutdown);
}

enum AfterHold {
    Drain,
    Shutdown,
}

fn witness_held_compile_queue(after: AfterHold) {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::time::Instant;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fifo = project_manifest_fifo(dir.path());
    let pending = dir.path().join("pending");
    fs::create_dir(&pending).unwrap();
    // The witness measures queue admission and draining, not compiler speed:
    // a small graph keeps each compile well inside the reply timeout even
    // while the target's other process tests compile in parallel.
    let source = r#"import nefor.artifact as artifacts
import nefor.graph as graph
artifacts.compile_graph_value(graph.graph([graph.edge(graph.source("task", "begin"), graph.output<String>("result"))]))
"#;
    fs::write(dir.path().join("main.mag"), source).unwrap();
    let roots = [
        crate::mag_checkout::root().join("lib"),
        root.join("mag/lib"),
        root.join("examples/nefor-agent/mag/lib"),
    ];
    let stderr = dir.path().join("stderr");
    let mut child =
        Command::new(Path::new(env!("CARGO_BIN_EXE_nefor-engine")).with_file_name("mag-plugin"))
            .arg("--lua-root")
            .arg(root.join("lua"))
            .arg("--nodes")
            .arg(root.join("examples/nefor-agent/runtime/mag-nodes.json"))
            .arg(format!("--data-root={}", dir.path().display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .expect("run just build headless first");
    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let wire: Value = serde_json::from_str(&line.unwrap()).unwrap();
            if wire["body"]["in_reply_to"].is_string() && tx.send(wire).is_err() {
                break;
            }
        }
    });
    let (exit_tx, exit_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = exit_tx.send(child.wait());
    });
    let send = |stdin: &mut std::process::ChildStdin, kind: &str, body: Value| {
        let from = if body["kind"] == "ready_ok" {
            "test-composition"
        } else {
            "engine"
        };
        writeln!(
            stdin,
            "{}",
            json!({"type":kind,"from":from,"ts":"2026-04-21T00:00:00.000Z","body":body})
        )
        .map_err(|e| e.to_string())
    };
    let receive = |id: &str, kind: &str| -> Result<Value, String> {
        let wire = rx.recv_timeout(Duration::from_secs(5)).map_err(|e| {
            // Still a failure; measure whether the reply is late or never comes.
            let late = match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(wire) => format!("a reply arrived 5-65 s late: {}", wire["body"]),
                Err(_) => "no reply within 65 s".to_owned(),
            };
            format!("{kind} for {id}: {e}; {late}")
        })?;
        let body = &wire["body"];
        if body["in_reply_to"] != id || body["kind"] != kind {
            return Err(format!("expected {kind} for {id}, received {body}"));
        }
        Ok(body.clone())
    };
    let exit = (|| {
        send(&mut stdin, "system", json!({"kind":"ready_ok"}))?;
        send(
            &mut stdin,
            "event",
            json!({"kind":"mag.build","id":"held","project_root":dir.path(),"entry":"main.mag","module_roots":roots,"cache_dir":dir.path().join("cache"),"no_cache":true}),
        )?;
        let writer = await_manifest_reader(&fifo, Instant::now() + Duration::from_secs(15))
            .map_err(|e| e.to_string())?;
        for i in 1..=5 {
            send(
                &mut stdin,
                "event",
                json!({"kind":"mag.load","id":format!("pending-{i}"),"source_dir":pending,"entry":"main.mag","module_roots":roots}),
            )?;
        }
        send(
            &mut stdin,
            "event",
            json!({"kind":"mag.ping","id":"while-held"}),
        )?;
        receive("while-held", "mag.pong")?;

        let held_writer = if matches!(after, AfterHold::Drain) {
            // Pending requests name files, not snapshots. The file appears
            // after admission but before the held project can finish.
            fs::write(pending.join("main.mag"), source).map_err(|e| e.to_string())?;
            let mut writer = writer;
            writer
                .write_all(b"version = 1\n")
                .map_err(|e| e.to_string())?;
            drop(writer);
            let built = receive("held", "mag.loaded")?;
            for i in 1..=5 {
                let loaded = receive(&format!("pending-{i}"), "mag.loaded")?;
                if loaded["artifact"] != built["artifact"] {
                    return Err(format!("unexpected artifact for pending-{i}"));
                }
            }
            send(
                &mut stdin,
                "event",
                json!({"kind":"mag.ping","id":"after-drain"}),
            )?;
            receive("after-drain", "mag.pong")?;
            None
        } else {
            Some(writer)
        };
        // MAG quits at EOF on its stdin while the manifest writer stays open.
        drop(stdin);
        let status = exit_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| format!("MAG exit after EOF: {e}"));
        drop(held_writer);
        status?.map_err(|e| e.to_string())
    })();
    if exit.is_err() {
        let _ = Command::new("/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    let stderr = fs::read_to_string(stderr).unwrap();
    let status = exit.unwrap_or_else(|error| panic!("MAG queue witness: {error}\n{stderr}"));
    assert!(status.success(), "{stderr}");
    assert!(stderr.contains("stdin closed; exiting"), "{stderr}");
    reader.join().unwrap();
    assert!(
        rx.try_recv().is_err(),
        "duplicate or abandoned compile reply"
    );
}

#[path = "../../tests/mag_checkout.rs"]
mod mag_checkout;
