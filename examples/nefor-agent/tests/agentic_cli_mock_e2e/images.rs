//! Images in saved sessions: each is saved once, and what refers to it finds it again.

use super::{
    deadline,
    nefor::{Nefor, Seen},
};

fn finished(seen: &Seen) -> serde_json::Value {
    seen.answer();
    seen.turn()
}

fn printed(seen: &Seen) -> &str {
    assert_eq!(seen.code(), Some(0), "{seen:?}");
    seen.stdout.trim()
}

#[test]
fn example_file_image_is_recorded_once_and_restored_without_effects() {
    if deadline::supervise() {
        return;
    }
    use serde_json::Value;
    use std::fs;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a+X8AAAAASUVORK5CYII=";
    let nefor = Nefor::new(include_str!("image_occurrence_provider.lua"));
    let dir = nefor.folder();
    fs::write(dir.join("witness.png"), b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0b\x49\x44\x41\x54\x78\xda\x63\xfc\xff\x1f\x00\x03\x03\x02\x00\xef\x9a\xf9\x7f\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82").unwrap();
    let first = nefor.exec(&["--one-shot", "--json", "open image witness"]);
    let result: Value = finished(&first);
    assert_eq!(result["status"], "success", "{result}");
    let id = result["session_id"].as_str().unwrap();
    let path = dir.join("data/nefor/sessions").join(format!("{id}.jsonl"));
    let before = fs::read_to_string(&path).unwrap();
    assert_eq!(
        before.matches(PNG).count(),
        1,
        "one image in the live session"
    );
    let bodies = |log: &str| -> Vec<Value> {
        log.lines()
            .filter_map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                let env: Value = serde_json::from_str(row["payload"].as_str()?).ok()?;
                Some(env["body"].clone())
            })
            .collect()
    };
    let assert_transit_delta = |log: &str, prompt: &str, invocations: usize| {
        let events = bodies(log);
        let phases: Vec<_> = events
            .iter()
            .filter(|b| b["kind"] == "mag.host.input")
            .map(|b| &b["packet"]["value"])
            .collect();
        assert_eq!(phases.len(), 1, "one lead input group: {phases:?}");
        assert_eq!(phases[0]["constructor"], "Begin");
        let messages = phases[0]["value"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1, "Begin carries only the new user message");
        assert_eq!(messages[0]["content"], prompt);
        let requests: Vec<_> = events
            .iter()
            .filter(|b| b["kind"] == "conversation.provider.invoke")
            .collect();
        assert_eq!(requests.len(), invocations);
        for request in requests {
            let keys: std::collections::BTreeSet<_> = request
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                [
                    "approval_policy",
                    "conversation_id",
                    "invocation",
                    "kind",
                    "model",
                    "provider",
                    "provider_options",
                    "reasoning_effort",
                    "request_id",
                    "tool_specs",
                    "tools",
                    "watermark"
                ]
                .into_iter()
                .collect(),
                "generate conveys identity and configuration, not conversation history"
            );
        }
    };
    assert_transit_delta(&before, "open image witness", 2);
    let source = bodies(&before)
        .into_iter()
        .find(|b| b["output"]["data"] == PNG)
        .unwrap();
    assert_eq!(source["kind"], "action.result");
    assert!(source["image_occurrence"].is_string());
    let accepted = bodies(&before)
        .into_iter()
        .find(|b| {
            b["kind"] == "conversation.fact.recorded"
                && b["event"]["result"]["occurrence"] == source["image_occurrence"]
        })
        .unwrap();
    assert!(accepted["event"]["sequence"].is_number());
    fs::remove_file(dir.join("witness.png")).unwrap();
    let resume_args = ["--one-shot", "resume", id, "fresh image witness"];
    let resumed = nefor.exec(&resume_args);
    assert_eq!(printed(&resumed), "resumed image");
    let after = fs::read_to_string(&path).unwrap();
    let tail = after
        .strip_prefix(&before)
        .expect("import preserved the original prefix");
    assert_eq!(after.matches(PNG).count(), 1);
    assert_transit_delta(tail, "fresh image witness", 1);
    // The journal keeps the boot prefix, which holds executor instruction
    // discovery's git_worktree_root lookups; those are not effects.
    assert!(!bodies(tail).iter().any(|b| matches!(
        b["kind"].as_str(),
        Some("tool.invoke" | "action.request" | "conversation.diagnostic")
    ) && b["operation"] != "git_worktree_root"));

    let source_row = before.lines().find(|line| line.contains(PNG)).unwrap();
    // A pre-reference session only needs the original accepted event with inline bytes.
    let inline = before
        .lines()
        .filter(|line| *line != source_row)
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            if let Some(payload) = row["payload"].as_str() {
                if let Ok(mut env) = serde_json::from_str::<Value>(payload) {
                    if env["body"] == accepted {
                        env["body"]["event"]["result"] = source["output"].clone();
                        row["payload"] = Value::String(env.to_string());
                        return row.to_string();
                    }
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&path, &inline).unwrap();
    let resumed = nefor.exec(&resume_args);
    assert_eq!(printed(&resumed), "resumed image");
    let after_inline = fs::read_to_string(&path).unwrap();
    assert!(after_inline.starts_with(&inline));
    assert_eq!(after_inline.matches(PNG).count(), 1);

    // The row with the bytes is gone, or it comes too late.
    let accepted_line = before
        .lines()
        .find(|line| line.contains("tool_result_recorded") && line.contains("fact.recorded"))
        .unwrap();
    let lost = before.replace(&format!("{source_row}\n"), "");
    let late = lost.replace(accepted_line, &format!("{accepted_line}\n{source_row}"));
    for damaged in [lost, late] {
        fs::write(&path, &damaged).unwrap();
        let rejected = nefor.exec(&["--one-shot", "--json", "resume", id, "fresh image witness"]);
        assert_eq!(rejected.code(), Some(2), "{rejected:?}");
        assert!(
            rejected.stderr.contains("missing_image_occurrence"),
            "{rejected:?}"
        );
        for event in rejected.events() {
            assert!(event["session_id"].is_null(), "{event}");
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
    }
    let observations: Vec<Value> = fs::read_to_string(dir.join("image-provider.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        observations
            .iter()
            .map(|b| b["phase"].as_str().unwrap())
            .collect::<Vec<_>>(),
        &["initial", "live", "resume", "resume"][..],
        "one provider request per invocation"
    );
    for observation in &observations[1..] {
        let messages = observation["messages"].as_array().unwrap();
        let user: Vec<_> = messages
            .iter()
            .filter(|m| m["role"] == "user")
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        if observation["phase"] == "resume" {
            assert_eq!(user, ["open image witness", "fresh image witness"]);
        } else {
            assert_eq!(user, ["open image witness"]);
        }
        let tools: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["content"]["data"], PNG);
        assert_eq!(tools[0]["content"]["media_type"], "image/png");
        assert_eq!(tools[0]["content"]["filename"], "witness.png");
    }
}

const IMAGE_WITNESS_BYTES: &[u8] = b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0b\x49\x44\x41\x54\x78\xda\x63\xfc\xff\x1f\x00\x03\x03\x02\x00\xef\x9a\xf9\x7f\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82";
const IMAGE_WITNESS_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a+X8AAAAASUVORK5CYII=";

fn assert_linked_image_slot(terminal: &serde_json::Value, image: &serde_json::Value) {
    let [slot] = terminal["result"]["value"]["results"]
        .as_array()
        .unwrap()
        .as_slice()
    else {
        panic!("expected one image slot: {terminal}");
    };
    assert_eq!(slot["id"], "linked-image-call");
    assert_eq!(slot["name"], "read_image");
    assert_eq!(slot["output"], *image);
}

fn stage_image_terminal() -> Nefor {
    use serde_json::json;
    use std::fs;
    let mut nefor = Nefor::new(
        r#"
local mock = require("libs.mock-provider")
return { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "tool" then return mock.text("standalone image finished") end
  local id = "call_first_image"
  for _, message in ipairs(request.messages) do
    if message.role == "tool" then id = "call_second_image" end
  end
  return mock.tool_calls {{id=id, name="mag-apply", arguments={file="witness.mag",content=[=[
import nefor.{>>>, ToolApprovalPolicy, ToolCalls, Toolset, compile_graph, source, tool_call, tools}
let readers = Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["read_image"]}
let batch = ToolCalls {calls: [
  tool_call("img-a", "read_image", read_json("first.json")),
  tool_call("img-b", "read_image", read_json("second.json")),
]}
compile_graph(source("requests", batch) >>> tools("read", readers))
]=]}}}
end }
"#,
    );
    let modules = nefor.config("mag/lib");
    let dir = nefor.folder();
    let png = IMAGE_WITNESS_BYTES;
    fs::write(dir.join("witness.png"), png).unwrap();
    fs::create_dir(dir.join("other")).unwrap();
    fs::write(dir.join("other/witness.png"), [png, b"second"].concat()).unwrap();
    for (name, image) in [
        ("first.json", "witness.png"),
        ("second.json", "other/witness.png"),
    ] {
        fs::write(
            modules.join(name),
            json!({"path": dir.join(image)}).to_string(),
        )
        .unwrap();
    }
    nefor
}

#[test]
fn the_result_of_a_workflow_names_images_that_the_session_has_once() {
    if deadline::supervise() {
        return;
    }
    use serde_json::Value;
    use std::fs;

    let nefor = stage_image_terminal();
    let dir = nefor.folder();
    let output = nefor.exec(&["--one-shot", "--json", "run standalone image"]);
    let result: Value = finished(&output);
    let mut logs = fs::read_dir(dir.join("data/nefor/sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
    let path = logs.next().unwrap();
    let log = fs::read_to_string(&path).unwrap();
    assert!(logs.next().is_none());
    let rows: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let env = |row: &Value| {
        serde_json::from_str::<Value>(row["payload"].as_str().unwrap_or_default())
            .unwrap_or_default()
    };
    let terminal = rows
        .iter()
        .position(|row| {
            let e = env(row);
            e["from"] == "mag"
                && e["body"]["kind"] == "mag.run_result"
                && e["body"]["result"]["value"]["results"][0]["id"] == "img-a"
        })
        .unwrap_or_else(|| panic!("no standalone ToolHandle in bus log: {result}"));
    let raw = env(&rows[terminal])["body"].clone();
    assert_eq!(raw["status"], "completed");
    assert!(raw["in_reply_to"].is_string());
    let mut starts = rows.iter().map(env).filter_map(|e| {
        (e["from"] == "mag" && e["body"]["kind"] == "mag.run_started").then(|| e["body"].clone())
    });
    let lead = starts.clone().find(|b| b["principal"] == "lead").unwrap();
    let child = starts.find(|b| b["run_id"] == raw["run_id"]).unwrap();
    let lead_id = lead["run_id"].as_str().unwrap();
    assert!(lead.get("parent_run_id").is_none());
    assert_ne!(child["run_id"], lead_id);
    assert_eq!(child["parent_run_id"], lead_id);
    assert_eq!(
        raw["result"]["semantic_type"]["name"],
        "nefor.wire.ToolHandle"
    );
    // What the result has in place of each image, and the row with its bytes.
    let images = |body: &Value| -> Vec<Value> {
        let results = body["result"]["value"]["results"].as_array().unwrap();
        results.iter().map(|slot| slot["output"].clone()).collect()
    };
    let source_of = |rows: &[Value], image: &Value| {
        rows.iter()
            .position(|row| {
                let b = &env(row)["body"];
                b["kind"] == "action.result" && b["image_occurrence"] == image["occurrence"]
            })
            .unwrap()
    };
    let first_images = images(&raw);
    assert_eq!(first_images.len(), 2);
    let mut sources = Vec::new();
    for (offset, image) in first_images.iter().enumerate() {
        assert!(image.get("data").is_none());
        let index = source_of(&rows, image);
        assert!(index < terminal);
        sources.push(index);
        let bytes = env(&rows[index])["body"]["output"]["data"]
            .as_str()
            .unwrap()
            .to_owned();
        if offset == 0 {
            assert_eq!(bytes, IMAGE_WITNESS_PNG);
        } else {
            assert_ne!(bytes, IMAGE_WITNESS_PNG);
        }
        assert_eq!(log.matches(&bytes).count(), 1);
    }

    // A real second engine opens the same session and starts the same local
    // counters for actions. Reuse the two names but not their bytes.
    let session_id = path.file_stem().unwrap().to_str().unwrap();
    let new_files = ["witness.png", "other/witness.png"];
    for (name, suffix) in new_files.iter().zip([b"third", b"four!"]) {
        fs::write(dir.join(name), [IMAGE_WITNESS_BYTES, suffix].concat()).unwrap();
    }
    let resumed = nefor.exec(&[
        "--one-shot",
        "resume",
        session_id,
        "run fresh standalone image",
    ]);
    assert_eq!(printed(&resumed), "standalone image finished");
    let after = fs::read_to_string(&path).unwrap();
    let tail = after
        .strip_prefix(&log)
        .expect("cold opening rewrote history");
    let all: Vec<Value> = after
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let new_terminal = (rows.len()..all.len())
        .find(|&index| {
            let e = env(&all[index]);
            e["from"] == "mag"
                && e["body"]["kind"] == "mag.run_result"
                && e["body"]["result"]["value"]["results"][0]["id"] == "img-a"
        })
        .expect("fresh image terminal");
    let fresh = env(&all[new_terminal])["body"].clone();
    assert_eq!(fresh["status"], "completed");
    assert_ne!(fresh["run_id"], raw["run_id"]);
    let fresh_images = images(&fresh);
    assert_eq!(fresh_images.len(), first_images.len());
    let requests: Vec<_> = all[rows.len()..]
        .iter()
        .map(env)
        .filter(|e| e["body"]["kind"] == "action.request" && e["body"]["operation"] == "read_image")
        .collect();
    assert_eq!(requests.len(), 2, "only the new tool calls may execute");
    for (offset, (old, new)) in first_images.iter().zip(&fresh_images).enumerate() {
        assert_ne!(old["occurrence"], new["occurrence"]);
        assert!(new.get("data").is_none());
        let old_source = env(&all[sources[offset]])["body"].clone();
        let index = source_of(&all, new);
        assert!((rows.len()..new_terminal).contains(&index));
        let new_source = env(&all[index])["body"].clone();
        assert_eq!(old_source["caller"], new_source["caller"]);
        let old_bytes = old_source["output"]["data"].as_str().unwrap();
        let new_bytes = new_source["output"]["data"].as_str().unwrap();
        assert_ne!(old_bytes, new_bytes);
        assert_eq!(tail.matches(old_bytes).count(), 0);
        assert_eq!(after.matches(new_bytes).count(), 1);
    }
}

fn stage_linked_image() -> Nefor {
    use serde_json::json;
    use std::fs;

    let mut nefor = Nefor::new(include_str!("linked_image_provider.lua"));
    let module = nefor.config("mag/lib/linked.json");
    let dir = nefor.folder();
    let input = dir.join("witness.png");
    fs::write(&input, IMAGE_WITNESS_BYTES).unwrap();
    fs::write(module, json!({"path": input}).to_string()).unwrap();
    nefor
}

#[test]
fn saved_image_producers_stay_distinct_on_third_opening() {
    if deadline::supervise() {
        return;
    }
    use serde_json::{json, Value};
    use std::fs;

    const SECOND_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0bIDAT\x78\x9c\x63\x60\xf8\x0f\x00\x01\x02\x01\x00\x42\xbe\xbc\x68\x00\x00\x00\x00IEND\xae\x42\x60\x82";
    const SECOND_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGNg+A8AAQIBAEK+vGgAAAAASUVORK5CYII=";
    const FRESH: &str = "fresh after linked image import";

    let nefor = stage_linked_image();
    let dir = nefor.folder();
    let input = dir.join("witness.png");
    let first = nefor.exec(&["--one-shot", "--json", "run linked image"]);
    let first: Value = finished(&first);
    assert_eq!(first["answer"], "linked image finished");
    let id = first["session_id"].as_str().unwrap();
    let transcript = dir.join("data/nefor/sessions").join(format!("{id}.jsonl"));
    let saved_a = fs::read_to_string(&transcript).unwrap();

    // B appends its own original rows; neither producer's rows are manufactured
    // or rewritten for C. The same configured route reads a different PNG.
    fs::write(&input, SECOND_BYTES).unwrap();
    let reopen = |prompt| nefor.exec(&["--one-shot", "resume", id, prompt]);
    assert_eq!(
        printed(&reopen("run linked image again")),
        "linked image finished"
    );
    let saved_ab = fs::read_to_string(&transcript).unwrap();
    let saved_b = saved_ab
        .strip_prefix(&saved_a)
        .expect("B rewrote A's durable prefix");
    fs::remove_file(input).unwrap();

    let rows = |text: &str| -> Vec<Value> {
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let decode = |row: &Value| -> Value {
        row["payload"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    };
    let one = |text: &str, from: &str, kind: &str, pred: &dyn Fn(&Value) -> bool| -> Value {
        let found: Vec<_> = rows(text)
            .iter()
            .map(decode)
            .filter(|e| e["from"] == from && e["body"]["kind"] == kind && pred(&e["body"]))
            .collect();
        assert_eq!(found.len(), 1, "expected one {from}/{kind}");
        found[0]["body"].clone()
    };
    let producer = |text| {
        one(text, "sessions", "sessions.session_start", &|b| {
            b["session_id"] == id
        })["producer_id"]
            .clone()
    };
    let a = producer(&saved_a);
    let b = producer(saved_b);
    assert!(a.is_string() && b.is_string());
    assert_ne!(a, b);

    let mut identities = Vec::new();
    for (segment, png) in [(&*saved_a, IMAGE_WITNESS_PNG), (saved_b, SECOND_PNG)] {
        let execute = one(segment, "mag", "basic-tools.file.execute", &|e| {
            e["name"] == "read_image"
        });
        assert_eq!(execute["subscribed"], true);
        let source = one(segment, "actions", "action.result", &|e| {
            e["image_occurrence"].is_string()
        });
        let caller = source["caller"].as_str().unwrap();
        let request = one(segment, caller, "action.request", &|e| {
            e["operation"] == "read_image"
        });
        assert!(request["id"].is_string());
        assert_eq!(request["id"], source["id"]);
        assert_eq!(request["image_reference"], true);
        identities.push((
            source["id"].clone(),
            source["caller"].clone(),
            source["image_occurrence"].clone(),
        ));

        let media =
            json!({"type":"media", "filename":"witness.png", "media_type":"image/png", "data":png});
        assert_eq!(source["output"], media);
        let terminal = one(segment, "mag", "mag.run_result", &|e| {
            e["result"]["value"]["results"][0]["id"] == "linked-image-call"
        });
        assert_eq!(terminal["status"], "completed");
        let reference = json!({"type":"media", "filename":"witness.png", "media_type":"image/png", "occurrence":source["image_occurrence"]});
        assert_linked_image_slot(&terminal, &reference);
    }
    assert_eq!(
        identities[0].0, identities[1].0,
        "action ID must really collide"
    );
    assert_eq!(
        identities[0].1, identities[1].1,
        "caller must really collide"
    );
    assert_ne!(
        identities[0].2, identities[1].2,
        "occurrences must not collide"
    );

    nefor.hook(include_str!("linked_image_barrier.lua"));
    assert_eq!(printed(&reopen(FRESH)), "fresh import turn finished");
    let load = |name| fs::read_to_string(dir.join(name)).unwrap();
    let disk = load("linked-cold-disk.jsonl");
    let bus = load("linked-cold-bus.jsonl");
    let tail = disk
        .strip_prefix(&saved_ab)
        .expect("C rewrote the durable prefix");
    let c = producer(tail);
    assert!(c.is_string() && c != a && c != b);
    assert!(fs::read_to_string(&transcript).unwrap().starts_with(&disk));
    let starts: Vec<_> = rows(&bus)
        .iter()
        .map(decode)
        .filter(|event| event["body"]["kind"] == "sessions.session_start")
        .collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["body"]["session_id"], id);
    assert_eq!(starts[0]["body"]["producer_id"], c);
    for png in [IMAGE_WITNESS_PNG, SECOND_PNG] {
        assert_eq!(
            disk.matches(png).count(),
            1,
            "one durable payload per reference"
        );
        assert_eq!(
            bus.matches(png).count(),
            0,
            "saved image bytes belong only in the file"
        );
    }
    let ingress = load("linked-ingress.jsonl");
    let [delivered]: [Value; 1] = rows(&ingress)
        .try_into()
        .expect("C may only deliver its new completion request");
    assert_eq!(delivered["peer"], "mock-plugin");
    let completion = decode(&delivered);
    let last = completion["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], FRESH);
    let lookups: Vec<Value> = rows(tail)
        .iter()
        .map(decode)
        .filter(|event| {
            event["body"]["kind"] == "action.request"
                && event["body"]["operation"] == "git_worktree_root"
        })
        .map(|event| event["body"]["id"].clone())
        .collect();
    for row in rows(tail) {
        let event = decode(&row);
        if lookups.contains(&event["body"]["id"]) {
            continue;
        }
        assert!(!matches!(
            event["body"]["kind"].as_str(),
            Some("action.request" | "action.result" | "basic-tools.file.execute")
        ));
    }
}
