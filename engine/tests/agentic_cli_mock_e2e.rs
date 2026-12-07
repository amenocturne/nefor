//! Headless example agent acceptance: the real engine/plugins, deterministic provider,
//! closed stdin, and a plugin directory in which no TUI executable exists.
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

fn binaries() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|p| if p.is_absolute() { p } else { root().join(p) })
        .unwrap_or_else(|| root().join("target"))
        .join("debug")
}

#[derive(Clone, Copy)]
enum Intervention<'a> {
    None,
    Sigint {
        started_runs: usize,
    },
    KillPlugin {
        executable: &'a str,
        require_descendant: bool,
    },
}

fn run(dir: &Path, args: &[&str]) -> Output {
    run_inner(dir, args, Intervention::None, &[])
}

fn run_with_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    run_inner(dir, args, Intervention::None, env)
}

fn processes() -> Vec<(u32, u32, u32, String)> {
    let output = Command::new("/bin/ps")
        .env_clear()
        .args(["-axo", "pid=,ppid=,pgid=,command="])
        .output()
        .expect("list fixture processes");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                line.to_owned(),
            ))
        })
        .collect()
}

// Plugins are children of the broker, which the public `nefor` launches.
fn plugin_process(launcher: u32, executable: &str) -> Option<(u32, u32)> {
    let table = processes();
    let mut descendants = std::collections::HashSet::from([launcher]);
    while let Some(pid) = table
        .iter()
        .find(|(pid, ppid, _, _)| descendants.contains(ppid) && !descendants.contains(pid))
        .map(|(pid, _, _, _)| *pid)
    {
        descendants.insert(pid);
    }
    table.into_iter().find_map(|(pid, ppid, pgid, command)| {
        let binary = command
            .split_whitespace()
            .nth(3)
            .and_then(|path| Path::new(path).file_name())
            .and_then(|name| name.to_str());
        (descendants.contains(&ppid) && binary == Some(executable)).then_some((pid, pgid))
    })
}

fn group_is_empty(group: u32) -> bool {
    !processes().into_iter().any(|(_, _, pgid, _)| pgid == group)
}

fn accepted_session_text(dir: &Path, prompt: &str) -> String {
    std::fs::read_dir(dir.join("data/nefor/sessions"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .find(|text| text.contains(prompt))
        .unwrap_or_default()
}

fn run_inner(
    dir: &Path,
    args: &[&str],
    intervention: Intervention<'_>,
    extra_env: &[(&str, &str)],
) -> Output {
    // Test-only local classifier package keeps every process witness offline.
    // The distribution and its production archive pin remain unchanged.
    if !dir.join("fixture-config").exists() {
        assert!(Command::new("/bin/cp")
            .arg("-R")
            .arg(root().join("examples/nefor-agent"))
            .arg(dir.join("fixture-config"))
            .status()
            .unwrap()
            .success());
    }
    // The broker classifies commands only with the attested da release from
    // a prepared data root, so every run uses the real binary. The example
    // agent's dev package loader still resolves its own `da` package.
    let real = std::env::var_os("NEFOR_TEST_REAL_DA")
        .expect("set NEFOR_TEST_REAL_DA to the attested da 0.3.0 executable");
    let da = dir.join("da-fixture/bin");
    std::fs::create_dir_all(&da).unwrap();
    let classifier = da.join("da");
    let _ = std::fs::remove_file(&classifier);
    std::os::unix::fs::symlink(&real, &classifier).unwrap();
    let packages = dir.join("data/nefor/packages");
    let attested = packages.join("da/tag-v0%2e3%2e0/bin/da");
    if !attested.exists() {
        std::fs::create_dir_all(attested.parent().unwrap()).unwrap();
        std::fs::copy(&real, &attested).unwrap();
        std::fs::write(packages.join("prepared.lock"), "").unwrap();
    }
    // Match the flow fixtures: substitute only the copied classifier's source.
    let packages = dir.join("fixture-config/config/packages.lua");
    let source = std::fs::read_to_string(&packages).unwrap();
    let marker = r#"da = { name = "da","#;
    let fixture = serde_json::to_string(&dir.join("da-fixture")).unwrap();
    let local = format!("{marker} dev = {fixture},");
    if !source.contains(&local) {
        assert_eq!(source.matches(marker).count(), 1);
        std::fs::write(packages, source.replace(marker, &local)).unwrap();
    }
    // Keep the fixture isolated while passing through the prepared native Lua tree.
    let lua_dependencies = std::env::var_os("NEFOR_LUA_DEPENDENCIES_ROOT")
        .filter(|path| !path.is_empty())
        .map(|path| root().join(path))
        .unwrap_or_else(|| root().join("target/lua-dependencies"));
    let fixture_config = dir.join("fixture-config");
    let mut cmd = Command::new(binaries().join("nefor"));
    cmd.env_clear()
        .env("NEFOR_LUA_DEPENDENCIES_ROOT", lua_dependencies)
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.join("home"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("NEFOR_DEV_DIR", root())
        .env("NEFOR_RUNTIME_ROOT", root())
        .env("NEFOR_TEST_PROMPT_CONFIG_ROOT", &fixture_config)
        .env("CARGO_TARGET_DIR", binaries().parent().unwrap())
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env(
            "NEFOR_MOCK_PROVIDER_SCRIPT",
            if dir
                .join("fixture-config/mock-provider/acceptance.lua")
                .exists()
            {
                dir.join("fixture-config/mock-provider/acceptance.lua")
            } else {
                root().join("engine/tests/agentic_cli_mock_e2e/provider.lua")
            },
        )
        .env("NEFOR_STARTUP_TIMEOUT_MS", "10000")
        .env("OPENAI_PROVIDER_API_KEY", "offline-sentinel")
        .arg("--config")
        .arg(&fixture_config)
        .arg("run")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let fixture = fixture_config.join("test-fixture.lua");
    if fixture.is_file() {
        cmd.env("NEFOR_TEST_EXAMPLE_FIXTURE", &fixture);
    }
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    let mut child = cmd.spawn().expect("spawn headless engine");
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let drain = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let out = drain(Box::new(stdout));
    let err = drain(Box::new(stderr));
    let prompt = args
        .windows(2)
        .find_map(|pair| (pair[0] == "--prompt").then_some(pair[1]))
        .unwrap_or_default();
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut intervened = false;
    let mut killed_process_groups = Vec::new();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if !intervened {
            let persisted = accepted_session_text(dir, prompt);
            let started_runs = persisted.matches("mag.run_started").count();
            let target = match intervention {
                Intervention::None => None,
                Intervention::Sigint {
                    started_runs: required,
                } if started_runs >= required => Some((child.id(), "-INT")),
                Intervention::KillPlugin {
                    executable,
                    require_descendant,
                } if started_runs >= 1 => {
                    plugin_process(child.id(), executable).and_then(|(pid, group)| {
                        let child_groups = processes()
                            .into_iter()
                            .filter_map(|(_, ppid, pgid, _)| (ppid == pid).then_some(pgid))
                            .collect::<Vec<_>>();
                        let same_group_descendant = processes()
                            .into_iter()
                            .any(|(member, _, pgid, _)| pgid == group && member != pid);
                        if require_descendant && child_groups.is_empty() && !same_group_descendant {
                            return None;
                        }
                        killed_process_groups.push(group);
                        killed_process_groups.extend(child_groups);
                        Some((pid, "-TERM"))
                    })
                }
                _ => None,
            };
            if let Some((pid, signal)) = target {
                assert!(Command::new("/bin/kill")
                    .env_clear()
                    .args([signal, &pid.to_string()])
                    .status()
                    .unwrap()
                    .success());
                intervened = true;
            }
        }
        if Instant::now() >= deadline {
            let _ = Command::new("/bin/kill")
                .env_clear()
                .args(["-KILL", "--", &format!("-{}", child.id())])
                .status();
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "headless request timed out; retained artifacts: {}",
                dir.display()
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    if !matches!(intervention, Intervention::None) {
        assert!(intervened, "the test must intervene after accepted work");
    }
    for group in killed_process_groups {
        let cleanup_deadline = Instant::now() + Duration::from_secs(2);
        while !group_is_empty(group) && Instant::now() < cleanup_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            group_is_empty(group),
            "runtime left descendants in process group {group}"
        );
    }
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn assert_canonical_settlement(dir: &Path, output: &Output, minimum_runs: usize) {
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let session_id = result["session_id"].as_str().expect("result session id");
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session_id}.jsonl")),
    )
    .unwrap();
    let mut started = std::collections::HashSet::new();
    let mut terminal = std::collections::HashSet::new();
    let mut request_completed = None;
    for line in persisted.lines().skip(1) {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let envelope: serde_json::Value = serde_json::from_str(payload).unwrap();
        let body = &envelope["body"];
        match body["kind"].as_str() {
            Some("mag.run_started") => {
                started.insert(body["run_id"].as_str().unwrap().to_owned());
            }
            Some("mag.run_result") => {
                terminal.insert(body["run_id"].as_str().unwrap().to_owned());
            }
            Some("agentic_loop.request_completed")
                if body["request_id"] == result["request_id"] =>
            {
                request_completed = Some(body.clone())
            }
            _ => {}
        }
    }
    assert!(
        started.len() >= minimum_runs,
        "expected real child/descendant run"
    );
    assert_eq!(
        started, terminal,
        "every accepted MAG run must settle canonically"
    );
    let completion = request_completed.expect("correlated request completion must be durable");
    assert_eq!(
        completion["status"], result["status"],
        "stdout status must equal durable request completion"
    );
    assert_eq!(
        completion["error"], result["error"],
        "stdout error must equal durable request completion"
    );
    assert!(
        result["status"] == "interrupted" || result["status"] == "error",
        "CLI output is emitted only after sessions.flush_done"
    );
}

// A killed peer can first be observed through a failed write/delivery, or
// through its OS exit. Protect failure attribution and canonical settlement,
// not which asynchronous observation wins on a particular platform.
fn assert_plugin_loss(dir: &Path, output: &Output, plugin: &str) {
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let session_id = result["session_id"].as_str().unwrap();
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session_id}.jsonl")),
    )
    .unwrap();
    let mut process_terminated = false;
    let mut capability_unavailable = false;
    for line in persisted.lines().skip(1) {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let envelope: serde_json::Value = serde_json::from_str(payload).unwrap();
        let body = &envelope["body"];
        if body["kind"] == "agentic_loop.request_completed"
            && body["request_id"] == result["request_id"]
        {
            break;
        }
        match body["kind"].as_str() {
            Some("engine.plugin_process_terminated") if body["plugin"] == plugin => {
                assert_eq!(body["outcome"]["kind"], "signal");
                assert_eq!(body["outcome"]["signal"], 15);
                process_terminated = true;
            }
            Some("engine.plugin_transport_failed" | "engine.plugin_delivery_lost")
                if body["plugin"] == plugin =>
            {
                capability_unavailable = true;
            }
            Some("ncp.delivery_failed") if body["peer"] == plugin => {
                capability_unavailable = true;
            }
            _ => {}
        }
    }
    match result["error"]["code"].as_str() {
        Some("plugin_terminated") => {
            assert!(
                process_terminated,
                "exit diagnostic requires the killed peer's OS fact"
            );
            assert_eq!(
                result["error"]["message"],
                format!("Required runtime process terminated: {plugin}")
            );
        }
        Some("capability_lost") => {
            // The lead-workflow capability observer owns gate delivery loss;
            // provider death is still owned by the CLI's required-peer handler.
            assert_eq!(plugin, "tool-gate");
            assert!(
                capability_unavailable,
                "capability diagnostic requires a delivery fault before completion"
            );
            assert_eq!(result["error"]["authority"], plugin);
            assert_eq!(result["error"]["outcome"], "unknown");
            assert!(result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("unknown"));
        }
        other => panic!("unexpected plugin-loss diagnostic: {other:?}: {result}"),
    }
    assert_eq!(result["status"], "error");
    assert_canonical_settlement(dir, output, 1);
}

fn assert_authority_loss(dir: &Path, output: &Output) {
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "error");
    assert_eq!(result["error"]["code"], "mag_authority_lost");
    assert_eq!(result["error"]["outcome"], "unknown");
    let session_id = result["session_id"].as_str().expect("result session id");
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session_id}.jsonl")),
    )
    .unwrap();
    let mut started = std::collections::HashSet::new();
    let mut terminal = std::collections::HashSet::new();
    let mut completion = None;
    for line in persisted.lines().skip(1) {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let envelope: serde_json::Value = serde_json::from_str(payload).unwrap();
        let body = &envelope["body"];
        match body["kind"].as_str() {
            Some("mag.run_started") => {
                started.insert(body["run_id"].as_str().unwrap().to_owned());
            }
            Some("mag.run_result") => {
                terminal.insert(body["run_id"].as_str().unwrap().to_owned());
            }
            Some("agentic_loop.request_completed")
                if body["request_id"] == result["request_id"] =>
            {
                completion = Some(body.clone());
            }
            _ => {}
        }
    }
    assert!(
        !started.is_empty(),
        "MAG must die after accepting real work"
    );
    assert!(
        started.difference(&terminal).next().is_some(),
        "authority loss must not be fabricated as mag.run_result"
    );
    let completion = completion.expect("authority loss completion must be persisted before stdout");
    assert_eq!(completion["status"], result["status"]);
    assert_eq!(completion["error"], result["error"]);
}

fn success(out: &Output) -> String {
    assert!(
        out.status.success(),
        "status={:?}\nstderr={}\nstdout={}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!out.stdout.contains(&0x1b), "no terminal escapes");
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn change_startup_toolsets(dir: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    let path = dir.join("fixture-config/mag/lib/nefor/toolsets.json");
    let mut sets = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    change(&mut sets);
    std::fs::write(path, serde_json::to_vec_pretty(&sets).unwrap()).unwrap();
}

#[test]
fn example_rejects_object_tool_lists_before_session_activation() {
    for set in ["lead", "read_only", "general"] {
        let dir = isolated_example("object-tool-list-");
        change_startup_toolsets(&dir, |sets| {
            sets[set]["tools"] = serde_json::json!({});
        });
        let init = dir.join("fixture-config/init.lua");
        let original = std::fs::read_to_string(&init).unwrap();
        std::fs::write(
            init,
            format!(
                "{}\n{original}",
                r#"
nefor.bus.on_event("chat.input.submit", function()
  local file = assert(io.open("unexpected-submit", "w"))
  file:close()
end)
"#,
            ),
        )
        .unwrap();
        let output = run(&dir, &["--frontend", "cli", "--prompt", "must not submit"]);
        assert!(
            !dir.join("data/nefor/sessions").exists(),
            "{set}: activated a session with tools:{{}}"
        );
        assert!(!dir.join("unexpected-submit").exists(), "{set}: submitted");
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains(&format!(
                "toolset `{set}` field `tools` must be an array of tool names"
            )),
            "{error}"
        );
    }
}

#[test]
fn example_accepts_empty_tool_lists() {
    let dir = isolated_example("empty-tool-list-");
    change_startup_toolsets(&dir, |sets| {
        for set in ["lead", "read_only", "general"] {
            sets[set]["tools"] = serde_json::json!([]);
        }
    });
    std::fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        r#"local mock = require("libs.mock-provider")
mock.serve { respond = function() return mock.text("empty tool lists accepted") end }"#,
    )
    .unwrap();
    let prompt = "empty tool list probe";
    let output = run(&dir, &["--frontend", "cli", "--prompt", prompt]);
    assert!(success(&output).contains("empty tool lists accepted"));
    assert!(accepted_session_text(&dir, prompt).contains("chat.input.submit"));
}

#[test]
fn example_rejects_bad_toolset_membership_before_session_activation() {
    let cases = [
        (
            "general",
            "missing-policy",
            "does not state its approval policy",
        ),
        ("read_only", "write_file", "requires Default"),
        (
            "lead",
            "not_registered",
            "names unregistered tool \x60not_registered\x60",
        ),
        (
            "lead",
            "shell.script",
            "names unregistered tool \x60shell.script\x60",
        ),
        (
            "lead",
            "web_search",
            "names unregistered tool \x60web_search\x60",
        ),
        ("lead", "read_file", "repeats tool \x60read_file\x60"),
    ];
    for (set, member, expected) in cases {
        let dir = isolated_example("bad-toolset-");
        change_startup_toolsets(&dir, |sets| {
            if member == "missing-policy" {
                sets[set].as_object_mut().unwrap().remove("policy");
            } else {
                sets[set]["tools"]
                    .as_array_mut()
                    .unwrap()
                    .push(member.into());
            }
        });
        let output = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--mode",
                "yolo",
                "--prompt",
                "must not run",
            ],
        );
        assert!(
            !output.status.success(),
            "{set}: unexpectedly started with {member}"
        );
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{set}/{member}: {error}");
        assert!(
            !dir.join("data/nefor/sessions").exists(),
            "{set}/{member}: activated a session"
        );
    }
}

#[test]
fn example_validates_and_waits_for_an_aliased_provider_tool_source() {
    let dir = isolated_example("alias-toolset-");
    let alias = r#"
if os.getenv("NEFOR_TEST_WITHHOLD_ALIAS_ADVERTISEMENT") then
  local compositor = require("libs.compositors.provider")
  local spawn_spec = compositor.spawn_spec
  compositor.spawn_spec = function(name, ...)
    local spec, err = spawn_spec(name, ...)
    if name == "web-alias" and spec then spec.source.advertise = function() end end
    return spec, err
  end
  local readiness = require("libs.startup-readiness")
  local wait = readiness.wait
  readiness.wait = function(opts)
    local on_error = opts.on_error
    opts.on_error = function(message, state)
      local file = assert(io.open("readiness-error.txt", "w"))
      file:write(message)
      file:close()
      on_error(message, state)
    end
    return wait(opts)
  end
end
return { extra_providers = { { kind = "chatgpt", name = "web-alias" } } }
"#;
    std::fs::write(dir.join("fixture-config/config/local.lua"), alias).unwrap();
    std::fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        r#"local mock = require("libs.mock-provider")
mock.serve { respond = function() return mock.text("alias startup ok") end }"#,
    )
    .unwrap();
    change_startup_toolsets(&dir, |sets| {
        sets["read_only"]["tools"]
            .as_array_mut()
            .unwrap()
            .push("web_search".into());
    });
    let prompt = "alias startup readiness probe";
    let unavailable = run_with_env(
        &dir,
        &["--frontend", "cli", "--prompt", prompt],
        &[
            ("NEFOR_TEST_WITHHOLD_ALIAS_ADVERTISEMENT", "1"),
            ("NEFOR_STARTUP_TIMEOUT_MS", "2500"),
        ],
    );
    assert!(!unavailable.status.success());
    assert!(unavailable.stdout.is_empty());
    let error = std::fs::read_to_string(dir.join("readiness-error.txt")).unwrap();
    assert!(
        error.contains("missing required tool(s): web_search"),
        "{error}"
    );
    assert!(error.contains("web-alias"), "{error}");
    assert!(accepted_session_text(&dir, prompt).is_empty());
    let answer = run(&dir, &["--frontend", "cli", "--prompt", prompt]);
    assert!(success(&answer).contains("alias startup ok"));
    let session = accepted_session_text(&dir, prompt);
    let setup = session
        .split_once("chat.input.submit")
        .expect("submitted prompt")
        .0;
    assert!(
        setup.lines().any(|line| {
            line.contains("tools.advertise")
                && line.contains("web-alias")
                && line.contains("web_search")
        }),
        "the configured source did not advertise before the prompt"
    );
    assert!(
        setup
            .lines()
            .any(|line| { line.contains("tool.register") && line.contains("web_search") }),
        "the gate did not register the provider's tool before the prompt"
    );
}

#[test]
fn example_inspection_artifact_unlink_keeps_live_and_cold_provider_bytes() {
    run_inspection_artifact_unlink(false);
}

#[test]
fn example_stock_private_inspector_observes_advertised_artifact_unlink() {
    run_inspection_artifact_unlink(true);
}

fn run_inspection_artifact_unlink(native: bool) {
    let dir = isolated_example("inspection-artifact-");
    let config = dir.join("fixture-config");
    std::fs::write(
        config.join("mock-provider/acceptance.lua"),
        include_str!("agentic_cli_mock_e2e/inspection_artifact_provider.lua"),
    )
    .unwrap();
    std::fs::write(
        config.join("inspection_artifact_observer.lua"),
        include_str!("agentic_cli_mock_e2e/inspection_artifact_observer.lua"),
    )
    .unwrap();
    let init = config.join("init.lua");
    let mut code = std::fs::read_to_string(&init).unwrap();
    let legacy = "private_tool_result_lookup_only = true";
    assert_eq!(code.matches(legacy).count(), 1);
    if native {
        std::fs::write(
            config.join("private_inspector_peer.lua"),
            include_str!("agentic_cli_mock_e2e/private_inspection_artifact_peer.lua"),
        )
        .unwrap();
        code = stage_private_inspector_bridge(code);
        write_raw_fixture_tap(&init, code);
    } else {
        // Separately test the reusable legacy manager compatibility path.
        let code = code.replace(legacy, "private_tool_result_lookup_only = false");
        let marker = "local prepare_import\nif private_channel then";
        assert_eq!(code.matches(marker).count(), 1);
        let tap = r#"assert(loadfile(EXAMPLE_ROOT .. "/inspection_artifact_observer.lua"))()"#;
        std::fs::write(init, code.replace(marker, &format!("{tap}\n{marker}"))).unwrap();
    }
    let start = "visible-artifact-prefix\n";
    let tail = "\nonly-in-dump-tail\n";
    let data = format!(
        "{start}{}{tail}",
        "x".repeat(32768 - start.len() - tail.len())
    );
    let input = dir.join("inspection-input.txt");
    std::fs::write(&input, data).unwrap();
    let env = [(
        "GIT_CEILING_DIRECTORIES",
        dir.parent().unwrap().to_str().unwrap(),
    )];
    let first = run_with_env(
        &dir,
        &["--frontend", "cli", "--prompt", "produce advertised output"],
        &env,
    );
    assert_eq!(success(&first).trim(), "live preview received");
    let stderr = String::from_utf8(first.stderr).unwrap();
    let session = stderr
        .lines()
        .find_map(|line| line.strip_prefix("session_id: "))
        .unwrap();
    let preview = std::fs::read(dir.join("live-inspection-preview.bin")).unwrap();
    assert_eq!(
        std::fs::read(dir.join("inspection-unlinked.ready")).unwrap(),
        preview
    );
    let session_log = dir
        .join("data/nefor/sessions")
        .join(format!("{session}.jsonl"));
    let raw = dir.join("raw-append-bus.jsonl");
    let mut live_bytes = 0;
    if native {
        verify_native_inspector_transport(&dir, &session_log, true, 2);
        assert_eq!(
            std::fs::read(dir.join("native-artifact-present.bin")).unwrap(),
            preview
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("live-inspector.receipts")).unwrap(),
            "artifact-present\nartifact-unlinked\n"
        );
        verify_advertised_artifact_log(&raw);
        verify_advertised_artifact_log(&session_log);
        live_bytes = std::fs::metadata(&raw).unwrap().len() as usize;
    }
    std::fs::remove_file(input).unwrap();
    let mut resume_env = env.to_vec();
    if native {
        resume_env.push(("NEFOR_PRIVATE_INSPECTOR_PHASE", "cold"));
    }
    let resumed = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            session,
            "--prompt",
            "use the saved preview",
        ],
        &resume_env,
    );
    assert_eq!(success(&resumed).trim(), "cold preview received");
    assert_eq!(
        std::fs::read(dir.join("cold-inspection-preview.bin")).unwrap(),
        preview
    );
    if native {
        verify_native_inspector_transport(&dir, &session_log, false, 2);
        verify_advertised_artifact_log(&session_log);
        let bytes = std::fs::read(&raw).unwrap();
        for line in std::str::from_utf8(&bytes[live_bytes..]).unwrap().lines() {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let env: serde_json::Value =
                serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
            let body = &env["body"];
            assert!(
                body["kind"] != "action.request" || body["operation"] != "read_file",
                "cold provider preview must not admit another read"
            );
        }
    }
}

fn verify_advertised_artifact_log(path: &Path) {
    let text = std::fs::read_to_string(path).unwrap();
    let mut canonical = 0;
    for line in text.lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let env: serde_json::Value = serde_json::from_str(payload).unwrap();
        let event = &env["body"]["event"];
        let expected = env["from"] == "conversation-manager"
            && env["body"]["kind"] == "conversation.fact.recorded"
            && event["kind"] == "tool_result_recorded"
            && event["full_tool_output_path"].is_string();
        if expected {
            canonical += 1;
            assert!(event["result"].as_str().unwrap().len() <= 32768);
        }
        assert_eq!(
            payload.matches("visible-artifact-prefix").count(),
            usize::from(expected),
            "unexpected unbounded observation in {}",
            path.display()
        );
        assert!(
            !payload.contains("only-in-dump-tail"),
            "dump-only bytes entered {}",
            path.display()
        );
    }
    assert_eq!(canonical, 1);
}

#[test]
fn fresh_resume_reconstructs_exact_tool_result_bytes() {
    run_canonical_tool_result_resume(true, true, StockFeedbackWitness::Eager);
}

#[test]
fn example_live_settlement_appends_are_body_free_and_cold_resume_exact() {
    run_canonical_tool_result_resume(false, false, StockFeedbackWitness::Eager);
}

#[test]
fn example_private_inspector_native_peer_keeps_order_and_text_off_log() {
    run_canonical_tool_result_resume(true, false, StockFeedbackWitness::Eager);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StockFeedbackWitness {
    Eager,
    Confirmed,
    OversizeHint,
    Interleaved,
}

#[test]
fn example_stock_writer_confirmation_removes_only_the_generic_arrival_copy() {
    run_canonical_tool_result_resume(true, true, StockFeedbackWitness::Confirmed);
}

#[test]
fn example_stock_unenrichable_context_snapshot_delivers_and_retains_feedback() {
    run_canonical_tool_result_resume(true, true, StockFeedbackWitness::OversizeHint);
}

#[test]
fn example_stock_unrelated_near_limit_reply_cannot_spend_matched_writer_proof() {
    run_canonical_tool_result_resume(true, true, StockFeedbackWitness::Interleaved);
}

fn stage_private_inspector_bridge(mut code: String) -> String {
    for (old, new) in [
        (
            r#"inspector_transport = startup.frontend == "tui" and require"#,
            "inspector_transport = require",
        ),
        (
            "local local_frontend_actors = {}",
            r#"local local_frontend_actors = {}
do
  local inspector_peer = require("libs.compositors.chat_bridge").spawn_spec({
    executables["mock-plugin"], "--script", EXAMPLE_ROOT .. "/private_inspector_peer.lua",
    "--lua-root", LUA_ROOT,
  }, inspector_transport)
  inspector_peer.terminal = nil
  local_frontend_actors[1] = inspector_peer
end"#,
        ),
        (
            "    required_plugins = {",
            "    required_plugins = {\n      \"nefor-tui\",",
        ),
        (
            "actor.install()",
            r#"do
  local protocol = require("nefor.conversation_protocol")
  local sequence = 0
  nefor.bus.on_event(protocol.inspector_request_pending.kind, function(row, attached)
    if attached or row.historical then return end
    sequence = sequence + 1
    require("core.envelope").emit_as("fixture-inspector-fence", nil, {
      kind = "fixture.inspector_fence", occurrence = sequence,
    })
  end)
end
actor.install()"#,
        ),
    ] {
        assert_eq!(code.matches(old).count(), 1, "fixture hook {old}");
        code = code.replace(old, new);
    }
    code
}

fn write_raw_fixture_tap(init: &Path, code: String) {
    let marker = "local prepare_import\nif private_channel then";
    assert_eq!(code.matches(marker).count(), 1);
    let tap = r#"
local json = nefor.json
nefor.bus.on_entry(function(entry, before_attachment)
  if before_attachment or entry.historical then return end
  local f = assert(io.open('raw-append-bus.jsonl', 'ab'))
  assert(f:write(json.encode({ts=entry.ts,origin=entry.origin,target=entry.target,payload=entry.payload}), '\n'))
  assert(f:close())
end)
"#;
    std::fs::write(init, code.replace(marker, &format!("{tap}\n{marker}"))).unwrap();
}

fn run_canonical_tool_result_resume(
    native_inspector: bool,
    strict: bool,
    feedback: StockFeedbackWitness,
) {
    let dir = isolated_example("canonical-tool-resume-");
    let config = dir.join("fixture-config");
    std::fs::write(
        config.join("mock-provider/acceptance.lua"),
        include_str!("agentic_cli_mock_e2e/tool_resume_provider.lua"),
    )
    .unwrap();
    let init = config.join("init.lua");
    let mut code = std::fs::read_to_string(&init).unwrap();
    if native_inspector {
        std::fs::write(
            config.join("private_inspector_peer.lua"),
            include_str!("agentic_cli_mock_e2e/private_inspector_peer.lua"),
        )
        .unwrap();
        let provider = config.join("mock-provider/acceptance.lua");
        let before = std::fs::read_to_string(&provider).unwrap();
        let needle = r#"  return mock.text(phase .. " tool result received")"#;
        let wait = r#"
  if phase == "live" then
    for _ = 1, 200 do
      local f = io.open("native-inspector.ready", "rb")
      if f then assert(f:close()); break end
      nefor.sleep(20)
    end
    local f = assert(io.open("native-inspector.ready", "rb"), "native inspector did not settle")
    assert(f:close())
  end
"#;
        assert_eq!(before.matches(needle).count(), 1);
        std::fs::write(provider, before.replace(needle, &format!("{wait}{needle}"))).unwrap();
        code = stage_private_inspector_bridge(code);
    }
    if feedback != StockFeedbackWitness::Eager {
        let spawn = "local startup_actors = {";
        let probe = r#"
local original_mag_wire = nefor.engine.deliver
local original_frame_check = nefor.engine.check_frame
local unrelated, causal = "fixture-unrelated-writer-context", nil
local frame_limit = 16 * 1024 * 1024
if os.getenv("NEFOR_TEST_INTERLEAVE_WRITER_READ") == "1" then
  local original_ingress, original_egress = mag.from_plugin, mag.to_plugin
  mag.from_plugin = function(envs)
    for _, env in ipairs(envs) do
      local b = env.body
      if not causal and b.kind == "conversation.context.request" and b.writer_event_ids then
        causal = b.request_id
        local request, injected = {}, {}
        for k, v in pairs(env) do injected[k] = v end
        for k, v in pairs(b) do if k ~= "writer_event_ids" then request[k] = v end end
        request.request_id = unrelated
        injected.body = request
        original_ingress({ injected })
      end
      original_ingress({ env })
    end
  end
  mag.to_plugin = function(envs)
    for i, env in ipairs(envs) do
      local b = env.body
      if b.kind == "conversation.context.snapshot" and b.request_id == unrelated then
        assert(env.from == "conversation-manager" and b.found == true)
        local copy, nested = {}, {}
        for k, v in pairs(env) do copy[k] = v end
        for k, v in pairs(b) do nested[k] = v end
        copy.body = nested
        local function encode()
          return nefor.json.encode({ type = copy.type, from = copy.from, ts = copy.ts, body = nested })
        end
        -- Pad only the private native test frame, not the manager or saved log.
        nested.fixture_padding = ""
        nested.fixture_padding = string.rep("p", frame_limit - 1 - #encode())
        local baseline = encode()
        assert(#baseline + 1 == frame_limit and original_frame_check(baseline))
        envs[i] = copy
      end
    end
    return original_egress(envs)
  end
end
nefor.engine.check_frame = function(wire)
  local decoded = nefor.json.decode(wire)
  if decoded.body and decoded.body.writer_flush_receipts then
    local f = assert(io.open("writer-carrier.preflight", "ab")); f:write(decoded.body.request_id or "other", "\n"); assert(f:close())
    if os.getenv("NEFOR_TEST_REFUSE_WRITER_HINT") == "1" then return nil, { code = "frame_too_large" } end
  end
  return original_frame_check(wire)
end
nefor.engine.deliver = function(peer, wire)
  if peer == "mag" then
    local body = nefor.json.decode(wire).body
    local f = assert(io.open("writer-carrier.egress", "ab"))
    f:write(nefor.json.encode({ kind = body.kind, evidence = body.writer_flush_receipts and #body.writer_flush_receipts or 0,
      request_id = body.request_id, matched = causal ~= nil and body.request_id == causal,
      bytes = #wire + 1, conversation_id = body.conversation_id }), "\n")
    assert(f:close())
  end
  return original_mag_wire(peer, wire)
end
"#;
        assert_eq!(code.matches(spawn).count(), 1);
        code = code.replace(spawn, &format!("{probe}\n{spawn}"));
    }
    write_raw_fixture_tap(&init, code);
    let fixtures: Vec<_> = (1..=4)
        .map(|i| {
            let path = format!("settlement-input-{i}.txt");
            let signature = format!(
                "RESULT-BYTES-{}-{i}-café",
                dir.file_name().unwrap().to_str().unwrap()
            );
            let mut input = format!("{signature}\n");
            input.push_str(&"é".repeat((29_999 - input.len()) / 2));
            input.push_str(&"x".repeat(29_999 - input.len()));
            input.push('\n');
            std::fs::write(dir.join(&path), &input).unwrap();
            (
                path,
                signature,
                format!("[read_file slice: bytes 0..30000 of 30000]\n{input}"),
            )
        })
        .collect();
    // Do not let workspace discovery treat the enclosing checkout as the fixture.
    let mut env = vec![(
        "GIT_CEILING_DIRECTORIES",
        dir.parent().unwrap().to_str().unwrap(),
    )];
    if feedback == StockFeedbackWitness::Eager {
        env.push(("NEFOR_DEFER_STOCK_TOOL_FEEDBACK", "0"));
    } // Confirmed exercises the actual unmodified stock default.
    if feedback == StockFeedbackWitness::OversizeHint {
        env.push(("NEFOR_TEST_REFUSE_WRITER_HINT", "1"));
    }
    if feedback == StockFeedbackWitness::Interleaved {
        env.push(("NEFOR_TEST_INTERLEAVE_WRITER_READ", "1"));
    }
    let live = run_with_env(
        &dir,
        &["--frontend", "cli", "--prompt", "call fixture tool"],
        &env,
    );
    assert_eq!(success(&live).trim(), "live tool result received");
    let stderr = String::from_utf8(live.stderr).unwrap();
    let session = stderr
        .lines()
        .find_map(|line| line.strip_prefix("session_id: "))
        .unwrap();
    let original_session = dir
        .join("data/nefor/sessions")
        .join(format!("{session}.jsonl"));
    verify_settlement_append_rows(&dir, &original_session, &fixtures);
    let raw_live = dir.join("raw-append-bus.jsonl");
    let settled_len = std::fs::metadata(&raw_live).unwrap().len() as usize;
    if strict {
        verify_exact_one_copy(&raw_live, &fixtures);
        verify_exact_one_copy(&original_session, &fixtures);
        verify_stock_artifact_inventory(
            &raw_live,
            &original_session,
            session,
            &fixtures,
            matches!(
                feedback,
                StockFeedbackWitness::Eager | StockFeedbackWitness::OversizeHint
            ),
        );
        if feedback != StockFeedbackWitness::Eager {
            let preflights = std::fs::read_to_string(dir.join("writer-carrier.preflight")).unwrap();
            assert!(!preflights.is_empty());
            let native = std::fs::read_to_string(dir.join("writer-carrier.egress")).unwrap();
            let native: Vec<serde_json::Value> = native
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let snapshots: Vec<_> = native
                .iter()
                .filter(|e| e["kind"] == "conversation.context.snapshot")
                .collect();
            assert!(!snapshots.is_empty());
            assert!(native.iter().all(|e| {
                !e["kind"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("conversation.feedback_writer.")
            }));
            if feedback == StockFeedbackWitness::Confirmed {
                assert!(snapshots
                    .iter()
                    .any(|e| e["evidence"].as_u64().unwrap() >= 8));
            } else if feedback == StockFeedbackWitness::Interleaved {
                let other = "fixture-unrelated-writer-context";
                let unrelated: Vec<_> = snapshots
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row["request_id"] == other)
                    .collect();
                let matched: Vec<_> = snapshots
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row["matched"] == true)
                    .collect();
                assert_eq!(
                    unrelated.len(),
                    1,
                    "required unrelated reply: {snapshots:?}"
                );
                assert_eq!(matched.len(), 1, "required matched reply: {snapshots:?}");
                let (before, unrelated) = unrelated[0];
                let (after, matched) = matched[0];
                assert!(before < after, "unrelated reply did not interleave");
                assert_eq!(unrelated["conversation_id"], matched["conversation_id"]);
                assert_eq!(unrelated["bytes"], 16 * 1024 * 1024);
                assert_eq!(unrelated["evidence"], 0);
                assert!(!preflights.lines().any(|line| line == other));
                assert!(matched["evidence"].as_u64().unwrap() >= 8);
            } else {
                assert!(snapshots.iter().all(|e| e["evidence"] == 0));
            }
        }
    }
    if native_inspector {
        verify_native_inspector_transport(&dir, &original_session, true, 4);
    }
    // The new process cannot repeat the original file read.
    for (path, _, _) in &fixtures {
        std::fs::remove_file(dir.join(path)).unwrap();
    }
    let mut resume_env = env.to_vec();
    if native_inspector {
        resume_env.push(("NEFOR_PRIVATE_INSPECTOR_PHASE", "cold"));
    }
    let resumed = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            session,
            "--prompt",
            "inspect resumed tool history",
        ],
        &resume_env,
    );
    assert_eq!(success(&resumed).trim(), "resumed tool result received");
    for (index, (_, signature, _)) in fixtures.iter().enumerate() {
        let slot = index + 1;
        let live = std::fs::read(dir.join(format!("live-tool-{slot}.bin"))).unwrap();
        let resumed = std::fs::read(dir.join(format!("resumed-tool-{slot}.bin"))).unwrap();
        assert_eq!(
            resumed, live,
            "first cold provider bytes differ for call {slot}"
        );
        assert!(String::from_utf8_lossy(&live).contains(signature));
        if native_inspector {
            assert_eq!(
                std::fs::read(dir.join(format!("native-inspector-{slot}.bin"))).unwrap(),
                live
            );
        }
    }
    if native_inspector {
        verify_native_inspector_transport(&dir, &original_session, false, 4);
    }
    if strict {
        verify_exact_one_copy(&original_session, &fixtures);
        verify_no_cold_tool_admission(&std::fs::read(&raw_live).unwrap(), settled_len, &fixtures);
    }
}

// The current default deliberately stays eager pending writer-opening proof.
// This exact counterexample must flip from one to zero under the eventual
// eligible-stock opt-in, while file-only controls keep their own artifacts.
fn verify_stock_artifact_inventory(
    tape: &Path,
    session_log: &Path,
    session: &str,
    fixtures: &[(String, String, String)],
    expect_eager: bool,
) {
    use serde_json::Value;
    let mut matching = Vec::new();
    let raw = std::fs::read_to_string(tape).unwrap();
    for line in raw.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let env: Value = serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
        let body = &env["body"];
        if env["from"] == "mag"
            && body["kind"] == "mag.arrival"
            && body["wire"] == "generic-tool.ToolHandle"
        {
            let run = body["run_id"].as_str().unwrap();
            let ordinal: u64 = body["arrival_id"]
                .as_str()
                .unwrap()
                .strip_prefix("arrival:")
                .unwrap()
                .parse()
                .unwrap();
            matching.push((run.to_owned(), ordinal));
        }
    }
    assert_eq!(
        matching.len(),
        1,
        "observe the actual original tool batch arrival"
    );
    let (run, ordinal) = &matching[0];
    let root = session_log.parent().unwrap().join(session);
    let eager = root
        .join("mag/runs")
        .join(run)
        .join(format!("@arrival-{ordinal}.output"));
    let mut matches: Vec<Vec<PathBuf>> = vec![vec![]; fixtures.len()];
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                dirs.push(entry.path());
            }
            if !kind.is_file() {
                continue;
            }
            let data = std::fs::read(entry.path()).unwrap();
            let text = String::from_utf8_lossy(&data);
            for (index, (_, signature, _)) in fixtures.iter().enumerate() {
                let count = text.matches(signature).count();
                assert!(
                    count <= 1,
                    "unexpected repetitions in {}",
                    entry.path().display()
                );
                if count == 1 {
                    matches[index].push(entry.path());
                }
            }
        }
    }
    if !expect_eager {
        assert!(
            !eager.exists(),
            "eligible arrival must not retain generic file"
        );
        assert!(
            matches.iter().all(Vec::is_empty),
            "unexpected second disk copy: {matches:?}"
        );
        return;
    }
    for (index, paths) in matches.iter().enumerate() {
        assert_eq!(
            paths,
            std::slice::from_ref(&eager),
            "exact disk inventory for stock call {}",
            index + 1
        );
    }
    let artifact: Value = serde_json::from_slice(&std::fs::read(&eager).unwrap()).unwrap();
    assert_eq!(artifact["arrival_id"], format!("arrival:{ordinal}"));
    let slots = artifact["value"]["results"].as_array().unwrap();
    assert_eq!(slots.len(), fixtures.len());
    for (slot, (_, _, exact)) in slots.iter().zip(fixtures) {
        assert_eq!(slot["output"], *exact);
    }
}

fn verify_no_cold_tool_admission(
    raw: &[u8],
    settled_len: usize,
    fixtures: &[(String, String, String)],
) {
    use serde_json::Value;
    fn decode(line: &str) -> Value {
        let row: Value = serde_json::from_str(line).unwrap();
        serde_json::from_str(row["payload"].as_str().unwrap()).unwrap()
    }
    let target_path = |body: &Value| {
        fixtures
            .iter()
            .any(|(path, _, _)| body["args"]["path"] == *path)
    };
    let live: Vec<_> = std::str::from_utf8(&raw[..settled_len])
        .unwrap()
        .lines()
        .map(decode)
        .collect();
    let cold = std::str::from_utf8(&raw[settled_len..])
        .unwrap()
        .lines()
        .map(decode);
    let gates: Vec<_> = live
        .iter()
        .filter(|env| {
            env["from"] == "mag"
                && env["body"]["kind"] == "tool-gate.tool.invoke"
                && target_path(&env["body"])
        })
        .collect();
    assert_eq!(gates.len(), fixtures.len());
    for (path, _, _) in fixtures {
        assert_eq!(
            live.iter()
                .filter(|env| env["body"]["kind"] == "action.request"
                    && env["body"]["operation"] == "read_file"
                    && env["body"]["args"]["path"] == *path)
                .count(),
            1,
            "the trace must see the real read admission for {path}"
        );
    }
    let mut replaying = false;
    for env in cold {
        let body = &env["body"];
        match body["kind"].as_str() {
            Some("sessions.replay.start") if env["from"] == "sessions" => replaying = true,
            Some("sessions.replay.end") if env["from"] == "sessions" => replaying = false,
            Some("tool-gate.tool.invoke") if target_path(body) => {
                assert!(
                    replaying && gates.contains(&&env),
                    "cold gate row must be an exact original envelope inside the replay fence"
                );
            }
            Some("action.request") if body["operation"] == "read_file" => {
                panic!(
                    "cold resume issued a native read admission: {}",
                    body["args"]["path"]
                );
            }
            _ => {}
        }
    }
}

fn verify_exact_one_copy(tape: &Path, fixtures: &[(String, String, String)]) {
    use serde_json::Value;
    let text = std::fs::read_to_string(tape).unwrap();
    let envelopes: Vec<Value> = text
        .lines()
        .filter_map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            let payload = row["payload"].as_str()?;
            Some(serde_json::from_str(payload).unwrap())
        })
        .collect();
    for (index, (path, signature, _)) in fixtures.iter().enumerate() {
        let call_id = format!("fixture-canonical-tool{}", index + 1);
        let mut exchange = None;
        let mut invocations = 0;
        for env in &envelopes {
            let body = &env["body"];
            let fact = &body["event"];
            if env["from"] == "mag"
                && body["kind"] == "tool-gate.tool.invoke"
                && body["args"]["path"] == *path
            {
                assert!(
                    body["file_approval"].is_number(),
                    "stock gate approval must remain ordered"
                );
                invocations += 1;
            }
            if env["from"] == "conversation-manager"
                && body["kind"] == "conversation.fact.recorded"
                && fact["kind"] == "tool_exchange_started"
                && fact["tool_call_id"] == call_id
            {
                assert!(exchange
                    .replace((&fact["conversation_id"], &fact["exchange_id"]))
                    .is_none());
            }
        }
        assert_eq!(
            invocations, 1,
            "exactly one original tool invocation {call_id}"
        );
        let (conversation_id, exchange_id) = exchange.expect("missing canonical exchange");
        let mut canonical = 0;
        for env in &envelopes {
            let body = &env["body"];
            let fact = &body["event"];
            assert!(
                !matches!(
                    body["kind"].as_str(),
                    Some("conversation.tool_result.request" | "conversation.tool_result.reply")
                ),
                "inspection wire leaked into {}",
                tape.display()
            );
            let expected = if env["from"] == "conversation-manager"
                && body["kind"] == "conversation.fact.recorded"
                && fact["kind"] == "tool_result_recorded"
                && fact["allocation"] == "continuation"
                && &fact["conversation_id"] == conversation_id
                && &fact["exchange_id"] == exchange_id
            {
                let result = fact["result"].as_str().unwrap();
                assert!(result.len() <= 32768 && result.contains(signature));
                canonical += 1;
                1
            } else {
                0
            };
            assert_eq!(
                env.to_string().matches(signature).count(),
                expected,
                "result copy for {call_id} in {} ({} from {})",
                tape.display(),
                body["kind"],
                env["from"]
            );
        }
        assert_eq!(
            canonical,
            1,
            "one bounded canonical settlement for {call_id} in {}",
            tape.display()
        );
    }
}

fn verify_native_inspector_transport(dir: &Path, session: &Path, live: bool, expected: usize) {
    use serde_json::Value;
    for (name, tape) in [
        ("raw bus", dir.join("raw-append-bus.jsonl")),
        ("saved", session.into()),
    ] {
        let mut requests = Vec::new();
        let mut replies = Vec::new();
        let mut fences = Vec::new();
        for (index, line) in std::fs::read_to_string(&tape).unwrap().lines().enumerate() {
            let row: Value = serde_json::from_str(line).unwrap();
            let Some(payload) = row["payload"].as_str() else {
                continue;
            };
            let event: Value = serde_json::from_str(payload).unwrap();
            let body = &event["body"];
            match body["kind"].as_str() {
                Some("conversation.tool_result.request" | "conversation.tool_result.reply") => {
                    panic!("private envelope leaked to {name}")
                }
                Some("conversation.inspection.request_pending") => {
                    requests.push(index);
                    assert_eq!(body.as_object().unwrap().len(), 2);
                }
                Some("conversation.inspection.reply_pending") => {
                    replies.push(index);
                    assert_eq!(body.as_object().unwrap().len(), 2);
                }
                Some("fixture.inspector_fence") => fences.push(index),
                _ => {}
            }
        }
        assert_eq!(
            (requests.len(), replies.len()),
            (expected, expected),
            "{name}: no new private lookups on resume"
        );
        // Ordinary fences may replay as ordinary bus traffic. Check their
        // ordering in the first process; after cold resume verify that no
        // private exchange or body was regenerated by historical input.
        if live {
            assert_eq!(fences.len(), expected, "{name}");
            for ((request, fence), reply) in requests.iter().zip(fences).zip(replies) {
                assert!(
                    request < &fence && fence < reply,
                    "private marker crossed its fence in {name}"
                );
            }
        }
    }
    let receipts = std::fs::read_to_string(dir.join("live-inspector.receipts")).unwrap();
    assert_eq!(
        receipts.lines().count(),
        expected,
        "including unexpected native receipts"
    );
    if !live {
        assert_eq!(
            std::fs::read_to_string(dir.join("cold-inspector.shutdown"))
                .unwrap()
                .trim(),
            "clean",
            "cold peer must receive orderly shutdown rather than die before accepting traffic"
        );
        assert!(
            !dir.join("cold-inspector.receipts").exists(),
            "unexpected cold native reply"
        );
    }
    let wire = std::fs::read_to_string(dir.join("native-inspector-order.txt")).unwrap();
    assert_eq!(
        wire.lines()
            .filter(|line| line.starts_with("reply "))
            .count(),
        expected
    );
    for i in 1..=expected {
        assert!(
            wire.find(&format!("fence {i}\n")).unwrap()
                < wire.find(&format!("reply {i}\n")).unwrap()
        );
    }
}

fn verify_settlement_append_rows(
    dir: &Path,
    session: &Path,
    fixtures: &[(String, String, String)],
) {
    use serde_json::Value;
    fn rows(path: &Path) -> Vec<(Value, Value)> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                let payload = row["payload"].as_str()?;
                let envelope: Value = serde_json::from_str(payload).unwrap();
                Some((row, envelope))
            })
            .collect()
    }
    fn relevant(rows: &[(Value, Value)]) -> Vec<(&Value, &Value, &Value)> {
        rows.iter()
            .filter(|(_, e)| {
                let body = &e["body"];
                body["kind"] == "conversation.tool_settlement.pending"
                    || (body["kind"] == "conversation.fact.recorded"
                        && body["event"]["kind"] == "tool_result_recorded"
                        && body["event"]["allocation"] == "continuation")
            })
            .map(|(row, _)| (&row["ts"], &row["origin"], &row["payload"]))
            .collect()
    }
    let saved = rows(session);
    let live = rows(&dir.join("raw-append-bus.jsonl"));
    assert_eq!(
        relevant(&saved),
        relevant(&live),
        "raw bus and persisted rows must agree"
    );
    let mut pending = std::collections::BTreeMap::new();
    let mut settlements = 0;
    for (row, env) in &saved {
        let body = &env["body"];
        match body["kind"].as_str() {
            Some("conversation.fact.append") => assert!(
                fixtures
                    .iter()
                    .all(|(_, signature, _)| !row["payload"].as_str().unwrap().contains(signature)),
                "a body-bearing append reached the real bus"
            ),
            Some("conversation.tool_settlement.pending") => {
                assert_eq!(env["from"], "mag");
                let keys = body.as_object().unwrap();
                assert_eq!(keys.len(), 4, "marker carries only correlation");
                assert!(pending
                    .insert(body["event_id"].as_str().unwrap(), &body["conversation_id"])
                    .is_none());
            }
            Some("conversation.fact.recorded")
                if body["event"]["kind"] == "tool_result_recorded"
                    && body["event"]["allocation"] == "continuation" =>
            {
                assert_eq!(env["from"], "conversation-manager");
                let event = &body["event"];
                assert_eq!(
                    pending.remove(event["event_id"].as_str().unwrap()),
                    Some(&event["conversation_id"])
                );
                let result = event["result"].as_str().unwrap();
                assert!(fixtures
                    .iter()
                    .any(|(_, signature, _)| result.contains(signature)));
                settlements += 1;
            }
            _ => {}
        }
    }
    assert!(pending.is_empty());
    assert_eq!(settlements, fixtures.len());
}

#[test]
fn headless_example_request_resume_tools_and_failures() {
    std::fs::create_dir_all(root().join("tmp")).unwrap();
    let dir = tempfile::Builder::new()
        .prefix("headless-acceptance-")
        .tempdir_in(root().join("tmp"))
        .unwrap()
        .keep();
    for name in ["home", "config", "data", "cache", "bin"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    for name in [
        "mag-plugin",
        "mock-plugin",
        "tool-gate",
        "basic-tools",
        "git-worktree",
    ] {
        let binary = binaries().join(name);
        assert!(
            binary.is_file(),
            "missing {}; run just build-headless",
            binary.display()
        );
        std::os::unix::fs::symlink(binary, dir.join("bin").join(name)).unwrap();
    }
    assert!(!dir.join("bin/nefor-tui").exists());
    std::fs::write(dir.join("README.md"), "headless fixture read result\n").unwrap();

    let first = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--prompt",
            "Summarise octopuses in one sentence.",
        ],
    );
    let text = success(&first);
    assert!(text.contains("Octopuses") && text.ends_with('\n'));
    let stderr = String::from_utf8(first.stderr).unwrap();
    let session_id = stderr
        .lines()
        .find_map(|line| line.strip_prefix("session_id: "))
        .unwrap()
        .to_owned();
    assert_eq!(stderr.matches("session_id: ").count(), 1);
    let session_file = dir
        .join("data/nefor/sessions")
        .join(format!("{session_id}.jsonl"));
    assert!(
        session_file.is_file(),
        "initial CLI input must open persistence"
    );
    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            &session_id,
            "--prompt",
            "read readme",
            "--format",
            "json",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&resumed)).unwrap();
    assert_eq!(result["session_id"], session_id);
    assert_eq!(result["status"], "success");
    assert!(result["request_id"]
        .as_str()
        .unwrap()
        .starts_with("request-"));
    let persisted = std::fs::read_to_string(&session_file).unwrap();
    let mut submits = 0;
    let mut tools = 0;
    let mut catalog_with_display = false;
    for line in persisted.lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let envelope: serde_json::Value = serde_json::from_str(payload).unwrap();
        let body = &envelope["body"];
        if body["kind"] == "chat.input.submit" {
            submits += 1;
        }
        if body["kind"] == "conversation.fact.recorded" {
            if payload.contains("tool_") {
                tools += 1;
            }
            assert!(!payload.contains("\"display\":"));
        }
        // The journal stores the live bus, not just reconstructive facts.
        if envelope["from"] == "tool-gate" && body["kind"] == "tool.register" {
            catalog_with_display |= body["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| !tool["display"].is_null()));
        }
    }
    assert_eq!(submits, 2, "resume does not re-submit old input");
    assert!(tools > 0, "tool exchange remains canonical");
    assert!(
        catalog_with_display,
        "live tool catalog is part of the journal"
    );

    let dispatch = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "summarise octopuses and lighthouses in parallel and combine into one paragraph",
        ],
    );
    let answer: serde_json::Value = serde_json::from_str(&success(&dispatch)).unwrap();
    assert!(
        answer["answer"]
            .as_str()
            .unwrap()
            .contains("steadfast lighthouse"),
        "{answer}"
    );
    let dispatched_session = answer["session_id"].as_str().unwrap();
    let session_mag = dir
        .join("data/nefor/sessions")
        .join(dispatched_session)
        .join("mag");
    assert!(
        session_mag.join("lead/octo-lighthouse.mag").is_file(),
        "the lead authors into its own workspace"
    );
    assert!(
        !session_mag.join("octo-lighthouse.mag").exists() && !session_mag.join("mag.toml").exists(),
        "nothing is authored into the shared session folder"
    );
    // The provider script answers only after the combining node wrote and
    // compiled its own source and was refused the lead's file by name. Its
    // workspace sits in its run's folder, beside the runtime's output files.
    let authoring_runs: Vec<_> = std::fs::read_dir(session_mag.join("runs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|run| run.join("combine").is_dir())
        .collect();
    assert_eq!(authoring_runs.len(), 1, "one run had an authoring node");
    let run_dir = &authoring_runs[0];
    assert!(run_dir.join("sx/combine-notes.mag").is_file());
    assert!(run_dir.join("sx/mag.toml").is_file());
    assert!(
        run_dir.join("combine/combine-notes.mag").is_file()
            && run_dir.join("combine/mag.toml").is_file(),
        "a workspace is its run and node path, and is its own project"
    );
    // Outputs are named by arrival (`@arrival-<ordinal>.output`), not by node.
    let combined_output = std::fs::read_dir(run_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("@arrival-") && name.ends_with(".output")
        })
        .any(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .contains("steadfast lighthouse")
        });
    assert!(
        combined_output,
        "the run's folder holds both its outputs and its nodes' source"
    );
    assert!(
        !session_mag.join("agents").exists(),
        "no session-level agents folder"
    );

    let error = run(
        &dir,
        &["--frontend", "cli", "--prompt", "fail", "--format", "json"],
    );
    assert_eq!(
        error.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&error.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&error.stdout).unwrap()["status"],
        "error"
    );
    let missing = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            "does-not-exist",
            "--prompt",
            "hello",
        ],
    );
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    let usage = run(&dir, &["--frontend", "cli"]);
    assert_eq!(usage.status.code(), Some(2));
    assert!(usage.stdout.is_empty());
    let withheld = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            &session_id,
            "--prompt",
            "This prompt must not submit.",
            "--format",
            "json",
        ],
        &[
            ("NEFOR_DEFAULT_PROVIDER", "unavailable-default"),
            ("NEFOR_TEST_PROVIDER_HELLO", "withhold"),
            ("NEFOR_STARTUP_TIMEOUT_MS", "8000"),
        ],
    );
    assert_eq!(withheld.status.code(), Some(1));
    let withheld_result: serde_json::Value = serde_json::from_slice(&withheld.stdout).unwrap();
    assert_eq!(withheld_result["status"], "error");
    assert!(withheld_result["error"]["message"]
        .as_str()
        .unwrap()
        .contains("mock-plugin"));
    assert_eq!(
        std::fs::read_to_string(&session_file)
            .unwrap()
            .matches("chat.input.submit")
            .count(),
        2,
        "historical readiness must not submit a new prompt"
    );

    let resumed_with_saved_provider = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            &session_id,
            "--prompt",
            "Summarise octopuses in one sentence.",
            "--format",
            "json",
        ],
        &[
            ("NEFOR_DEFAULT_PROVIDER", "unavailable-default"),
            ("NEFOR_TEST_PROVIDER_HELLO", "delay"),
        ],
    );
    let saved_provider_result: serde_json::Value =
        serde_json::from_str(&success(&resumed_with_saved_provider)).unwrap();
    assert_eq!(saved_provider_result["status"], "success");
    assert_eq!(saved_provider_result["session_id"], session_id);

    let interrupted = run_inner(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "summarise octopuses and lighthouses in parallel and combine into one paragraph INTERRUPTION_DESCENDANT",
        ],
        Intervention::Sigint { started_runs: 2 },
        &[],
    );
    assert_eq!(
        interrupted.status.code(),
        Some(130),
        "{}",
        String::from_utf8_lossy(&interrupted.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&interrupted.stdout).unwrap()["status"],
        "interrupted"
    );
    assert_canonical_settlement(&dir, &interrupted, 2);

    for (executable, marker, require_descendant) in [
        ("tool-gate", "TOOL_GATE_DEATH", false),
        ("mock-plugin", "SLOW_STREAM_REGRESSION_PROVIDER_DEATH", true),
    ] {
        let prompt = format!("SLOW_STREAM_REGRESSION_{marker}");
        let plugin_death = run_inner(
            &dir,
            &[
                "--frontend",
                "cli",
                "--format",
                "json",
                "--mode",
                "yolo",
                "--prompt",
                &prompt,
            ],
            Intervention::KillPlugin {
                executable,
                require_descendant,
            },
            &[],
        );
        assert_eq!(plugin_death.status.code(), Some(1));
        assert_plugin_loss(&dir, &plugin_death, executable);
    }

    let mag_death = run_inner(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "SLOW_STREAM_REGRESSION_MAG_AUTHORITY_DEATH",
        ],
        Intervention::KillPlugin {
            executable: "mag-plugin",
            require_descendant: false,
        },
        &[],
    );
    assert_eq!(mag_death.status.code(), Some(1));
    assert_authority_loss(&dir, &mag_death);
    println!("retained headless artifacts: {}", dir.display());
}

#[test]
fn materialized_template_worker_receives_mag_authoring_context() {
    let dir = isolated_example("template-authoring-");
    let out = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "check MAG authoring in a materialized worker",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&out)).unwrap();
    let session = result["session_id"].as_str().unwrap();
    let sessions = dir.join("data/nefor/sessions");
    let persisted = std::fs::read_to_string(sessions.join(format!("{session}.jsonl"))).unwrap();
    // The lead's text need not repeat a dynamic item; witness the item on the
    // traversal's output, after the worker has checked its prompt and preview.
    let item = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            serde_json::from_str::<serde_json::Value>(row["payload"].as_str()?).ok()
        })
        .map(|envelope| envelope["body"].clone())
        .find(|body| {
            body["kind"] == "mag.arrival"
                && body["wire"] == "nefor.dynamic.Output"
                && body["value"]["dynamic"]["index"] == 0
        })
        .unwrap_or_else(|| panic!("missing materialized worker output in {}", dir.display()));
    assert_eq!(
        item["value"]["value"],
        serde_json::json!({"constructor": "Ok", "value": "The materialized worker previewed its own MAG source."})
    );
    let workspace = sessions
        .join(session)
        .join("mag/runs")
        .join(item["run_id"].as_str().unwrap())
        .join("workers/plan.llm%401%3A0/template-worker");
    assert!(workspace.join("combine-notes.mag").is_file());
    assert!(workspace.join("mag.toml").is_file());
}

#[test]
fn shipped_mock_keeps_submission_receipts_within_activation() {
    use mlua::LuaSerdeExt;
    let lua = mlua::Lua::new();
    let nefor = lua.create_table().unwrap();
    nefor.set("name", "mock-plugin").unwrap();
    for name in ["on", "on_ready_ok"] {
        nefor
            .set(
                name,
                lua.create_function(|_, _: mlua::Variadic<mlua::Value>| Ok(()))
                    .unwrap(),
            )
            .unwrap();
    }
    let json = lua.create_table().unwrap();
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })
        .unwrap(),
    )
    .unwrap();
    json.set(
        "encode",
        lua.create_function(|lua, value: mlua::Value| {
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })
        .unwrap(),
    )
    .unwrap();
    nefor.set("json", json).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    let source =
        std::fs::read_to_string(root().join("examples/nefor-agent/mock-provider/init.lua"))
            .unwrap();
    let select: mlua::Function = lua
        .load(format!("package.preload[\"libs.mock-provider\"] = function() return {{ serve = function(opts) captured_respond = opts.respond end, tool_call = function(name,args) return {{ tool_calls = {{{{name=name,arguments=args}}}} }} end, text=function(text) return {{text=text}} end, error=function(text) return {{error=text}} end }} end\n{source}\nreturn captured_respond"))
        .eval()
        .unwrap();
    lua.globals().set("select_typed", select).unwrap();
    lua.load(r#"
        local instruction = {role="system",content="Summarise octopuses in one sentence."}
        local valid = {role="tool",name="write_output",content={write="saved",validation={status="valid"}}}
        local invalid = {role="tool",name="write_output",content={write="saved",validation={status="invalid"}}}
        local function select(messages) return select_typed({system=instruction.content,messages=messages}) end
        assert(select({instruction,valid}).tool_calls[1].name == "submit_output")
        assert(select({instruction,valid,invalid}).tool_calls[1].name == "write_output")
        assert(select({instruction,valid,instruction}).tool_calls[1].name == "write_output")
    "#).exec().unwrap();
}

#[test]
fn rejected_provider_frame_closes_whole_request_and_resume_remains_usable() {
    let dir = tempfile::Builder::new()
        .prefix("owner-admission-")
        .tempdir_in(root().join("tmp"))
        .unwrap()
        .keep();
    for name in [
        "home",
        "config",
        "data",
        "cache",
        "bin",
        "fixture-config/mock-provider",
    ] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    for name in [
        "mag-plugin",
        "mock-plugin",
        "tool-gate",
        "basic-tools",
        "git-worktree",
    ] {
        std::os::unix::fs::symlink(binaries().join(name), dir.join("bin").join(name)).unwrap();
    }
    for entry in std::fs::read_dir(root().join("examples/nefor-agent")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "mock-provider" {
            assert!(Command::new("/bin/cp")
                .arg("-R")
                .arg(entry.path())
                .arg(dir.join("fixture-config").join(entry.file_name()))
                .status()
                .unwrap()
                .success());
        }
    }
    std::fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        r#"
local mock = require("libs.mock-provider")
mock.serve { respond = function(request)
  if os.getenv("OWNER_REJECT_FRAME") == "1" then
    local ok = pcall(nefor.emit, "completion.event", {
      request_id = request.id, event = "text_delta", text = string.rep("x", 17 * 1024 * 1024),
    })
    assert(not ok, "fixture must exercise actual output admission")
    return mock.error("output admission rejected; prior effects unknown", { effects = "unknown" })
  end
  return mock.text("Octopuses are intelligent cephalopods.")
end }
"#,
    )
    .unwrap();
    let rejected = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "Owner frame rejection",
        ],
        &[("OWNER_REJECT_FRAME", "1")],
    );
    assert_eq!(
        rejected.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(result["status"], "error");
    assert_canonical_settlement(&dir, &rejected, 1);
    let session = result["session_id"].as_str().unwrap();
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    let bodies = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).ok()?;
            let envelope: serde_json::Value =
                serde_json::from_str(row["payload"].as_str()?).ok()?;
            Some(envelope["body"].clone())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        bodies
            .iter()
            .filter(|body| body["kind"] == "agentic_loop.request_completed"
                && body["request_id"] == result["request_id"])
            .count(),
        1
    );
    assert!(bodies
        .iter()
        .any(|body| body["kind"] == "conversation.fact.recorded"
            && body["event"]["kind"] == "turn_failed"
            && body["event"]["detail"]["effects"] == "unknown"));
    assert!(
        !persisted.contains(&"x".repeat(1024)),
        "rejected progress never entered the bus"
    );
    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--resume",
            session,
            "--prompt",
            "Summarise octopuses in one sentence.",
        ],
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&success(&resumed)).unwrap()["status"],
        "success"
    );
}

// Only fixture configuration is altered. Routing, providers, tool-gate, MAG,
// conversation authority, sessions and CLI are the shipped processes/owners.
fn isolated_example(prefix: &str) -> PathBuf {
    std::fs::create_dir_all(root().join("tmp")).unwrap();
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root().join("tmp"))
        .unwrap()
        .keep();
    for name in ["home", "config", "data", "cache", "bin"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    for name in [
        "mag-plugin",
        "mock-plugin",
        "tool-gate",
        "basic-tools",
        "git-worktree",
    ] {
        std::os::unix::fs::symlink(binaries().join(name), dir.join("bin").join(name)).unwrap();
    }
    assert!(Command::new("/bin/cp")
        .arg("-R")
        .arg(root().join("examples/nefor-agent"))
        .arg(dir.join("fixture-config"))
        .status()
        .unwrap()
        .success());
    let init = dir.join("fixture-config/init.lua");
    let original = std::fs::read_to_string(&init).unwrap();
    std::fs::write(
        init,
        format!(
            "{original}\n{}",
            r#"
nefor.bus.on_event("*", function(entry)
  local ok, env = pcall(nefor.json.decode, entry.payload or "")
  local body = ok and type(env) == "table" and env.body
  if type(body) ~= "table" then return end
  if body.kind == "sessions.transition_failed" or body.kind == "sessions.resume_done"
      or body.kind == "sessions.replay.start" or body.kind == "sessions.replay.progress"
      or body.kind == "sessions.replay.end"
      or body.kind == "sessions.flush_request" or body.kind == "sessions.flush_done"
      or body.kind == "tool.result" or body.kind == "basic-tools.tool.invoke"
      or body.kind == "basic-tools.file.execute"
or body.kind == "tool-gate.tool.invoke" or body.kind == "tool.register"
or body.kind == "action.request" or body.kind == "action.result"
or body.kind == "action.cancel" or body.kind == "mag.run_result"
or body.kind == "mag.execute" or body.kind == "chat.tool.permission_request"
or body.kind == "lead-workflow.tool.prepare" or body.kind == "basic-tools.tool.prepare"
or body.kind == "tool.prepared" then
    local f = assert(io.open("boundary-trace.jsonl", "a"))
    f:write(nefor.json.encode({from=env.from,body=body}), "\n"); f:close()
  end
end)
"#
        ),
    )
    .unwrap();
    dir
}

#[test]
fn real_worktree_shell_and_file_tool_share_actions_without_replay() {
    let dir = isolated_example("tool-output-admission-");
    let init = dir.join("fixture-config/init.lua");
    let original = std::fs::read_to_string(&init).unwrap();
    std::fs::write(
        &init,
        format!(
            "{original}\n{}",
            r#"
nefor.bus.on_event("actor.handler_failed", function(entry)
  local f = assert(io.open("read-actor-faults.jsonl", "a"))
  f:write(entry.payload, "\n"); f:close()
end)
local function observe_read(phase, id, turn_id, output, failed)
  local f = assert(io.open("read-observers.jsonl", "a"))
  f:write(nefor.json.encode({phase=phase, id=id, turn_id=turn_id, output=output, failed=failed}), "\n"); f:close()
end
local started_reads = {}
agentic_loop.on_tool_start(function(id, name, _, turn_id)
  if name == "read_file" then
    started_reads[id] = true
    observe_read("start", id, turn_id)
  end
end)
agentic_loop.on_tool_end(function(id, output, failed, turn_id)
  if started_reads[id] then observe_read("end", id, turn_id, output, failed) end
end)
local deliver = nefor.engine.deliver
nefor.engine.deliver = function(target, payload, ...)
  local ok, decoded = pcall(nefor.json.decode, payload)
  if not ok or type(decoded) ~= "table" or type(decoded.body) ~= "table" then
    return deliver(target, payload, ...)
  end
  local body = decoded.body
  local kind = body.kind
  if kind == "basic-tools.file.execute" or kind == "basic-tools.file.detach"
      or kind == "basic-tools.file.abandon" or kind == "action.result.pending" or kind == "tool.result.pending"
      or (kind == "tool.result" and body.name == "read_file")
      or (kind == "basic-tools.capability.invoke" and body.capability == "read_file") then
    local f = assert(io.open("read-wire.jsonl", "a"))
    f:write(nefor.json.encode({target=target, source=decoded.from, ts=decoded.ts, kind=kind, id=body.id, output=body.output}), "\n"); f:close()
  end
  return deliver(target, payload, ...)
end
"#
        ),
    )
    .unwrap();
    let read_wires = || {
        std::fs::read_to_string(dir.join("read-wire.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    for args in [
        vec!["init", "-q", "repository"],
        vec![
            "-C",
            "repository",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "seed",
        ],
    ] {
        assert!(Command::new("git")
            .env_clear()
            .args(args)
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(dir.join("README.md"), "later operation").unwrap();
    std::fs::write(dir.join("fixture-config/mock-provider/acceptance.lua"), r#"
local mock = require("libs.mock-provider")
mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "tool" and last.name == "mag-apply" then
    return mock.tool_call("read_file", {path="README.md"})
  end
  if last.role == "tool" and last.name == "read_file" then
    if last.content ~= "later operation" then return mock.error("Provider did not get exact read bytes") end
    return mock.text("bounded result and later operation completed")
  end
  if tostring(last.content) == "read readme" then return mock.tool_call("read_file", {path="README.md"}) end
return mock.tool_call("mag-apply", {file="bounded.mag",content=[=[
import nefor.{*>, CreateSpec, compile_graph, create, script, ShellScriptParams, Timeout}
let worktree = create("worktree", CreateSpec {repository: "FIXTURE_ROOT/repository", path: "FIXTURE_ROOT/checkout", branch: "fixture-action", base: "HEAD"})
compile_graph(worktree *> script("bounded", ShellScriptParams {script: "head -c 17825792 /dev/zero | tr '\\000' x", cwd: "FIXTURE_ROOT/checkout", timeout: Timeout.Seconds(10)}))
]=]})
end }
"#.replace("FIXTURE_ROOT", dir.to_str().unwrap())).unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "GIANT_TOOL_OUTPUT",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
    let session = result["session_id"].as_str().unwrap();
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    assert!(dir.join("checkout/.git").is_file());
    let persisted_requests: Vec<_> = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let env: serde_json::Value = serde_json::from_str(row["payload"].as_str()?).ok()?;
            // Executor instruction discovery asks Actions for git_worktree_root.
            (env["body"]["kind"] == "action.request"
                && env["body"]["operation"] != "git_worktree_root")
                .then(|| env["body"]["operation"].clone())
        })
        .collect();
    assert_eq!(
        persisted_requests,
        ["git_worktree_create", "shell.script", "read_file"]
    );
    assert!(!persisted.contains("frame_too_large"));
    let trace_text = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
    let trace = trace_text
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let invoke = trace
        .iter()
        .find(|row| {
            row["body"]["kind"] == "action.request"
                && row["body"]["operation"] == "shell.script"
                && row["from"] == "mag"
        })
        .unwrap();
    let requests: Vec<_> = trace
        .iter()
        .filter(|row| {
            row["body"]["kind"] == "action.request"
                && row["body"]["operation"] != "git_worktree_root"
        })
        .collect();
    assert_eq!(
        requests.len(),
        3,
        "one request each for Git, shell, and read_file"
    );
    for (request, operation) in
        requests
            .iter()
            .zip(["git_worktree_create", "shell.script", "read_file"])
    {
        let caller = request["from"].as_str().expect("action requester");
        if operation == "read_file" {
            // The Lua source can settle a routed call even if the native peer dies.
            assert!(!caller.is_empty());
            assert!(!matches!(
                caller,
                "mag" | "basic-tools" | "tool-gate" | "actions"
            ));
        } else {
            assert_eq!(caller, "mag");
        }
        assert_eq!(request["body"]["operation"], operation);
        assert_eq!(request["body"]["executor"], "actions");
        assert_eq!(
            trace
                .iter()
                .filter(|row| row["from"] == "actions"
                    && row["body"]["kind"] == "action.result"
                    && row["body"]["id"] == request["body"]["id"]
                    && row["body"]["caller"] == caller
                    && row["body"]["error"].is_null())
                .count(),
            usize::from(operation != "read_file")
        );
    }
    let registrations = trace
        .iter()
        .filter(|row| row["body"]["kind"] == "tool.register")
        .collect::<Vec<_>>();
    assert!(!registrations.is_empty());
    for registration in registrations {
        assert!(registration["body"]["workflow_actions"].is_null());
        for tool in registration["body"]["tools"].as_array().unwrap() {
            assert!(!matches!(
                tool["name"].as_str(),
                Some("shell.script" | "process.exec" | "git_worktree_open" | "git_worktree_create")
            ));
        }
    }
    let inner = &invoke["body"]["id"];
    let native = trace
        .iter()
        .filter(|row| {
            row["from"] == "actions"
                && row["body"]["kind"] == "action.result"
                && row["body"]["id"] == *inner
        })
        .collect::<Vec<_>>();
    assert_eq!(native.len(), 1);
    let process = &native[0]["body"]["output"];
    let bounded = serde_json::to_string(process).unwrap();
    let text = process["stdout"].as_str().unwrap();
    assert!(text.contains("16777216 bytes of output omitted"));
    assert!(text.starts_with(&"x".repeat(512 * 1024)));
    assert!(text.ends_with(&"x".repeat(512 * 1024)));
    assert!(bounded.len() < 2 * 1024 * 1024);
    assert!(native[0]["body"]["error"].is_null());
    let executes = trace
        .iter()
        .filter(|row| {
            row["from"] == "mag"
                && row["body"]["kind"] == "basic-tools.file.execute"
                && row["body"]["name"] == "read_file"
        })
        .collect::<Vec<_>>();
    assert_eq!(executes.len(), 1, "one ordered read execution on the bus");
    let outer = &executes[0]["body"]["id"];
    assert!(
        !trace.iter().any(|row| row["from"] == "basic-tools"
            && row["body"]["kind"] == "tool.result"
            && row["body"]["id"] == *outer),
        "scoped tool.result never enters the live bus"
    );
    let persisted_read_rows: Vec<serde_json::Value> = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            serde_json::from_str(row["payload"].as_str()?).ok()
        })
        .collect();
    assert!(!persisted_read_rows
        .iter()
        .any(|row| row["from"] == "basic-tools"
            && row["body"]["kind"] == "tool.result"
            && row["body"]["id"] == *outer));
    let marker = persisted_read_rows
        .iter()
        .filter(|row| row["from"] == "basic-tools" && row["body"]["kind"] == "tool.result.pending")
        .collect::<Vec<_>>();
    assert_eq!(marker.len(), 1);
    assert_eq!(marker[0]["body"].as_object().unwrap().len(), 4);
    assert_eq!(marker[0]["body"]["id"], *outer);
    assert_eq!(marker[0]["body"]["failed"], false);
    assert_eq!(
        persisted_read_rows
            .iter()
            .filter(|row| row["from"] == "conversation-manager"
                && row["body"]["kind"] == "conversation.fact.recorded"
                && row["body"]["event"]["kind"] == "tool_result_recorded"
                && row["body"]["event"]["result"] == "later operation")
            .count(),
        1
    );
    let read_request = &requests[2]["body"]["id"];
    assert!(!trace
        .iter()
        .any(|row| row["body"]["kind"] == "action.result" && row["body"]["id"] == *read_request));
    let before_resume_wire = read_wires();
    assert_eq!(
        before_resume_wire.len(),
        2,
        "one native request and one private MAG reply; no controls on wire"
    );
    assert_eq!(before_resume_wire[0]["target"], "basic-tools");
    assert_eq!(
        before_resume_wire[0]["kind"],
        "basic-tools.capability.invoke"
    );
    assert_eq!(before_resume_wire[1]["kind"], "tool.result");
    assert_eq!(before_resume_wire[1]["target"], "mag");
    assert_eq!(before_resume_wire[1]["source"], "basic-tools");
    assert_eq!(before_resume_wire[1]["ts"], marker[0]["ts"]);
    assert_eq!(before_resume_wire[1]["id"], *outer);
    assert_eq!(before_resume_wire[1]["output"], "later operation");
    assert!(trace
        .iter()
        .any(|row| row["body"]["kind"] == "sessions.flush_done"
            && row["body"]["request_id"] == result["request_id"]));
    assert_eq!(
        persisted.matches("agentic_loop.request_completed").count(),
        1
    );
    // A subsequent real basic-tools operation, not only another provider turn.
    std::fs::write(dir.join("README.md"), "later operation").unwrap();
    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--resume",
            session,
            "--prompt",
            "read readme",
        ],
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&success(&resumed)).unwrap()["status"],
        "success"
    );
    let resumed_trace = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
    let after_resume = resumed_trace.strip_prefix(&trace_text).unwrap();
    let operations: Vec<_> = after_resume
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|row| {
            row["body"]["kind"] == "action.request"
                && row["body"]["operation"] != "git_worktree_root"
        })
        .map(|row| row["body"]["operation"].clone())
        .collect();
    assert_eq!(operations, ["read_file"], "resume only runs the new read");
    let observed = std::fs::read_to_string(dir.join("read-observers.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        observed.len(),
        4,
        "one start and one end for each of two fresh reads"
    );
    assert_eq!(observed[0]["id"], *outer);
    assert_ne!(observed[2]["id"], *outer);
    for pair in observed.chunks_exact(2) {
        assert_eq!(pair[0]["phase"], "start");
        assert_eq!(pair[1]["phase"], "end");
        assert_eq!(pair[0]["id"], pair[1]["id"]);
        assert_eq!(pair[0]["turn_id"], pair[1]["turn_id"]);
        assert_eq!(pair[1]["failed"], false);
        assert!(
            pair[1]["output"].is_null(),
            "private observer never sees raw output"
        );
    }
    let faults = dir.join("read-actor-faults.jsonl");
    assert!(
        !faults.exists(),
        "{}",
        std::fs::read_to_string(&faults).unwrap_or_default()
    );
    let after_resume_wire = read_wires();
    assert_eq!(
        after_resume_wire.len(),
        4,
        "resume dispatches and delivers only the new native read"
    );
    assert_eq!(
        after_resume_wire[2]["kind"],
        "basic-tools.capability.invoke"
    );
    assert_eq!(after_resume_wire[2]["target"], "basic-tools");
    assert_eq!(after_resume_wire[3]["kind"], "tool.result");
    assert_eq!(after_resume_wire[3]["target"], "mag");
    assert_ne!(after_resume_wire[3]["id"], *outer);
}

/// A model that calls a tool it cannot use is told which tools it can call.
/// The lead and a delegated typed worker each try a name that exists nowhere
/// for them and a real tool outside their allowlist; both get one message
/// listing exactly what their own request offered, in that order.
#[test]
fn authored_mag_is_unavailable_after_a_file_only_reopen() {
    use serde_json::Value;
    use std::fs;

    fn stage_provider(dir: &Path) {
        fs::write(
            dir.join("fixture-config/mock-provider/acceptance.lua"),
            include_str!("agentic_cli_mock_e2e/mag_source_reopen_provider.lua"),
        )
        .unwrap();
    }

    fn probe(dir: &Path, id: &str) -> Value {
        let output = run(
            dir,
            &[
                "--frontend",
                "cli",
                "--mode",
                "yolo",
                "--format",
                "json",
                "--resume",
                id,
                "--prompt",
                "Preview and apply the authored workflow by path",
            ],
        );
        serde_json::from_str(&success(&output)).unwrap()
    }

    fn messages(log: &str) -> impl Iterator<Item = Value> + '_ {
        log.lines().filter_map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            row["payload"]
                .as_str()
                .map(|payload| serde_json::from_str(payload).unwrap())
        })
    }

    let live = isolated_example("mag-source-live-");
    stage_provider(&live);
    let source = r#"import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("authored-node", ShellScriptParams {
  script: "printf original-on-disk",
  cwd: ".",
  timeout: Timeout.Seconds(10),
}))
"#;
    let authored = run_with_env(
        &live,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "Write the authored workflow",
        ],
        &[("NEFOR_TEST_AUTHORED_MAG", source)],
    );
    let authored: Value = serde_json::from_str(&success(&authored)).unwrap();
    let id = authored["session_id"].as_str().unwrap();
    let sessions = Path::new("data/nefor/sessions");
    let rel_log = sessions.join(format!("{id}.jsonl"));
    let rel_workspace = sessions.join(id).join("mag/lead");
    let live_source = live.join(&rel_workspace).join("authored.mag");
    assert_eq!(fs::read_to_string(&live_source).unwrap(), source);
    let seed = fs::read_to_string(live.join(&rel_log)).unwrap();
    assert!(
        messages(&seed).any(|env| {
            env["body"]["kind"] == "lead-workflow.tool.invoke"
                && env["body"]["name"] == "mag-write-file"
                && env["body"]["args"]["file"] == "authored.mag"
        }),
        "session retains the authored write call"
    );

    let edited = source.replace("original-on-disk", "edited-on-disk");
    fs::write(&live_source, &edited).unwrap();
    let same_root = probe(&live, id);
    let answer = same_root["answer"].as_str().unwrap();
    let (preview, applied) = answer.split_once("\n---\n").unwrap();
    assert!(
        preview.contains("authored-node") && !preview.contains("[tool error]"),
        "{preview}"
    );
    assert!(
        applied.contains("edited-on-disk") && !applied.contains("[tool error]"),
        "{applied}"
    );
    assert_eq!(fs::read_to_string(&live_source).unwrap(), edited);
    fs::remove_dir_all(&live).unwrap();
    assert!(!live_source.exists());

    let cold = isolated_example("mag-source-file-only-");
    stage_provider(&cold);
    let cold_log = cold.join(&rel_log);
    fs::create_dir_all(cold_log.parent().unwrap()).unwrap();
    fs::write(&cold_log, &seed).unwrap();
    let missing = probe(&cold, id);
    assert_eq!(missing["session_id"], id);
    assert!(
        !cold.join(&rel_workspace).exists(),
        "no source or manifest created on reopen or by-path calls"
    );
    let recorded = fs::read_to_string(cold_log).unwrap();
    let appended = recorded.strip_prefix(&seed).unwrap();
    for env in messages(appended) {
        let body = &env["body"];
        assert!(
            !(env["from"] == "lead-workflow"
                && matches!(
                    body["kind"].as_str(),
                    Some("mag.build" | "mag.load" | "mag.execute" | "mag.apply")
                )),
            "missing source must not reach compilation or execution: {env}"
        );
    }
    let answer = missing["answer"].as_str().unwrap();
    let (preview, applied) = answer.split_once("\n---\n").unwrap();
    for (tool, feedback) in [("mag-preview", preview), ("mag-apply", applied)] {
        assert!(
            feedback.contains(&format!(
                "[tool error] {tool}: source unavailable: authored.mag"
            )),
            "{feedback}"
        );
    }
}

#[test]
fn terminating_mag_stops_a_real_action_and_settles_once() {
    let dir = isolated_example("direct-action-stop-");
    std::fs::write(dir.join("fixture-config/mock-provider/acceptance.lua"), r#"
local mock = require("libs.mock-provider")
mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" then
    return mock.tool_call("mag-apply", {file="stop.mag",content=[=[
      import nefor.{compile_graph, script, ShellScriptParams, Timeout}
      compile_graph(script("stoppable", ShellScriptParams {script: "exec sleep 31.7", cwd: ".", timeout: Timeout.Seconds(35)}))
    ]=]})
  end
  if last.name == "mag-apply" then
    local receipt = type(last.content) == "table" and last.content or nefor.json.decode(last.content)
    if receipt.status ~= "executing" then return mock.error("Expected running workflow") end
    -- The real classifier approves only a script that writes nothing, so the
    -- fixture, not the script, records the started process.
    local pid
    for _ = 1, 150 do
      local found = io.popen("/usr/bin/pgrep -f 'sleep 31[.]7'")
      pid = found:read("*l"); found:close()
      if pid then break end
      os.execute("sleep 0.02")
    end
    if not pid then return mock.error("Expected real process to have started") end
    local f = assert(io.open("action.pid", "w")); f:write(pid, "\n"); f:close()
    return mock.tool_call("mag-terminate", {run_id=receipt.run_id})
  end
  if last.name == "mag-terminate" then return mock.text("Cancelled the running action") end
  return mock.error("Unexpected action cancellation exchange")
end }
"#).unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "auto",
            "--format",
            "json",
            "--prompt",
            "Stop the live action",
        ],
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["answer"],
        "Cancelled the running action",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pid: u32 = std::fs::read_to_string(dir.join("action.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while processes().iter().any(|(member, _, _, _)| *member == pid) {
        assert!(
            Instant::now() < deadline,
            "native process {pid} survived cancellation"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let traced = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
    let events: Vec<serde_json::Value> = traced
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    // Executor instruction discovery asks Actions for git_worktree_root.
    let requests: Vec<_> = events
        .iter()
        .filter(|row| {
            row["body"]["kind"] == "action.request"
                && row["body"]["operation"] != "git_worktree_root"
        })
        .collect();
    assert_eq!(requests.len(), 1);
    let id = &requests[0]["body"]["id"];
    assert_eq!(
        events
            .iter()
            .filter(|row| row["from"] == "mag"
                && row["body"]["kind"] == "action.cancel"
                && row["body"]["id"] == *id)
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|row| row["body"]["kind"] == "action.result" && row["body"]["id"] == *id));
    let run_id = &requests[0]["body"]["invocation"]["run_id"];
    assert!(run_id.is_string());
    assert_eq!(
        events
            .iter()
            .filter(
                |row| row["body"]["kind"] == "mag.run_result" && row["body"]["run_id"] == *run_id
            )
            .count(),
        1
    );
}

#[test]
fn unusable_tool_call_answers_with_the_callers_available_tools() {
    let dir = isolated_example("unknown-tool-");
    std::fs::copy(
        root().join("engine/tests/agentic_cli_mock_e2e/unknown_tool_provider.lua"),
        dir.join("fixture-config/mock-provider/acceptance.lua"),
    )
    .unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "UNKNOWN_TOOL_PROBE",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
    assert!(
        !dir.join("must-not-exist.txt").exists(),
        "a tool outside the allowlist never runs"
    );

    // Match the example agent's lead-turn allowlist in authored order, not the
    // wider set of tools registered at startup.
    let lead_tools = "read_file, read_image, discover_instruction_files, skill, mag-status, \
                      mag-terminate, mag-write-file, mag-preview, mag-apply";
    assert_eq!(
        result["answer"].as_str().unwrap().trim_end(),
        format!(
            "LEAD <[tool error] unknown tool `bash`; available tools: {lead_tools}> \
             <[tool error] unknown tool `write_file`; available tools: {lead_tools}>"
        )
    );

    // The worker's allowlist is `read_image, bash, read_file`: the unadvertised
    // `bash` drops out and the typed-result tools follow. The worker fixture
    // disables compaction, so it is not offered `self_compact`.
    let worker_tools = "read_image, read_file, write_output, submit_output";
    let session = result["session_id"].as_str().unwrap();
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    let report = format!(
        "WORKER <[tool error] unknown tool `bash`; available tools: {worker_tools}> \
         <[tool error] unknown tool `write_file`; available tools: {worker_tools}>"
    );
    assert!(
        persisted.contains(&report),
        "worker report missing; retained artifacts: {}",
        dir.display()
    );
    let trace = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
    assert!(
        !trace.contains("basic-tools.file.execute") && !trace.contains("basic-tools.tool.invoke"),
        "no rejected call reaches a tool source"
    );
}

/// The file name a model gives `mag-apply` is the name every stage sees: the
/// recorded tool call, the gate's invocation, the compiler's entry and the
/// file in the lead's workspace. The source is the one a model sent in a
/// recorded session, which itself mentions a `.mag` suffix. A file with no
/// name before its extension is then refused by each MAG source tool in one
/// sentence, and nothing is written or compiled for it.
#[test]
fn mag_apply_keeps_the_file_name_the_model_gave() {
    let dir = isolated_example("mag-file-name-");
    let content =
        include_str!("../../plugins/openai-provider/tests/fixtures/mag_apply_locate_content.mag");
    let provider = std::fs::read_to_string(
        root().join("engine/tests/agentic_cli_mock_e2e/mag_file_name_provider.lua"),
    )
    .unwrap();
    assert_eq!(provider.matches("__MAG_PROGRAM__").count(), 1);
    std::fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        provider.replace("__MAG_PROGRAM__", content),
    )
    .unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "MAG_FILE_NAME_PROBE",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
    let answer = result["answer"].as_str().unwrap();
    let (applied, refused) = answer.split_once("\n<").unwrap();
    assert!(
        applied.starts_with("APPLIED ") && !applied.contains("[tool error]"),
        "the workflow ran: {applied}"
    );
    let unnamed = |tool: &str, file: &str| {
        format!(
            "[tool error] {tool}: argument `file` must name a file, like `inspect.mag`; \
             got `{file}`, which has no name before the extension"
        )
    };
    assert_eq!(
        format!("<{}", refused.trim_end()),
        format!(
            "<{}>\n<{}>\n<{}>",
            unnamed("mag-write-file", ".mag"),
            unnamed("mag-preview", "dir/.mag"),
            unnamed("mag-apply", ".magl")
        )
    );

    let session = result["session_id"].as_str().unwrap();
    let sessions = dir.join("data/nefor/sessions");
    let workspace = sessions.join(session).join("mag/lead");
    assert_eq!(
        std::fs::read_to_string(workspace.join("locate.mag")).unwrap(),
        content
    );
    for unnamed in [".mag", "dir", ".magl"] {
        assert!(
            !workspace.join(unnamed).exists(),
            "nothing is written for a file without a name: {unnamed}"
        );
    }

    // Every recorded stage of the call names the same file.
    let persisted = std::fs::read_to_string(sessions.join(format!("{session}.jsonl"))).unwrap();
    let mut stages = Vec::new();
    for line in persisted.lines() {
        let entry: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(payload) = entry["payload"].as_str() else {
            continue;
        };
        let envelope: serde_json::Value = serde_json::from_str(payload).unwrap();
        let body = &envelope["body"];
        let kind = body["kind"].as_str().unwrap_or_default();
        let file = match kind {
            "conversation.fact.recorded" => match body["event"]["kind"].as_str() {
                Some("tool_call_fragment_appended") => {
                    &body["event"]["fragment"]["arguments"]["file"]
                }
                Some("tool_call_completed") => &body["event"]["call"]["arguments"]["file"],
                _ => continue,
            },
            "tool-gate.tool.invoke"
            | "lead-workflow.tool.prepare"
            | "lead-workflow.tool.invoke"
                if body["name"] == "mag-apply" =>
            {
                &body["args"]["file"]
            }
            // The example agent compiles through the project build; a configuration
            // without one sends `mag.load` with the same entry.
            "mag.build" | "mag.load" if envelope["from"] == "lead-workflow" => &body["entry"],
            _ => continue,
        };
        let stage = match kind {
            "conversation.fact.recorded" => body["event"]["kind"].as_str().unwrap(),
            "mag.build" | "mag.load" => "compile",
            kind => kind,
        };
        // The refused calls are recorded as the model made them and reach
        // the tool's argument check, and no further.
        if file != "locate.mag" {
            assert!(
                matches!(
                    stage,
                    "tool_call_fragment_appended"
                        | "tool_call_completed"
                        | "tool-gate.tool.invoke"
                        | "lead-workflow.tool.prepare"
                ),
                "{stage} never sees a file without a name: {body}"
            );
            continue;
        }
        stages.push(stage.to_owned());
    }
    for stage in [
        "tool_call_fragment_appended",
        "tool_call_completed",
        "tool-gate.tool.invoke",
        "lead-workflow.tool.prepare",
        "compile",
        "lead-workflow.tool.invoke",
    ] {
        assert!(
            stages.iter().any(|seen| seen == stage),
            "{stage} was recorded; saw {stages:?}"
        );
    }
}

#[test]
fn cold_cli_rejects_bad_jsonl_without_opening_a_session() {
    use serde_json::Value;

    let dir = isolated_example("cold-cli-invalid-");
    let init = dir.join("fixture-config/init.lua");
    let original = std::fs::read_to_string(&init).unwrap();
    std::fs::write(
        &init,
        format!(
            "{}\n{original}",
            r#"
do
  -- Record only what a rejected resume must not produce: session lifecycle,
  -- prompt submission, completion requests and replayed rows. Unrelated boot
  -- traffic such as tool registration is left out so one rejection is exact.
  local open = io.open
  local function record(body)
    local f = assert(open("cold-resume-trace.jsonl", "a"))
    assert(f:write(nefor.json.encode(body), "\n"))
    assert(f:close())
  end

  nefor.bus.on_event("*", function(entry)
    local ok, env = pcall(nefor.json.decode, entry.payload)
    if not ok or type(env) ~= "table" or type(env.body) ~= "table" then return end
    local kind = tostring(env.body.kind)
    if kind == "sessions.transition_failed" or kind == "sessions.session_start"
        or kind == "sessions.session_end" or kind == "sessions.resume_loading"
        or kind == "sessions.resume_done" or kind:match("^sessions%.replay%.")
        or kind == "sessions.flush_request" or kind == "sessions.flush_done"
        or kind == "chat.input.submit" or kind:match("%.completion%.request$")
        or env.replay == true then
      record(env.body)
    end
  end)

  -- A writer can be opened before it is announced on the bus. Observe the
  -- writer paths independently; opening the read-only scan is expected.
  for _, name in ipairs({"open_append", "open_verified_append"}) do
    local append = nefor.fs[name]
    nefor.fs[name] = function(path, ...)
      record({kind = name, path = path})
      return append(path, ...)
    end
  end
  local open_scan = nefor.fs.open_append_scan
  nefor.fs.open_append_scan = function(path)
    local scan, total, err = open_scan(path)
    if not scan then return scan, total, err end
    return {
      read_line = function() return scan:read_line() end,
      close = function() return scan:close() end,
      verify_append = function()
        record({kind = "verify_append", path = path})
        return scan:verify_append()
      end,
    }, total
  end
  io.open = function(path, mode)
    if (mode == "a" or mode == "w" or mode == "a+" or mode == "w+" or mode == "r+")
        and tostring(path):match("/sessions/[^/]+%.jsonl$") then
      record({kind = "journal_write_open", path = path})
    end
    return open(path, mode)
  end
end
"#
        ),
    )
    .unwrap();
    let root = dir.join("data/nefor/sessions");
    std::fs::create_dir_all(&root).unwrap();
    let journal = root.join("corrupt.jsonl");
    let header = "{\"_session\":true,\"session_id\":\"corrupt\"}\n";
    let valid = format!(
        "{header}{}",
        "{\"origin\":\"plugin\",\"payload\":\"ignored\",\"ts\":0}\n".repeat(130)
    );
    for (bytes, message) in [
        (
            "{not valid json\n".to_owned(),
            "invalid JSON at session line 1",
        ),
        (
            format!("{valid}{{bad\n"),
            "invalid JSON at session line 132",
        ),
        (
            format!("{valid}{{}}"),
            "unterminated session JSONL line 132",
        ),
    ] {
        std::fs::write(&journal, &bytes).unwrap();
        let trace = dir.join("cold-resume-trace.jsonl");
        std::fs::write(&trace, "").unwrap();
        let out = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--format",
                "json",
                "--resume",
                "corrupt",
                "--prompt",
                "MUST_NOT_SUBMIT_CORRUPT_SESSION",
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["status"], "error");
        assert_eq!(result["error"]["code"], "session_failure");
        assert!(result["error"]["message"]
            .as_str()
            .unwrap()
            .contains(message));
        assert!(result["session_id"].is_null());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("session_id:"));
        assert_eq!(std::fs::read(&journal).unwrap(), bytes.as_bytes());
        let entries = std::fs::read_dir(&root)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path(), journal);
        let lines = std::fs::read_to_string(trace).unwrap();
        let rows: Vec<Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "expected only one rejection: {lines}");
        let failure = &rows[0];
        assert_eq!(failure["kind"], "sessions.transition_failed");
        assert_eq!(failure["operation"], "resume");
        assert!(result["request_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()));
        assert_eq!(failure["request_id"], result["request_id"]);
        assert_eq!(failure["session_id"], "corrupt");
        assert_eq!(failure["before_activation"], true);
        assert!(failure["resume_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()));
    }
}

#[test]
fn routed_replay_reader_fault_closes_cli_and_reader_without_submission() {
    let dir = isolated_example("routed-replay-fault-");
    let first = run(
        &dir,
        &["--frontend", "cli", "--format", "json", "--prompt", "hello"],
    );
    let first: serde_json::Value = serde_json::from_str(&success(&first)).unwrap();
    let session = first["session_id"].as_str().unwrap();
    let init = dir.join("fixture-config/init.lua");
    let original = std::fs::read_to_string(&init).unwrap();
    // Fail the physical file-reader boundary deterministically after size sampling.
    // The real sessions handler and NCP/CLI routing remain untouched.
    let shim = r#"
if os.getenv("REPLAY_READER_FAULT") == "1" then
  local open = nefor.fs.open_append_scan
  nefor.fs.open_append_scan = function(path)
    local scan, total, err = open(path)
    if not scan then return scan, total, err end
    return {
      read_line = function() return nil, "deterministic replay EIO" end,
      close = function()
        scan:close()
        local proof = assert(io.open("reader-closed", "a")); proof:write("closed\n"); proof:close()
      end,
    }, total
  end
end
"#;
    std::fs::write(init, format!("{shim}\n{original}")).unwrap();
    std::fs::write(dir.join("boundary-trace.jsonl"), "").unwrap();
    let fault = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--resume",
            session,
            "--prompt",
            "MUST_NOT_SUBMIT_AFTER_REPLAY_FAULT",
        ],
        &[("REPLAY_READER_FAULT", "1")],
    );
    assert_eq!(fault.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&fault.stdout).unwrap();
    assert_eq!(result["status"], "error");
    assert_eq!(result["error"]["code"], "session_failure");
    assert!(result["error"]["message"]
        .as_str()
        .unwrap()
        .contains("deterministic replay EIO"));
    assert!(result["request_id"]
        .as_str()
        .unwrap()
        .starts_with("request-"));
    assert_eq!(
        std::fs::read_to_string(dir.join("reader-closed")).unwrap(),
        "closed\n"
    );
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    assert!(!persisted.contains("MUST_NOT_SUBMIT_AFTER_REPLAY_FAULT"));
    let trace = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
    let rows = trace
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let failures = rows
        .iter()
        .filter(|row| row["body"]["kind"] == "sessions.transition_failed")
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["body"]["session_id"], session);
    assert!(!rows
        .iter()
        .any(|row| row["body"]["kind"] == "sessions.resume_done"));
    assert_eq!(failures[0]["body"]["request_id"], result["request_id"]);
    assert_eq!(failures[0]["body"]["before_activation"], true);
    assert!(rows
        .iter()
        .all(|row| row["body"]["kind"] != "sessions.flush_request"
            && row["body"]["kind"] != "sessions.flush_done"));
    let recovered = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--resume",
            session,
            "--prompt",
            "hello",
        ],
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&success(&recovered)).unwrap()["status"],
        "success"
    );
    println!("retained routed replay fault artifacts: {}", dir.display());
}

#[test]
fn accepted_real_mag_giant_join_has_small_authoritative_terminal() {
    let dir = isolated_example("mag-output-admission-");
    let branches = (0..18).map(|index| format!(
        "script(\"branch-{index}\", ShellScriptParams {{script: \"head -c 9437184 /dev/zero | tr '\\\\000' x\", cwd: \".\", timeout: Timeout.Seconds(10)}})"
    )).collect::<Vec<_>>().join(",\n");
    let program = format!(
        "import nefor.{{compile_graph, script, ShellScriptParams, Timeout, sequence}}\ncompile_graph(sequence([{branches}]))\n"
    );
    let behavior = format!(
        r#"
local mock = require("libs.mock-provider")
local program = [=[{program}]=]
mock.serve {{ respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "tool" and last.name == "mag-write-file" then
    return mock.tool_call("mag-apply", {{file="giant-join.mag"}})
  end
  if nefor.json.encode(last.content):find("mag_run", 1, true) or nefor.json.encode(last.content):find("Summarise octopuses in one sentence.", 1, true) then
    return mock.text("observed bounded MAG terminal")
  end
  if last.role == "tool" then
    return mock.text("waiting for MAG completion")
  end
  return mock.tool_call("mag-write-file", {{file="giant-join.mag",new_string=program}})
end }}
"#
    );
    std::fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        behavior,
    )
    .unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "summarise octopuses and lighthouses in parallel and combine into one paragraph",
        ],
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let session = result["session_id"].as_str().unwrap();
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    let bodies = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).ok()?;
            let env: serde_json::Value = serde_json::from_str(row["payload"].as_str()?).ok()?;
            Some(env["body"].clone())
        })
        .collect::<Vec<_>>();
    let terminals = bodies
        .iter()
        .filter(|body| body["kind"] == "mag.run_result" && body["failure"] == "output_delivery")
        .collect::<Vec<_>>();
    assert_eq!(
        terminals.len(),
        1,
        "accepted giant MAG output must yield one small authoritative terminal; artifacts {}",
        dir.display()
    );
    let run_id = &terminals[0]["run_id"];
    assert!(bodies
        .iter()
        .any(|body| body["kind"] == "mag.run_started" && body["run_id"] == *run_id));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(result["status"], "error");
    assert_eq!(result["error"]["run_id"], *run_id);
    assert_eq!(result["error"]["code"], "mag_run_failed");
    assert_eq!(terminals[0]["status"], "failed");
    assert!(terminals[0]["result"].is_null());
    assert_eq!(terminals[0]["persisted"], true);
    let output_path = terminals[0]["output_path"].as_str().unwrap();
    assert!(std::fs::metadata(output_path).unwrap().len() >= 9 * 1024 * 1024);
    let failed_index = bodies
        .iter()
        .position(|body| body["kind"] == "mag.run_result" && body["run_id"] == *run_id)
        .unwrap();
    // A completion can enter a still-running lead via FIFO steering or start
    // a new lead run. The canonical message receipt, not a fresh run ID,
    // proves that the terminal notification was actually consumed.
    let deliveries = bodies[failed_index + 1..]
        .iter()
        .filter(|body| {
            body["kind"] == "conversation.fact.recorded"
                && body["duplicate"] == false
                && body["event"]["kind"] == "message_started"
                && body["event"]["input_cause"] == "internal_async_completion"
        })
        .collect::<Vec<_>>();
    assert_eq!(deliveries.len(), 1, "one canonical completion delivery");
    let delivery = &deliveries[0]["event"];
    assert_eq!(delivery["role"], "user");
    assert_eq!(
        delivery["submission_ids"],
        serde_json::json!([result["request_id"]])
    );
    let delivery_message = &delivery["message_id"];
    let delivered_text = bodies
        .iter()
        .filter(|body| {
            body["kind"] == "conversation.fact.recorded"
                && body["event"]["kind"] == "content_chunk_appended"
                && body["event"]["message_id"] == *delivery_message
        })
        .filter_map(|body| body["event"]["chunk"]["data"].as_str())
        .collect::<String>();
    assert!(delivered_text.contains(run_id.as_str().unwrap()));
    assert!(delivered_text.contains("output admission failed"));
    assert!(bodies.iter().any(|body| {
        body["kind"] == "conversation.fact.recorded"
            && body["event"]["kind"] == "message_completed"
            && body["event"]["message_id"] == *delivery_message
    }));
    assert_eq!(result["answer"], "observed bounded MAG terminal");
    assert!(
        bodies
            .iter()
            .any(|body| body["kind"] == "mag.actor_killed" && body["run_id"] == *run_id),
        "failed run reclaims its actors"
    );
    assert!(terminals[0]["error"]
        .as_str()
        .unwrap()
        .contains("effects may have occurred"));
    assert_eq!(
        bodies
            .iter()
            .filter(|body| body["kind"] == "agentic_loop.request_completed"
                && body["request_id"] == result["request_id"])
            .count(),
        1
    );
    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--resume",
            session,
            "--prompt",
            "Summarise octopuses in one sentence.",
        ],
    );
    std::fs::write(dir.join("resume.stdout.json"), &resumed.stdout).unwrap();
    std::fs::write(dir.join("resume.stderr.log"), &resumed.stderr).unwrap();
    println!("retained accepted MAG output artifacts: {}", dir.display());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&success(&resumed)).unwrap()["status"],
        "success"
    );
}

#[test]
fn uncertain_workflow_is_not_prompted_or_dispatched_in_auto() {
    check_uncertain_call(
        "workflow",
        "lead-workflow.tool.prepare",
        "mag-apply",
        "not shown to be safe",
    );
}

#[test]
fn uncertain_file_write_is_not_prompted_or_dispatched_in_auto() {
    check_uncertain_call(
        "file",
        "basic-tools.tool.prepare",
        "write_file",
        "fixture could not establish write safety",
    );
}

fn stage_native_write_trace(dir: &Path) {
    std::fs::write(
        dir.join("fixture-config/trace-native-writes.lua"),
        include_str!("file_approval_order/trace_native_writes.lua"),
    )
    .unwrap();
}

// Drive the example from the session it actually opens, replacing only the
// noninteractive frontend (its auto-deny would end the request first).
fn stage_containment_driver(dir: &Path, policy: Option<&str>) {
    let config = dir.join("fixture-config");
    let policy = match policy {
        Some(policy) => format!(
            "assert(loadfile({:?}))()({policy:?})",
            root().join("engine/tests/file_approval_order/write_policy_fixture.lua"),
        ),
        None => "function(_, value) return value end".to_owned(),
    };
    std::fs::write(
        config.join("test-fixture.lua"),
        format!(
            r#"
local policy = {policy}
local driver = assert(loadfile({driver:?}))()
local trace = assert(loadfile({trace:?}))()
return function(phase, value)
  value = policy(phase, value)
  if phase == "cli-frontend" then return function() return 'fixture-frontend' end end
  if phase == "session-open" then
    driver(value.session_id, value.module_roots, value.gate, value.basic_tools, trace)
  end
  return value
end
"#,
            driver = config.join("containment-driver.lua"),
            trace = config.join("trace-native-writes.lua"),
        ),
    )
    .unwrap();
}

fn stage_write_policy_fixture(dir: &Path, policy: &str) {
    assert!(matches!(
        policy,
        "uncertain-marker" | "review" | "ordinary-image" | "alias"
    ));
    std::fs::write(
        dir.join("fixture-config/test-fixture.lua"),
        format!(
            "return assert(loadfile({:?}))()({policy:?})\n",
            root().join("engine/tests/file_approval_order/write_policy_fixture.lua"),
        ),
    )
    .unwrap();
}

fn check_uncertain_call(probe: &str, prepare_kind: &str, tool: &str, reason: &str) {
    for (mode, prompts, dispatches) in [("safe", 1, 0), ("auto", 0, 0), ("yolo", 0, 1)] {
        let dir = isolated_example("uncertain-call-");
        if probe == "file" {
            // The example agent lists writes for workers, not its lead. Give this fixture's lead
            // the ordinary write tool without changing its route.
            let path = dir.join("fixture-config/mag/lib/nefor/toolsets.json");
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            manifest["lead"]["tools"]
                .as_array_mut()
                .unwrap()
                .push("write_file".into());
            std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            stage_native_write_trace(&dir);
            let init = dir.join("fixture-config/init.lua");
            let source = std::fs::read_to_string(&init).unwrap();
            std::fs::write(
                init,
                format!(
                    "{source}\n{}",
                    r#"
            assert(loadfile(EXAMPLE_ROOT .. '/trace-native-writes.lua'))()(basic_tools.name, function(row)
              local f = assert(io.open('native-write-trace.jsonl', 'a'))
              assert(f:write(nefor.json.encode(row), '\n')); assert(f:close())
            end)
            "#
                ),
            )
            .unwrap();
            // Real containment is categorical. Inject uncertainty after native
            // preparation for this one fixture destination only.
            stage_write_policy_fixture(&dir, "uncertain-marker");
        }
        std::fs::write(
            dir.join("fixture-config/mock-provider/acceptance.lua"),
            include_str!("agentic_cli_mock_e2e/uncertain_call_provider.lua"),
        )
        .unwrap();
        let output = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--mode",
                mode,
                "--format",
                "json",
                "--prompt",
                probe,
            ],
        );
        if mode == "safe" {
            assert!(!output.status.success());
            let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(response["error"]["code"], "approval_required", "{response}");
        } else {
            let response: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
            assert_eq!(response["status"], "success", "{mode}: {response}");
            if mode == "auto" {
                let answer = response["answer"].as_str().unwrap();
                assert!(
                    answer.contains("auto mode refuses uncertain calls"),
                    "{answer}"
                );
                assert!(answer.contains(reason), "{answer}");
            }
        }

        // Read live envelopes: action requests need not be persisted in sessions.
        let trace = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
        let bodies: Vec<_> = trace
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["body"].take())
            .collect();
        let rows = |kind: &str| {
            bodies
                .iter()
                .filter(|body| body["kind"] == kind)
                .collect::<Vec<_>>()
        };
        assert!(
            rows("mag.execute")
                .iter()
                .any(|body| body["run_name"] == "lead"),
            "{mode}: no lead execution"
        );
        let prepares = rows(prepare_kind);
        assert_eq!(prepares.len(), 1, "{probe}/{mode}: {prepares:?}");
        let prepare = prepares[0];
        assert_eq!(prepare["name"], tool);
        let gate_id = prepare["id"].as_str().expect("prepare has a gate ID");
        assert!(
            rows("tool.prepared")
                .iter()
                .any(|body| body["id"] == gate_id && body["decision"] == "unsure"),
            "{probe}/{mode}: the same call must be assessed as uncertain in each mode"
        );
        assert_eq!(
            rows("chat.tool.permission_request").len(),
            prompts,
            "{mode}: permission requests"
        );
        assert_eq!(
            rows("mag.execute")
                .into_iter()
                .filter(|body| body["invocation_kind"] == "apply")
                .count(),
            if probe == "workflow" { dispatches } else { 0 },
            "{mode}: workflow dispatches"
        );
        assert!(
            rows("basic-tools.tool.invoke").is_empty(),
            "{probe}/{mode}: direct file invoke"
        );
        assert_eq!(
            rows("basic-tools.file.execute").len(),
            if probe == "file" { dispatches } else { 0 },
            "{probe}/{mode}: ordered file dispatches"
        );
        // The executor composition resolves instruction scope through Actions.
        let actions = rows("action.request")
            .into_iter()
            .filter(|action| action["operation"] != "git_worktree_root")
            .collect::<Vec<_>>();
        assert_eq!(
            actions.len(),
            if probe == "workflow" { dispatches } else { 0 },
            "{probe}/{mode}: action dispatches: {actions:?}"
        );
        if let Some(action) = actions.first() {
            assert_eq!(action["args"]["script"], "touch uncertain-marker.txt");
        }
        if probe == "file" {
            assert_uncertain_native_write(&dir, mode, gate_id, dispatches);
        }
        assert_eq!(
            dir.join("uncertain-marker.txt").exists(),
            dispatches == 1,
            "{mode}: marker"
        );
    }
}

/// An agent's approval policy is enforced end to end. The lead (Default)
/// applies a workflow holding a ReadOnly worker. The worker applies a workflow
/// whose command only reads: it is approved as a unit and its command runs
/// without anyone being asked. The worker then applies a workflow whose
/// command writes: the gate refuses it with an explanation and the command
/// never runs. No permission mode widens the worker.
fn assert_uncertain_native_write(dir: &Path, mode: &str, gate_id: &str, dispatches: usize) {
    use serde_json::Value;
    let trace = std::fs::read_to_string(dir.join("native-write-trace.jsonl")).unwrap();
    let rows: Vec<Value> = trace
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let by_kind = |kind: &str| {
        rows.iter()
            .filter(|row| row["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let prepares = by_kind("basic-tools.write.prepare");
    let executes = by_kind("basic-tools.write.execute");
    assert_eq!(prepares.len(), 1, "{mode}: {trace}");
    assert_eq!(prepares[0]["id"], gate_id, "{mode}: {trace}");
    assert_eq!(
        prepares[0]["path"], "uncertain-marker.txt",
        "{mode}: {trace}"
    );
    assert!(
        by_kind("basic-tools.capability.invoke").is_empty(),
        "{mode}: {trace}"
    );
    assert_eq!(executes.len(), dispatches, "{mode}: {trace}");
    if let Some(execute) = executes.first() {
        assert_eq!(execute["id"], prepares[0]["id"], "{mode}: {trace}");
        assert_eq!(execute["path"], prepares[0]["path"], "{mode}: {trace}");
        assert!(
            execute["handle"]
                .as_str()
                .is_some_and(|handle| !handle.is_empty()),
            "{mode}: {trace}"
        );
        assert_eq!(
            std::fs::read(dir.join("uncertain-marker.txt")).unwrap(),
            b"ordinary write"
        );
    }
}

#[test]
fn a_read_only_agents_workflows_are_decided_by_its_policy_in_every_mode() {
    for mode in ["safe", "auto", "yolo"] {
        let dir = isolated_example("approval-policy-");
        std::fs::copy(
            root().join("engine/tests/agentic_cli_mock_e2e/approval_policy_provider.lua"),
            dir.join("fixture-config/mock-provider/acceptance.lua"),
        )
        .unwrap();
        let output = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--mode",
                mode,
                "--format",
                "json",
                "--prompt",
                "APPROVAL_POLICY_PROBE",
            ],
        );
        let result: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
        assert_eq!(result["status"], "success", "{mode}: {result}");
        assert!(
            !dir.join("approval-marker.txt").exists(),
            "{mode}: the writing command never ran"
        );

        let session = result["session_id"].as_str().unwrap();
        let persisted = std::fs::read_to_string(
            dir.join("data/nefor/sessions")
                .join(format!("{session}.jsonl")),
        )
        .unwrap();
        let events = persisted
            .lines()
            .filter_map(|line| {
                let row: serde_json::Value = serde_json::from_str(line).ok()?;
                serde_json::from_str::<serde_json::Value>(row["payload"].as_str()?).ok()
            })
            .collect::<Vec<_>>();
        let bodies = events
            .iter()
            .map(|event| &event["body"])
            .collect::<Vec<_>>();
        let applies = bodies
            .iter()
            .filter(|body| body["kind"] == "tool-gate.tool.invoke" && body["name"] == "mag-apply")
            .collect::<Vec<_>>();
        assert_eq!(
            applies.len(),
            4,
            "{mode}: the lead applies once, the worker three times"
        );

        // The lead is a Default agent and is unaffected: its workflow, which
        // only holds a narrower agent, runs.
        assert_eq!(applies[0]["approval_policy"], "Default", "{mode}");
        assert_eq!(applies[0]["args"]["file"], "outer.mag", "{mode}");
        // The worker's calls carry the worker's own policy.
        assert_eq!(applies[1]["approval_policy"], "ReadOnly", "{mode}");
        assert_eq!(applies[2]["approval_policy"], "ReadOnly", "{mode}");

        let result_of = |call: &serde_json::Value| {
            bodies
                .iter()
                .find(|body| body["kind"] == "tool.result" && body["id"] == call["id"])
                .unwrap_or_else(|| panic!("{mode}: no result for {}", call["id"]))
        };
        assert!(
            result_of(applies[0])["error"].is_null(),
            "{mode}: {}",
            result_of(applies[0])
        );
        assert!(
            result_of(applies[1])["error"].is_null(),
            "{mode}: the read-only workflow is approved: {}",
            result_of(applies[1])
        );
        assert_eq!(
            result_of(applies[2])["error"],
            concat!(
                "tool `mag-apply` was not run: your approval policy is ReadOnly and the workflow ",
                "declares 1 node not shown to be allowed under the ReadOnly approval policy:\n",
                "- node `leave-a-mark` (shell script) `touch approval-marker.txt`: ",
                "not shown to be read-only"
            ),
            "{mode}: the model is told why its workflow was not run"
        );

        assert_eq!(applies[3]["args"]["file"], "wider.mag", "{mode}");
        assert_eq!(applies[3]["approval_policy"], "ReadOnly", "{mode}");
        assert_eq!(
            result_of(applies[3])["error"],
            concat!(
                "mag-apply: the workflow does not satisfy its creator's approval ceiling:\n",
                "- node `worker.tools`: the agent's approval policy is wider than its creator's ",
                "(requires Default)"
            ),
            "{mode}: the wider policy is a structural error, not a gate denial"
        );

        // The gate uses its own ID for the source's preparation and verdict.
        let prepared_for = |call: &serde_json::Value| {
            let prepare = bodies
                .iter()
                .find(|body| {
                    body["kind"] == "lead-workflow.tool.prepare" && body["caller_id"] == call["id"]
                })
                .unwrap_or_else(|| panic!("{mode}: no prepare request for {}", call["id"]));
            let gate_id = prepare["id"]
                .as_str()
                .expect("prepare request has a gate ID");
            bodies
                .iter()
                .any(|body| body["kind"] == "tool.prepared" && body["id"] == gate_id)
        };
        assert!(
            prepared_for(applies[2]),
            "{mode}: the writing workflow received a gate verdict"
        );
        assert!(
            !prepared_for(applies[3]),
            "{mode}: the structurally rejected workflow must not emit tool.prepared"
        );
        assert!(
            !bodies.iter().any(
                |body| body["kind"] == "mag.execute" && body["invocation_label"] == "wider.mag"
            ),
            "{mode}: the wider agent ran"
        );

        // The live action is not persisted; the runner records its typed arrival.
        let trace = std::fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
        let trace: Vec<serde_json::Value> = trace
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let commands = trace
            .iter()
            .map(|row| &row["body"])
            // The executor composition resolves instruction scope through Actions.
            .filter(|body| {
                body["kind"] == "action.request" && body["operation"] != "git_worktree_root"
            })
            .collect::<Vec<_>>();
        assert_eq!(
            commands.len(),
            1,
            "{mode}: exactly one command ran: {commands:?}"
        );
        assert_eq!(commands[0]["operation"], "shell.script", "{mode}");
        assert_eq!(
            commands[0]["args"]["script"], "printf 'read-only-ran'",
            "{mode}"
        );
        assert!(commands[0]["workflow_node"].is_null(), "{mode}");
        assert!(commands[0]["approval_policy"].is_null(), "{mode}");
        assert!(
            trace.iter().any(|row| row["from"] == "actions"
                && row["body"]["kind"] == "action.result"
                && row["body"]["id"] == commands[0]["id"]
                && row["body"]["output"]["stdout"] == "read-only-ran"),
            "{mode}: the read-only command produced its output"
        );
        assert!(
            !bodies
                .iter()
                .any(|body| body["kind"] == "basic-tools.tool.prepare"),
            "{mode}: a node of an approved workflow is not decided again"
        );
        assert!(
            !bodies.iter().any(|body| {
                body["kind"] == "chat.tool.permission_request"
                    || body["kind"] == "chat.tool.popup_request"
            }),
            "{mode}: a ReadOnly agent is never asked about"
        );
        // Each agent's request describes mag-apply for that agent's policy:
        // the ReadOnly worker is told what is rejected, the Default lead gets
        // the registered description with nothing appended.
        let descriptions = std::fs::read_to_string(dir.join("approval-descriptions.txt")).unwrap();
        let described = |who: &str| {
            descriptions
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{who}=")))
                .unwrap_or_else(|| panic!("{mode}: no description noted for {who}: {descriptions}"))
                .to_owned()
        };
        assert_eq!(described("lead"), "REGISTERED", "{mode}");
        let worker_description = described("worker");
        assert!(
            worker_description.starts_with("Runs MAG code.")
                && worker_description.ends_with(
                    "Your approval policy is ReadOnly: shell/script and process nodes whose commands \
                     are classified as read-only are permitted; command execution is not prohibited. Commands \
                     not established as read-only, or agents with a wider approval policy than yours, are rejected."
                ),
            "{mode}: {worker_description}"
        );

        let started = bodies
            .iter()
            .copied()
            .filter(|body| body["kind"] == "mag.run_started")
            .collect::<Vec<_>>();
        assert_eq!(started.len(), 3, "{mode}: {started:?}");
        let started_run = |name: &str| {
            started
                .iter()
                .copied()
                .find(|body| body["run_name"] == name)
                .unwrap_or_else(|| panic!("{mode}: no persisted start for {name}: {started:?}"))
        };
        let [lead, outer, reads] = ["lead", "outer", "reads"].map(started_run);
        let [lead_id, outer_id, reads_id] = [lead, outer, reads].map(|body| {
            body["run_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| panic!("{mode}: missing run ID: {body}"))
        });
        assert!(
            lead_id != outer_id && outer_id != reads_id && lead_id != reads_id,
            "{mode}: the three starts must have distinct IDs: {started:?}"
        );
        assert!(lead.get("parent_run_id").is_none(), "{mode}: {lead}");
        assert_eq!(outer["parent_run_id"], lead_id, "{mode}: {outer}");
        assert_eq!(reads["parent_run_id"], outer_id, "{mode}: {reads}");

        // The writing workflow's file was written by prepare into the worker's
        // own node workspace, inside the run that holds the worker, and it
        // stays there for the author to fix. The lead's workspace holds only
        // the lead's file.
        let mag_dir = dir.join("data/nefor/sessions").join(session).join("mag");
        let outer_run = bodies
            .iter()
            .find(|body| body["kind"] == "mag.execute" && body["invocation_label"] == "outer.mag")
            .and_then(|body| body["run_id"].as_str())
            .unwrap_or_else(|| panic!("{mode}: the outer run was executed"));
        let worker_dir = mag_dir.join("runs").join(outer_run).join("worker");
        assert!(
            worker_dir.join("writes.mag").is_file(),
            "{mode}: the refused workflow's source stays in the worker's workspace"
        );
        assert!(worker_dir.join("reads.mag").is_file(), "{mode}");
        assert!(mag_dir.join("lead/outer.mag").is_file(), "{mode}");
        assert!(
            !mag_dir.join("lead/writes.mag").exists() && !mag_dir.join("writes.mag").exists(),
            "{mode}: a node's source is not written into the lead's or the session's folder"
        );
    }
}

#[test]
fn fresh_lead_gate_calls_use_reopened_instruction_memory() {
    use serde_json::Value;

    fn stage(dir: &Path) {
        fs::write(
            dir.join("fixture-config/mock-provider/acceptance.lua"),
            r#"
local mock = require('libs.mock-provider')
local files = assert(os.getenv('NEFOR_TEST_INSTRUCTION_FILES')):gmatch('[^\n]+')
local phase = assert(os.getenv('NEFOR_TEST_INSTRUCTION_PHASE'))
local reads = 0
mock.serve {respond = function(request)
  if reads > 0 then
    local last = request.messages[#request.messages]
    assert(last.role == 'tool' and last.name == 'read_file')
    assert(last.content:find('instruction probe payload', 1, true), last.content)
  end
  reads = reads + 1
  local path = files()
  if path then
    return mock.tool_calls {{id = phase .. '-read-' .. reads, name = 'read_file', arguments = {path = path}}}
  end
  return mock.text('instruction probe settled')
end}
"#,
        )
        .unwrap();
    }

    fn events(log: &str) -> Vec<Value> {
        log.lines()
            .filter_map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                (row["origin"] == "step")
                    .then(|| serde_json::from_str(row["payload"].as_str().unwrap()).unwrap())
            })
            .collect()
    }

    fn assert_turn(log: &str, paths: &[&str], notices: &[&str], mode: &str) {
        let events = events(log);
        let matching =
            |kind: &'static str| events.iter().filter(move |env| env["body"]["kind"] == kind);
        let calls: Vec<_> = matching("tool-gate.tool.invoke").collect();
        assert_eq!(calls.len(), paths.len(), "{calls:?}");
        for (env, path) in calls.into_iter().zip(paths) {
            assert_eq!(env["from"], "mag");
            assert_eq!(env["body"]["invocation"]["principal"], "lead");
            assert_eq!(env["body"]["args"]["path"], *path);
            let id = &env["body"]["id"];
            assert_eq!(
                matching("tool.file_allowed")
                    .filter(|e| e["from"] == "tool-gate" && e["body"]["id"] == *id)
                    .count(),
                1
            );
        }
        let emitted: Vec<_> = matching("chat.instruction.notice")
            .map(|env| env["body"]["path"].as_str().unwrap())
            .collect();
        assert_eq!(emitted, notices);
        assert_eq!(matching("tool.instruction.memory_recorded")
            .filter(|env| env["from"] == "tool-gate" && env["body"]["observation"] == "reminder")
            .map(|env| env["body"]["path"].as_str().unwrap()).collect::<Vec<_>>(), notices);
        assert_eq!(
            matching("tool-gate.mode_changed")
                .map(|env| {
                    assert_eq!(env["from"], "tool-gate");
                    env["body"]["mode"].as_str().unwrap()
                })
                .collect::<Vec<_>>(),
            ["safe", mode]
        );
        let flush = matching("sessions.flush_request").next().unwrap();
        assert_eq!(flush["from"], "cli");
        let done = matching("sessions.flush_done").next().unwrap();
        assert_eq!(done["from"], "sessions");
        assert_eq!(done["body"]["request_id"], flush["body"]["request_id"]);
        assert_eq!(matching("sessions.session_end").count(), 1);
    }

    // Keep only the external repositories: a fresh read of the old one must
    // still be able to discover its instructions, or silence proves nothing.
    let projects = tempfile::tempdir_in(root().join("tmp")).unwrap();
    let scope = |name| {
        let repo = projects.path().join(name);
        fs::create_dir(&repo).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        fs::write(repo.join("AGENTS.md"), "fixture instructions\n").unwrap();
        fs::write(repo.join("probe.txt"), "instruction probe payload\n").unwrap();
        repo.canonicalize().unwrap()
    };
    let old = scope("old-scope");
    let old_path = old.join("probe.txt");
    let old_path = old_path.to_str().unwrap();
    let live = isolated_example("instructions-live-");
    stage(&live);
    let out = run_with_env(
        &live,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--mode",
            "yolo",
            "--prompt",
            "Remember an instruction scope",
        ],
        &[
            ("NEFOR_TEST_INSTRUCTION_FILES", old_path),
            ("NEFOR_TEST_INSTRUCTION_PHASE", "live"),
        ],
    );
    let out: Value = serde_json::from_str(&success(&out)).unwrap();
    assert_eq!(out["answer"], "instruction probe settled");
    let id = out["session_id"].as_str().unwrap();
    let relative_log = Path::new("data/nefor/sessions").join(format!("{id}.jsonl"));
    let seed = fs::read_to_string(live.join(&relative_log)).unwrap();
    assert_turn(&seed, &[old_path], &[old.to_str().unwrap()], "yolo");
    fs::remove_dir_all(&live).unwrap();

    let new = scope("new-scope");
    let new_path = new.join("probe.txt");
    let new_path = new_path.to_str().unwrap();
    let files = format!("{old_path}\n{new_path}");
    for phase in ["framed", "cold"] {
        let dir = isolated_example("instructions-reopen-");
        if phase == "cold" {
            stage_provider_history_cold_import(&dir, true);
        }
        stage(&dir);
        let log = dir.join(&relative_log);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, &seed).unwrap();
        let out = run_with_env(
            &dir,
            &[
                "--frontend",
                "cli",
                "--format",
                "json",
                "--mode",
                "auto",
                "--resume",
                id,
                "--prompt",
                "Read the old and new instruction scopes",
            ],
            &[
                ("NEFOR_TEST_INSTRUCTION_FILES", &files),
                ("NEFOR_TEST_INSTRUCTION_PHASE", phase),
            ],
        );
        let out: Value = serde_json::from_str(&success(&out)).unwrap();
        assert_eq!(out["session_id"], id, "{phase}");
        assert_eq!(out["answer"], "instruction probe settled", "{phase}");
        let after = fs::read_to_string(log).unwrap();
        assert_turn(
            after.strip_prefix(&seed).unwrap(),
            &[old_path, new_path],
            &[new.to_str().unwrap()],
            "auto",
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn first_project_action_announces_skills_to_its_agent_only() {
    let project = isolated_example("project-skills-");
    let dir = project.join("launch");
    std::fs::create_dir(&dir).unwrap();
    for name in ["home", "config", "data", "cache", "bin", "fixture-config"] {
        std::fs::rename(project.join(name), dir.join(name)).unwrap();
    }
    let root_skill = project.join(".custom/root-probe/SKILL.md");
    std::fs::create_dir_all(root_skill.parent().unwrap()).unwrap();
    std::fs::write(root_skill, "disposable fixture").unwrap();
    std::fs::copy(
        root().join("engine/tests/agentic_cli_mock_e2e/project_skills_provider.lua"),
        dir.join("fixture-config/mock-provider/acceptance.lua"),
    )
    .unwrap();
    for path in [
        "initial.txt",
        "project-a/.custom/alpha-probe/SKILL.md",
        "project-b/.custom/beta-probe/skill.md",
        ".custom/startup-probe/SKILL.md",
        "global/global-probe/SKILL.md",
        "project-a/AGENTS.md",
        "project-a/sub/first.txt",
        "project-a/other/second.txt",
        "project-b/sub/first.txt",
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "disposable fixture").unwrap();
    }
    for project in [project, dir.join("project-a"), dir.join("project-b")] {
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(project)
            .status()
            .unwrap()
            .success());
    }
    let local_config = dir.join("fixture-config/config/local.lua");
    std::fs::write(
        local_config,
        format!(
            "return {{ skills_folders = {{ '.custom', {:?} }} }}",
            dir.join("global").display().to_string()
        ),
    )
    .unwrap();
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--prompt",
            "PROJECT_SKILLS_PROBE",
            "--format",
            "json",
        ],
    );
    let answer: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
    assert_eq!(answer["answer"], "lead verified project skills");
    let persisted = accepted_session_text(&dir, "PROJECT_SKILLS_PROBE");
    assert!(
        persisted.contains("worker verified project skills"),
        "worker did not verify its own model input"
    );
    let notices: Vec<_> = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).ok()?;
            let envelope: serde_json::Value =
                serde_json::from_str(row["payload"].as_str()?).ok()?;
            let body = &envelope["body"];
            let event = &body["event"];
            let text = event["chunk"]["data"].as_str()?;
            (body["kind"] == "conversation.fact.recorded"
                && text.starts_with("Project skills for "))
            .then(|| {
                (
                    event["conversation_id"].as_str().unwrap().to_owned(),
                    text.to_owned(),
                )
            })
        })
        .collect();
    assert_eq!(
        notices.len(),
        3,
        "one recorded A and B for lead, one A for worker"
    );
    let lead = notices
        .iter()
        .find(|(_, text)| text.contains("beta-probe"))
        .unwrap();
    assert_eq!(notices.iter().filter(|(id, _)| id == &lead.0).count(), 2);
    assert!(notices
        .iter()
        .filter(|(id, _)| id != &lead.0)
        .all(|(_, text)| text.contains("alpha-probe")));

    // No project action on the resumed turn: only replay can supply the notices.
    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            answer["session_id"].as_str().unwrap(),
            "--prompt",
            "PROJECT_SKILLS_RESUME",
        ],
    );
    assert_eq!(
        success(&resumed).trim(),
        "resumed lead verified project skills"
    );
}

#[test]
fn cold_resume_of_interrupted_lead_does_not_readmit_old_turn() {
    let dir = isolated_example("cold-interrupted-lead-");
    let old_prompt = "INTERRUPTED_LEAD_PROBE";
    std::fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        r#"
local mock = require("libs.mock-provider")
mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.content == "INTERRUPTED_LEAD_PROBE" then
    return mock.text("Interrupted output must not complete.", { delay_ms = 30000 })
  end
  for _, message in ipairs(request.messages) do
    if message.role == "user" and message.content == "INTERRUPTED_LEAD_PROBE" then
      return mock.text("Resumed with the interrupted prompt in history.")
    end
  end
  return mock.error("Resume lost the interrupted prompt.")
end }
"#,
    )
    .unwrap();
    add_fixture_layer(
        &dir,
        "interrupt-first-turn",
        r#"
return function(phase, value)
  if phase ~= "actor-start" then return value end
  local stopped = false
  nefor.bus.on_event("conversation.fact.recorded", function(entry)
    local event = nefor.json.decode(entry.payload).body.event
    if not stopped and event.kind == "turn_started" and event.actor_id == "lead-model" then
      stopped = true
      require("core.envelope").emit(nil, { kind = "chat.interrupt", turn_id = event.turn_id, drop_queued = true })
    end
  end)
  return value
end
"#,
    );
    let interrupted = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            old_prompt,
        ],
    );
    // The resumed run uses the stock composition.
    std::fs::remove_file(dir.join("fixture-config/test-fixture.lua")).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&interrupted.stdout).unwrap();
    assert_eq!(result["status"], "interrupted", "{interrupted:?}");
    let session = result["session_id"].as_str().unwrap();
    let file = dir
        .join("data/nefor/sessions")
        .join(format!("{session}.jsonl"));
    let saved = std::fs::read_to_string(&file).unwrap();
    let wire_bodies = |text: &str| -> Vec<serde_json::Value> {
        text.lines()
            .filter_map(|line| {
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let envelope: serde_json::Value =
                    serde_json::from_str(row["payload"].as_str()?).unwrap();
                Some(envelope["body"].clone())
            })
            .collect()
    };
    let previous = wire_bodies(&saved);
    let old_run = previous
        .iter()
        .find(|row| {
            row["kind"] == "mag.host.input" && row["packet"]["value"]["constructor"] == "Begin"
        })
        .unwrap()["run_id"]
        .clone();
    assert!(
        previous
            .iter()
            .any(|row| row["event"]["kind"] == "turn_interrupted"
                && row["event"]["run_id"] == old_run),
        "the lead turn must be durably interrupted"
    );
    let prompt = "Summarise octopuses in one sentence.";
    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            session,
            "--format",
            "json",
            "--prompt",
            prompt,
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&resumed)).unwrap();
    assert_eq!(result["session_id"], session);
    assert!(String::from_utf8_lossy(&resumed.stdout)
        .contains("Resumed with the interrupted prompt in history."));
    let after_resume = std::fs::read_to_string(file).unwrap();
    let new = wire_bodies(
        after_resume
            .strip_prefix(&saved)
            .expect("session append-only"),
    );
    let begins: Vec<_> = new
        .iter()
        .filter(|row| {
            row["kind"] == "mag.host.input" && row["packet"]["value"]["constructor"] == "Begin"
        })
        .collect();
    assert_eq!(
        begins.len(),
        1,
        "replay must not readmit the interrupted turn"
    );
    assert_ne!(begins[0]["run_id"], old_run, "cold resume uses a new graph");
    assert_eq!(
        begins[0]["packet"]["value"]["value"]["messages"][0]["content"],
        prompt
    );
    assert!(
        !new.iter().any(|row| row["kind"] == "tool.invoke"),
        "replay must not reissue old tool calls"
    );
}

#[test]
fn example_relays_a_bounded_deferred_result_to_its_worker() {
    verify_deferred_worker(false);
}

/// The child job finishes and its relay reaches MAG while the worker's own
/// async gate response ("Started") is still held in transit. The worker must
/// still see Started first and then exactly one completion nudge.
#[test]
fn example_orders_a_deferred_result_that_overtakes_its_gate_response() {
    verify_deferred_worker(true);
}

fn verify_deferred_worker(overtake: bool) {
    let dir = isolated_example(if overtake {
        "overtake-worker-"
    } else {
        "deferred-worker-"
    });
    let config = dir.join("fixture-config");
    let provider = include_str!("agentic_cli_mock_e2e/deferred_worker_provider.lua");
    if overtake {
        // The example's opt-in fixture hook (config/fixture.lua) runs this at
        // actor start; stock startup has no hook.
        std::fs::write(
            config.join("test-fixture.lua"),
            include_str!("agentic_cli_mock_e2e/deferred_worker_overtake.lua"),
        )
        .unwrap();
        assert_eq!(provider.matches("sleep 4").count(), 1);
        assert_eq!(provider.matches(", {delay_ms = 2500}").count(), 1);
        std::fs::write(
            config.join("mock-provider/acceptance.lua"),
            provider
                .replace("sleep 4", "true")
                .replace(", {delay_ms = 2500}", ""),
        )
        .unwrap();
    } else {
        std::fs::write(config.join("mock-provider/acceptance.lua"), provider).unwrap();
    }
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            "DEFERRED_WORKER_PROBE",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&success(&output)).unwrap();
    assert_eq!(result["status"], "success");
    let session = result["session_id"].as_str().unwrap();
    let persisted = std::fs::read_to_string(
        dir.join("data/nefor/sessions")
            .join(format!("{session}.jsonl")),
    )
    .unwrap();
    let bodies: Vec<serde_json::Value> = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let env: serde_json::Value = serde_json::from_str(row["payload"].as_str()?).ok()?;
            Some(env["body"].clone())
        })
        .collect();
    assert!(bodies.iter().any(|e| e["kind"] == "mag.run_result"
        && e["result"]["value"]["value"] == "Worker consumed deferred child."));
    let relay = bodies
        .iter()
        .find(|e| {
            e["kind"] == "mag.deferred_reply"
                && e["value"]["text"]
                    .as_str()
                    .is_some_and(|s| s.contains("child-start:"))
        })
        .unwrap();
    let invocation = bodies
        .iter()
        .find(|row| {
            row["kind"] == "tool-gate.tool.invoke"
                && row["invocation"]["capability_id"] == relay["id"]
        })
        .expect("deferred reply must retain the originating capability id");
    let owner = &invocation["invocation"];
    assert_eq!(owner["deferred_reply"], true);
    assert_eq!(owner["principal"], "subagent");
    assert_eq!(owner["session_id"], session);
    let nudges: Vec<_> = bodies
        .iter()
        .filter(|row| {
            row["kind"] == "conversation.fact.recorded"
                && row["event"]["kind"] == "message_started"
                && row["event"]["input_cause"] == "internal_async_completion"
                && row["event"]["conversation_id"] == owner["conversation_id"]
        })
        .map(|row| &row["event"])
        .collect();
    assert_eq!(
        nudges.len(),
        1,
        "deferred child nudges its owning worker exactly once"
    );
    let nudge = nudges[0];
    assert_eq!(nudge["run_id"], owner["run_id"]);
    assert_eq!(nudge["role"], "user");
    if overtake {
        let cap = relay["id"].as_str().unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("overtake-trace")).unwrap(),
            format!("hold {cap}\nrelay {cap}\nrelease {cap}\n")
        );
        let ack = bodies
            .iter()
            .find(|row| {
                row["kind"] == "tool.result"
                    && row["id"] == cap
                    && row["completion_delivery"] == "async"
            })
            .unwrap();
        let job = &ack["output"]["run_id"];
        assert!(job.is_string());
        let terminal = bodies
            .iter()
            .position(|row| row["kind"] == "mag.run_result" && row["run_id"] == *job)
            .unwrap();
        let early_relay = bodies
            .iter()
            .position(|row| std::ptr::eq(row, relay))
            .unwrap();
        let barrier = bodies
            .iter()
            .position(|row| {
                row["kind"] == "mag.pong" && row["in_reply_to"] == format!("test-overtake:{cap}")
            })
            .unwrap();
        let receipts: Vec<_> = bodies
            .iter()
            .enumerate()
            .filter(|(_, row)| row["kind"] == "mag.deferred_reply_received" && row["id"] == cap)
            .collect();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].1["accepted"], true);
        assert!(terminal < early_relay && early_relay < barrier && barrier < receipts[0].0);
        let started: Vec<_> = bodies
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                let event = &row["event"];
                row["kind"] == "conversation.fact.recorded"
                    && event["kind"] == "tool_result_recorded"
                    && event["completion_delivery"] == "async"
                    && event["conversation_id"] == owner["conversation_id"]
                    && event["run_id"] == owner["run_id"]
                    && event["result"]
                        .as_str()
                        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                        .is_some_and(|result| {
                            result["run_id"] == *job && result["status"] == "executing"
                        })
            })
            .collect();
        assert_eq!(started.len(), 1);
        let consumed = bodies
            .iter()
            .position(|row| std::ptr::eq(&row["event"], nudge))
            .unwrap();
        assert!(barrier < started[0].0 && started[0].0 < consumed);
    }
    assert!(bodies.iter().any(|row| {
        row["kind"] == "conversation.fact.recorded"
            && row["event"]["message_id"] == nudge["message_id"]
            && row["event"]["chunk"]["data"]
                .as_str()
                .is_some_and(|text| text.contains("child-start:"))
    }));
    let raw = relay["value"]["text"].as_str().unwrap();
    let envelope: serde_json::Value = serde_json::from_str(raw).unwrap();
    assert_eq!(
        envelope["value"],
        format!("child-start:{}:child-end", "⛰é🙂".repeat(5000))
    );
    let path = relay["value"]["output_path"]["value"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), raw);
}

#[test]
fn detached_worker_result_does_not_stop_the_lead() {
    let dir = isolated_example("detached-worker-");
    std::fs::copy(
        root().join("engine/tests/agentic_cli_mock_e2e/detached_worker_provider.lua"),
        dir.join("fixture-config/mock-provider/acceptance.lua"),
    )
    .unwrap();
    let prompt = "DETACHED_WORKER_PROBE";
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "yolo",
            "--format",
            "json",
            "--prompt",
            prompt,
        ],
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("expected a request outcome: {e}; {output:?}"));
    assert_eq!(result["status"], "error");
    assert_eq!(result["error"]["code"], "completion_undeliverable");
    assert_eq!(result["answer"], "Lead continuation survived.");

    let persisted = accepted_session_text(&dir, prompt);
    let bodies: Vec<_> = persisted
        .lines()
        .filter_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let env: serde_json::Value = serde_json::from_str(row["payload"].as_str()?).unwrap();
            Some(env["body"].clone())
        })
        .collect();
    let owner_terminal = bodies
        .iter()
        .position(|body| {
            body["kind"] == "mag.run_result"
                && body["result"]["value"]["value"] == "Detached worker finished."
        })
        .expect("worker published its final answer");
    let child_terminal = bodies
        .iter()
        .position(|body| {
            body["kind"] == "mag.run_result"
                && body["run_id"] == result["error"]["run_id"]
                && body["result"]["value"]["stdout"] == "detached-private-result"
        })
        .expect("child completed successfully after release");
    assert!(owner_terminal < child_terminal);
    let completions: Vec<_> = bodies
        .iter()
        .filter(|body| {
            body["kind"] == "agentic_loop.request_completed"
                && body["request_id"] == result["request_id"]
        })
        .collect();
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0]["error"], result["error"]);
    // The session file records the live bus, so the notice is in it once;
    // resume does not project it back (sessions replay filter).
    let notices: Vec<_> = bodies
        .iter()
        .filter(|body| body["kind"] == "chat.error.append" && body["non_terminal"] == true)
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["title"], "Detached result undeliverable");
    assert!(
        !bodies.iter().any(|body| {
            body["kind"] == "conversation.fact.recorded"
                && body["event"]["chunk"]["data"]
                    .as_str()
                    .is_some_and(|text| text.contains("detached-private-result"))
        }),
        "a detached child result must not reach any conversation"
    );
}

// Stage one repository fixture layer through the example's hook, keeping the
// layers staged before it. A layer returns `function(phase, value) -> value`.
// Staging the same layer twice is a no-op.
fn add_fixture_layer(dir: &Path, name: &str, source: &str) {
    let config = dir.join("fixture-config");
    let fixture = config.join("test-fixture.lua");
    let layer = config.join(format!("fixture-{name}.lua"));
    if layer.exists() {
        return;
    }
    fs::write(&layer, source).unwrap();
    let previous = if fixture.exists() {
        let inner = config.join(format!("fixture-before-{name}.lua"));
        fs::rename(&fixture, &inner).unwrap();
        format!("assert(loadfile({inner:?}))()")
    } else {
        "function(_, value) return value end".to_owned()
    };
    fs::write(
        &fixture,
        format!(
            "local previous = {previous}\nlocal layer = assert(loadfile({layer:?}))()\n\
             return function(phase, value) return layer(phase, previous(phase, value)) end\n"
        ),
    )
    .unwrap();
}

fn stage_example_cold_import(dir: &Path) {
    stage_provider_history_cold_import(dir, true);

    add_fixture_layer(
        dir,
        "startup-import-trace",
        include_str!("agentic_cli_mock_e2e/startup_import_trace.lua"),
    );
}

#[test]
fn example_dispatch_preserves_file_order_across_authentic_process_exit() {
    for case in [
        "verdict-first",
        "loss-first",
        "result-first",
        "native-result-withheld",
    ] {
        let dir = isolated_example("ordered-file-loss-");
        let config = dir.join("fixture-config");
        std::fs::write(dir.join("edited.txt"), "seed").unwrap();
        std::fs::write(
            dir.join("file-loss.mag"),
            include_str!("file_approval_order/program.mag"),
        )
        .unwrap();
        std::fs::write(
            config.join("file-loss-driver.lua"),
            include_str!("file_approval_order/example_driver.lua"),
        )
        .unwrap();
        std::fs::write(
            config.join("mock-provider/acceptance.lua"),
            include_str!("file_approval_order/example_provider.lua"),
        )
        .unwrap();
        // Drive the real example agent without the noninteractive frontend's
        // auto-deny, and trace native ingress, through the example's opt-in
        // fixture hook, not a source patch.
        std::fs::write(
            config.join("test-fixture.lua"),
            format!(
                r#"
local policy = assert(loadfile({policy:?}))()("review")
local driver = assert(loadfile({driver:?}))()
-- The executor takes the global dispatch when boot ends, so the driver's
-- routing hold is reached through a wrapper installed during boot. The hook
-- reloads this file for every phase; the routing state lives in a global.
return function(phase, value)
  value = policy(phase, value)
  if phase == "cli-frontend" then return function() return 'fixture-frontend' end end
  if phase == "session-open" then
    local wrapper = dispatch
    dispatch = FIXTURE_ROUTING.stock
    driver({case:?}, value.session_id, value.module_roots, value.gate, value.basic_tools, value.agentic_loop)
    FIXTURE_ROUTING.held, dispatch = dispatch, wrapper
  end
  if phase == "actor-start" then
    FIXTURE_ROUTING = {{ stock = dispatch }}
    dispatch = function(log) return (FIXTURE_ROUTING.held or FIXTURE_ROUTING.stock)(log) end
  end
  if phase ~= "actor-start" then return value end
  for _, step in ipairs(value) do
    for _, spec in ipairs(step.actors or {{}}) do
      if spec.name == "basic-tools" then
        local native_ingress = spec.from_plugin
        spec.from_plugin = function(envs)
          for _, env in ipairs(envs) do
            local b = env.body
            if b.kind == 'basic-tools.write.prepared' or b.kind == 'basic-tools.write.result' then
              local f = assert(io.open('file-loss-trace.jsonl', 'a'))
              assert(f:write(nefor.json.encode({{kind=b.kind, id=b.id,
                output=b.kind == 'basic-tools.write.result' and b.output or nil, error=b.error}}), '\n'))
              assert(f:close())
            end
            if {case:?} == 'native-result-withheld' and b.kind == 'basic-tools.write.result' then
              -- Fault injection at authenticated native ingress, before the stock consumer.
              -- Do not translate, publish, or synthesize the missing result.
              nefor.engine.shutdown {{ code = 0, reason = 'native prepared result withheld', grace_ms = 200 }}
            else
              native_ingress {{ env }}
            end
          end
        end
      end
    end
  end
  return value
end
"#,
                policy = root().join("engine/tests/file_approval_order/write_policy_fixture.lua"),
                driver = config.join("file-loss-driver.lua"),
            ),
        )
        .unwrap();
        let output = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--mode",
                "safe",
                "--prompt",
                "file loss fixture",
            ],
        );
        let trace = std::fs::read_to_string(dir.join("file-loss-trace.jsonl")).unwrap_or_default();
        assert!(
            output.status.success(),
            "{case}: {}\n{trace}\n{}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        let rows: Vec<serde_json::Value> = trace
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let positions = |kind: &str| {
            rows.iter()
                .enumerate()
                .filter(|(_, row)| row["kind"] == kind)
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        let one = |kind: &str| {
            let matches = positions(kind);
            assert_eq!(matches.len(), 1, "{case}: {kind}\n{trace}");
            matches[0]
        };
        if case != "loss-first" {
            let allowed = one("tool.file_allowed");
            let dispatch = one("basic-tools.file.execute");
            let prepared = one("basic-tools.write.prepared");
            let execute = one("fixture.native_write_execute");
            let native = one("basic-tools.write.result");
            assert!(
                prepared < allowed && allowed < dispatch && execute < native && dispatch < native,
                "{trace}"
            );
            assert_eq!(rows[prepared]["id"], rows[execute]["id"]);
            assert_eq!(rows[native]["id"], rows[execute]["id"]);
            assert_eq!(rows[dispatch]["preparation_id"], rows[execute]["id"]);
            assert_eq!(
                rows[dispatch]["id"],
                rows[dispatch]["invocation"]["capability_id"]
            );
            assert_ne!(rows[native]["id"], rows[dispatch]["id"]);
            assert!(rows[native]["output"]
                .as_str()
                .unwrap()
                .contains("edited.txt"));
            // Executor instruction discovery asks Actions for git_worktree_root;
            // the write itself must not go through Actions.
            let lookups: Vec<_> = rows
                .iter()
                .filter(|row| {
                    row["kind"] == "action.request" && row["operation"] == "git_worktree_root"
                })
                .map(|row| row["id"].clone())
                .collect();
            assert!(
                rows.iter().all(|row| {
                    !(row["kind"] == "action.request" || row["kind"] == "action.result")
                        || lookups.contains(&row["id"])
                }),
                "{trace}"
            );
        }
        if case == "native-result-withheld" {
            assert_eq!(
                std::fs::read_to_string(dir.join("edited.txt")).unwrap(),
                "seed+edited"
            );
            assert!(!dir.join("file-loss-feedback.json").exists());
            for kind in [
                "tool.result",
                "conversation.fact.recorded",
                "mag.run_complete",
                "mag.run_result",
                "actor.handler_failed",
            ] {
                assert!(positions(kind).is_empty(), "{kind}: {trace}");
            }
            continue;
        }
        let result = one("mag.run_result");
        let complete = one("mag.run_complete");
        assert!(complete < result, "{trace}");
        assert_eq!(rows[result]["status"], "completed", "{trace}");
        assert_eq!(rows[result]["persisted"], true, "{trace}");
        let artifact = rows[result]["output_path"].as_str().unwrap();
        assert_eq!(rows[complete]["output_path"], artifact);
        assert_eq!(rows[complete]["persisted"], true);
        assert_eq!(
            rows[complete]["artifact"]["value"],
            rows[result]["result"]["value"]
        );
        assert_eq!(
            rows[complete]["artifact"]["arrival_id"],
            rows[result]["result"]["arrival_id"]
        );
        assert!(
            positions("actor.handler_failed").is_empty(),
            "{case}: {trace}"
        );
        if case == "verdict-first" {
            let failure = &rows[one("fixture.gate_delivery_failed")]["failure"];
            assert!(
                matches!(
                    failure["error_kind"].as_str(),
                    Some("unavailable" | "writer_closed")
                ),
                "{trace}"
            );
            assert!(positions("fixture.gate_fallback").is_empty(), "{trace}");
        }
        if case == "result-first" {
            let failure = one("ncp.delivery_failed");
            let fallback = one("fixture.unrelated_fallback");
            assert!(failure < fallback, "{trace}");
            assert_eq!(
                rows[fallback]["error"],
                "Invocation was not delivered; earlier effects are unknown"
            );
        }
        let exit = one("engine.plugin_process_terminated");
        let allowed = one("tool.file_allowed");
        let canonical = one("conversation.fact.recorded");
        let feedback = std::fs::read_to_string(dir.join("file-loss-feedback.json")).unwrap();
        let edited = std::fs::read_to_string(dir.join("edited.txt")).unwrap();
        assert!(!dir.join("original.txt").exists());
        if case == "loss-first" {
            assert!(exit < allowed && allowed < canonical, "{trace}");
            let popup = one("chat.tool.permission_request");
            assert_eq!(
                rows[one("chat.tool.permission_closed")]["id"],
                rows[popup]["id"]
            );
            one("tool-gate.mode_changed");
            assert!(
                positions("basic-tools.file.execute").is_empty()
                    && positions("tool.result").is_empty(),
                "{trace}"
            );
            assert_eq!(edited, "seed");
            assert!(feedback.contains("service unavailable"), "{feedback}");
        } else {
            let dispatch = one("basic-tools.file.execute");
            let receipt = one("tool.result");
            let native = one("basic-tools.write.result");
            assert!(
                native < receipt && receipt < canonical && canonical < complete,
                "{trace}"
            );
            assert_eq!(rows[receipt]["id"], rows[dispatch]["id"]);
            assert_eq!(rows[receipt]["output"], rows[native]["output"]);
            assert!(rows[receipt]["error"].is_null(), "{trace}");
            assert_eq!(
                rows[canonical]["event"]["kind"], "tool_result_recorded",
                "{trace}"
            );
            assert!(
                if case == "verdict-first" {
                    allowed < exit && exit < dispatch
                } else {
                    receipt < exit && exit < canonical
                },
                "{trace}"
            );
            assert_eq!(edited, "seed+edited");
            assert!(feedback.contains("edited.txt"), "{feedback}");
        }
    }
}

#[test]
fn example_cold_import_supplies_context_to_first_fresh_mock_turn() {
    use serde_json::{json, Value};
    use std::{fs, io::Write};

    let dir = isolated_example("example-cold-import-");
    fs::write(
        dir.join("fixture-config")
            .join("mock-provider/acceptance.lua"),
        include_str!("agentic_cli_mock_e2e/startup_import_provider.lua"),
    )
    .unwrap();
    let first = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "seed import witness",
        ],
    );
    let result: Value = serde_json::from_str(&success(&first)).unwrap();
    let id = result["session_id"].as_str().unwrap();
    let path = dir.join("data/nefor/sessions").join(format!("{id}.jsonl"));
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    for (kind, fields) in [
        (
            "sessions.session_start",
            json!({"session_id": id, "resume_id": "old", "from_resume": true}),
        ),
        ("sessions.replay.start", json!({"resume_id": "old"})),
        (
            "sessions.resume_done",
            json!({"session_id": id, "resume_id": "old"}),
        ),
        ("sessions.replay.end", json!({"resume_id": "old"})),
        (
            "sessions.transition_failed",
            json!({"resume_id": "older", "message": "historical failure"}),
        ),
        (
            "chat.input.submit",
            json!({"text": "historical poison", "submission_id": "historical"}),
        ),
        (
            "conversation.provider.invoke.request",
            json!({"request_id": "historical"}),
        ),
        (
            "conversation.provider.invoke",
            json!({"request_id": "historical", "provider": "mock-plugin"}),
        ),
        (
            "tool.invoke",
            json!({"id": "historical", "name": "write_file", "arguments": {"path": "historical-file", "text": "must not run"}}),
        ),
        (
            "tool.permission_response",
            json!({"id": "historical", "decision": "approve"}),
        ),
        ("chat.tool.popup_request", json!({"id": "historical"})),
        (
            "tool-gate.set_mode",
            json!({"mode": "yolo", "request_id": "historical"}),
        ),
        ("sessions.session_end", json!({"session_id": id})),
    ] {
        let mut body = fields;
        body["kind"] = json!(kind);
        body["import_witness"] = json!(true);
        let payload = json!({"type": "event", "from": "fixture", "ts": 1, "body": body});
        writeln!(
            file,
            "{}",
            json!({"origin": "engine", "ts": "2026-04-23T12:34:56.000Z", "payload": payload.to_string()})
        )
        .unwrap();
    }
    drop(file);
    let before = fs::read(&path).unwrap();

    stage_example_cold_import(&dir);

    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            id,
            "--prompt",
            "fresh import witness",
        ],
    );
    assert_eq!(
        success(&resumed).trim(),
        "restored context reached the provider"
    );
    let requests = fs::read_to_string(dir.join("import-provider.jsonl")).unwrap();
    assert_eq!(requests.lines().count(), 1);
    assert!(!requests.contains("historical poison"));
    assert!(!dir.join("historical-file").exists());

    let after = fs::read(&path).unwrap();
    let tail = std::str::from_utf8(after.strip_prefix(before.as_slice()).unwrap()).unwrap();
    let bodies: Vec<_> = tail
        .lines()
        .filter_map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            let env: Value = serde_json::from_str(row["payload"].as_str()?).ok()?;
            Some(env["body"].clone())
        })
        .collect();
    assert!(!bodies
        .iter()
        .any(|b| b["import_witness"] == true || b["mode"] == "yolo"));
    let matching = |kind: &str| {
        let kind = kind.to_owned();
        bodies.iter().filter(move |b| b["kind"] == kind)
    };
    let start = matching("sessions.session_start").next().unwrap();
    let done: Vec<_> = matching("sessions.resume_done").collect();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0]["resume_id"], start["resume_id"]);
    assert_ne!(done[0]["resume_id"], "old");
    let submits: Vec<_> = matching("chat.input.submit").collect();
    assert_eq!(submits.len(), 1);
    assert_eq!(submits[0]["text"], "fresh import witness");
    for kind in [
        "tool.invoke",
        "tool.permission_response",
        "chat.tool.popup_request",
        "conversation.diagnostic",
    ] {
        assert_eq!(matching(kind).count(), 0, "unexpected {kind}");
    }
}

#[test]
fn example_cold_import_rejects_bad_rows_before_activation() {
    use serde_json::{json, Value};
    use std::fs;

    let dir = isolated_example("example-cold-reject-");
    fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        include_str!("agentic_cli_mock_e2e/startup_import_provider.lua"),
    )
    .unwrap();
    stage_example_cold_import(&dir);
    let sessions = dir.join("data/nefor/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let id = "cold-import-rejected";
    let path = sessions.join(format!("{id}.jsonl"));
    let row = |body: Value| {
        json!({"origin": "engine", "ts": "2026-04-23T12:34:56.000Z",
            "payload": json!({"type": "event", "from": "fixture", "ts": 1, "body": body}).to_string()})
    };
    let good = row(json!({"kind": "fixture.valid_prefix"}));
    let mut bad_fact = row(json!({"kind": "conversation.fact.recorded", "event": {
        "kind": "active_selected", "event_id": "saved-bad", "conversation_id": "saved", "sequence": 2
    }}));
    // A JSON null target deserializes to an untargeted engine entry.
    bad_fact["target"] = Value::Null;
    let header = json!({"_session": true, "session_id": id});
    let prefix = format!("{header}\n{good}\n");
    let cases = [
        (
            "structural",
            "{\"payload\":\"missing required fields\"}\n".to_owned(),
            "missing field",
            1,
        ),
        (
            "semantic",
            format!("{bad_fact}\n"),
            "conversation fact rejected at line 3: noncontiguous_sequence",
            1,
        ),
        (
            "unterminated",
            good.to_string(),
            "unterminated session JSONL line 3",
            2,
        ),
    ];
    let mut identities = std::collections::BTreeSet::new();
    for (name, suffix, reason, repeats) in cases {
        let before = format!("{prefix}{suffix}");
        fs::write(&path, &before).unwrap();
        for _ in 0..repeats {
            let trace = dir.join("startup-import-trace.jsonl");
            if trace.exists() {
                fs::remove_file(&trace).unwrap();
            }
            let rejected = run(
                &dir,
                &[
                    "--frontend",
                    "cli",
                    "--format",
                    "json",
                    "--resume",
                    id,
                    "--prompt",
                    "must not dispatch this prompt",
                ],
            );
            let stderr = String::from_utf8_lossy(&rejected.stderr);
            let stdout = String::from_utf8_lossy(&rejected.stdout);
            assert_eq!(rejected.status.code(), Some(1), "{name}: {stderr} {stdout}");
            let outcome: Value = serde_json::from_str(&stdout)
                .unwrap_or_else(|e| panic!("{name}: {e}: {stderr} {stdout}"));
            assert_eq!(outcome["status"], "error");
            assert_eq!(outcome["error"]["code"], "session_failure");
            assert!(outcome["session_id"].is_null());
            let observed: Vec<Value> = fs::read_to_string(trace)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(observed.len(), 3, "{name}: {observed:?}");
            let [opening, failure, late] = observed.as_slice() else {
                unreachable!()
            };
            assert_eq!(opening["kind"], "opening");
            assert_eq!(failure["kind"], "sessions.transition_failed");
            assert_eq!(failure["session_id"], id);
            assert_eq!(failure["operation"], "resume");
            assert_eq!(failure["request_id"], outcome["request_id"]);
            assert_eq!(failure["request_id"], opening["request_id"]);
            assert_eq!(failure["resume_id"], opening["resume_id"]);
            for key in ["request_id", "resume_id"] {
                let value = failure[key].as_str().filter(|s| !s.is_empty()).unwrap();
                assert!(
                    identities.insert(value.to_owned()),
                    "duplicate {key}: {value}"
                );
            }
            let message = failure["message"].as_str().unwrap();
            assert!(message.contains(reason), "{name}: {message}");
            assert_eq!(outcome["error"]["message"], message);
            assert_eq!(late["kind"], "late fold saw opening failure");
            assert_eq!(late["resume_id"], opening["resume_id"]);
            assert_eq!(fs::read(&path).unwrap(), before.as_bytes(), "{name}");
            assert!(!dir.join("import-provider.jsonl").exists(), "{name}");
        }
    }
}

#[test]
fn example_file_image_is_recorded_once_and_restored_without_effects() {
    assert_example_file_image(true, "baseline");
}

#[test]
fn example_shadow_provider_replays_real_image_history_at_native_lowering() {
    assert_example_file_image(true, "shadow");
}

#[test]
fn example_owned_provider_replays_real_image_history_without_a_shared_reader() {
    assert_example_file_image(true, "owned");
}

#[test]
fn ordinary_gate_file_image_is_recorded_once_and_restored_without_effects() {
    assert_example_file_image(false, "baseline");
}

fn use_ordinary_file_gate(dir: &Path) {
    let init = dir.join("fixture-config/init.lua");
    let source = std::fs::read_to_string(&init).unwrap();
    stage_write_policy_fixture(dir, "ordinary-image");
    for marker in [
        "  ordered_file_approval = true,\n",
        "tool_gate_argv[#tool_gate_argv + 1] = \"--file-tool-source\"\n",
        "tool_gate_argv[#tool_gate_argv + 1] = file_backend\n",
        "  \"--file-tool-source\", file_backend,\n",
    ] {
        assert_eq!(source.matches(marker).count(), 1, "{marker}");
    }
    let source = source
        .replace("  ordered_file_approval = true,\n", "")
        .replace(
            "tool_gate_argv[#tool_gate_argv + 1] = \"--file-tool-source\"\n",
            "",
        )
        .replace("tool_gate_argv[#tool_gate_argv + 1] = file_backend\n", "")
        .replace("  \"--file-tool-source\", file_backend,\n", "");
    std::fs::write(init, source).unwrap();
}

// Opt the disposable headless example agent into the shipped cold-seed entry point,
// without installing a connector or moving the real CLI readiness ordering.
fn stage_provider_history_cold_import(dir: &Path, owned: bool) {
    let init = dir.join("fixture-config/init.lua");
    let mut source = std::fs::read_to_string(&init).unwrap();
    for (from, to, count) in [
        (
            "read_imported = private_channel ~= nil,",
            "read_imported = true,",
            2,
        ),
        if owned {
            (
                "import_opening = private_channel and resume_id,",
                "import_opening = resume_id,",
                3,
            )
        } else {
            (
                "EXAMPLE_ROOT, private_channel and resume_id, resume_id ~= nil)",
                "EXAMPLE_ROOT, resume_id, resume_id ~= nil)",
                1,
            )
        },
        (
            "local import_before_declarations = private_channel and startup.session_id ~= nil",
            "local import_before_declarations = startup.session_id ~= nil",
            1,
        ),
        (
            "return sessions.init(startup.session_id, startup_request_id, resume_id)",
            "return sessions.init_import(startup.session_id, startup_request_id, resume_id, conversation_manager.validate_import)",
            1,
        ),
    ] {
        assert_eq!(source.matches(from).count(), count, "{from}");
        source = source.replace(from, to);
    }
    std::fs::write(init, source).unwrap();
}

// Stage only the disposable example config. Once owned history ships, the
// physical witness uses it as-is and only the shadow rebuilds the shared oracle.
fn stage_example_provider_history_mode(dir: &Path, owned: bool) {
    let init = dir.join("fixture-config/init.lua");
    let mut source = std::fs::read_to_string(&init).unwrap();
    let reader = "local conversation_reader = conversation_service:reader()";
    let service =
        "local conversation_service = require(\"libs.conversation-manager.service\").new()";
    let shared = "conversations = conversation_reader,";
    let private = "own_history = true, import_opening = private_channel and resume_id,";
    let actual_owned = source.matches(private).count() == 3;
    assert_eq!(
        source.matches(shared).count(),
        if actual_owned { 0 } else { 3 }
    );
    assert_eq!(source.matches(reader).count(), usize::from(!actual_owned));
    assert_eq!(
        source.matches(private).count(),
        if actual_owned { 3 } else { 0 }
    );
    if actual_owned == owned {
        return;
    }
    if owned {
        source = source
            .replace(&format!("{reader}\n"), "")
            .replace(shared, private);
    } else {
        assert_eq!(source.matches(service).count(), 1);
        source = source
            .replace(service, &format!("{service}\n{reader}"))
            .replace(private, shared);
    }
    std::fs::write(init, source).unwrap();
}

fn assert_example_file_image(direct: bool, history_mode: &str) {
    let shadow = history_mode == "shadow";
    let owned = history_mode == "owned";
    use serde_json::Value;
    use std::fs;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a+X8AAAAASUVORK5CYII=";
    let dir = isolated_example("img-");
    let trace = dir.join("fixture-config/provider-shadow-wire.jsonl");
    if shadow || owned {
        stage_example_provider_history_mode(&dir, owned);
    }
    if shadow {
        let config = dir.join("fixture-config");
        fs::write(
            config.join("provider-stock-shadow.lua"),
            include_str!("provider_history_witness/stock-shadow.lua"),
        )
        .unwrap();
        let init = config.join("init.lua");
        let source = fs::read_to_string(&init).unwrap();
        let marker = "local provider = require(\"libs.compositors.provider\")";
        assert_eq!(source.matches(marker).count(), 1);
        fs::write(init, source.replace(marker, r#"local provider = dofile(EXAMPLE_ROOT .. "/provider-stock-shadow.lua")(
          require("libs.compositors.provider"), EXAMPLE_ROOT, private_channel and resume_id, resume_id ~= nil)"#)).unwrap();
    }
    let assert_shadow = |count: usize, expected: &str| {
        if !shadow {
            return;
        }
        let rows: Vec<Value> = fs::read_to_string(&trace)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), count, "{rows:?}");
        assert_eq!(rows.last().unwrap()["phase"], expected, "{rows:?}");
        for row in rows {
            assert_eq!(row["matches"], true, "native lowering differs: {row}");
            assert_eq!(
                row["local_watermark"], row["stock_watermark"],
                "ordered fold differs: {row}"
            );
        }
    };
    if !direct {
        use_ordinary_file_gate(&dir);
    }
    fs::write(dir.join("witness.png"), b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0b\x49\x44\x41\x54\x78\xda\x63\xfc\xff\x1f\x00\x03\x03\x02\x00\xef\x9a\xf9\x7f\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82").unwrap();
    fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        include_str!("agentic_cli_mock_e2e/image_occurrence_provider.lua"),
    )
    .unwrap();
    let first = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "open image witness",
        ],
    );
    let result: Value = serde_json::from_str(&success(&first)).unwrap();
    assert_eq!(result["status"], "success", "{result}");
    assert_shadow(2, "fresh");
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
    if shadow || owned {
        assert_transit_delta(&before, "open image witness", 2);
    }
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
    let completed = bodies(&before)
        .into_iter()
        .find(|b| {
            b["event"]["kind"] == "tool_call_completed"
                && b["event"]["exchange_id"] == accepted["event"]["exchange_id"]
        })
        .unwrap();
    let provider_call = completed["event"]["call"]["tool_call_id"].as_str().unwrap();
    assert_eq!(
        accepted["image_acceptance"]["source"]["tool_call_id"],
        provider_call
    );
    fs::remove_file(dir.join("witness.png")).unwrap();
    let resume_args = [
        "--frontend",
        "cli",
        "--resume",
        id,
        "--prompt",
        "fresh image witness",
    ];
    let assert_resume = |phase: &str, seed: &str| {
        let resumed = run(&dir, &resume_args);
        assert_eq!(success(&resumed).trim(), "resumed image", "{phase}");
        let after = fs::read_to_string(&path).unwrap();
        let tail = after
            .strip_prefix(seed)
            .expect("import preserved the original prefix");
        assert_eq!(after.matches(PNG).count(), 1, "{phase}");
        if shadow || owned {
            assert_transit_delta(tail, "fresh image witness", 1);
        }
        // The journal keeps the boot prefix, which holds executor instruction
        // discovery's git_worktree_root lookups; those are not effects.
        assert!(
            !bodies(tail).iter().any(|b| matches!(
                b["kind"].as_str(),
                Some("tool.invoke" | "action.request" | "conversation.diagnostic")
            ) && b["operation"] != "git_worktree_root"),
            "{phase}"
        );
    };
    assert_resume("legacy chunk replay", &before);
    assert_shadow(3, "framed");
    fs::write(&path, &before).unwrap();
    if shadow || owned {
        stage_provider_history_cold_import(&dir, owned);
    } else {
        stage_example_cold_import(&dir);
    }
    let cold_seed = if shadow || owned {
        // This was an accepted text fact before the sender became mandatory
        // for live canon. Delete only the sender, not its auth-free text.
        let mut changed = 0;
        let mut legacy = String::new();
        for line in before.lines() {
            let mut row: Value = serde_json::from_str(line).unwrap();
            let change = row["payload"].as_str().and_then(|payload| {
                let mut env: Value = serde_json::from_str(payload).ok()?;
                let body = &env["body"];
                if body["kind"] != "conversation.fact.recorded"
                    || body["event"]["kind"] != "content_chunk_appended"
                    || body["event"]["chunk"]["data"] != "open image witness"
                {
                    return None;
                }
                assert!(body.get("image_acceptance").is_none());
                assert_eq!(
                    env.as_object_mut().unwrap().remove("from"),
                    Some("conversation-manager".into())
                );
                Some(env.to_string())
            });
            if let Some(payload) = change {
                changed += 1;
                row["payload"] = Value::String(payload);
                legacy.push_str(&row.to_string());
            } else {
                legacy.push_str(line);
            }
            legacy.push('\n');
        }
        assert_eq!(changed, 1);
        fs::write(&path, &legacy).unwrap();
        legacy
    } else {
        before.clone()
    };
    assert_resume("cold import", &cold_seed);
    assert_shadow(4, "cold");
    if shadow || owned {
        let observed: Vec<Value> = fs::read_to_string(dir.join("image-provider.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            observed
                .iter()
                .map(|o| o["phase"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["initial", "live", "resume", "resume"],
            "one physical request per invocation"
        );
        for row in &observed[1..] {
            let messages = row["messages"].as_array().unwrap();
            let tool: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
            assert_eq!(tool.len(), 1);
            assert_eq!(tool[0]["content"]["data"], PNG);
            let user: Vec<_> = messages
                .iter()
                .filter(|m| m["role"] == "user")
                .map(|m| m["content"].as_str().unwrap())
                .collect();
            let expected = if row["phase"] == "resume" {
                vec!["open image witness", "fresh image witness"]
            } else {
                vec!["open image witness"]
            };
            assert_eq!(
                user, expected,
                "native lowering includes prior canonical text"
            );
        }
        return;
    }

    // A pre-reference session only needs the original accepted event with inline bytes.
    let source_row = before.lines().find(|line| line.contains(PNG)).unwrap();
    let inline = before
        .lines()
        .filter(|line| *line != source_row)
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            if let Some(payload) = row["payload"].as_str() {
                if let Ok(mut env) = serde_json::from_str::<Value>(payload) {
                    if env["body"] == accepted {
                        env["body"]
                            .as_object_mut()
                            .unwrap()
                            .remove("image_acceptance");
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
    let resumed = run(&dir, &resume_args);
    assert_eq!(success(&resumed).trim(), "resumed image");
    let after_inline = fs::read_to_string(&path).unwrap();
    assert!(after_inline.starts_with(&inline));
    assert_eq!(after_inline.matches(PNG).count(), 1);

    let token = source["image_occurrence"].as_str().unwrap();
    let decode = |line: &str| -> Option<(Value, Value)> {
        let row: Value = serde_json::from_str(line).ok()?;
        let env = serde_json::from_str(row["payload"].as_str()?).ok()?;
        Some((row, env))
    };
    let encode = |mut row: Value, env: &Value| {
        row["payload"] = Value::String(env.to_string());
        format!("{row}\n")
    };
    let accepted_line = before
        .lines()
        .find(|line| decode(line).is_some_and(|(_, env)| env["body"] == accepted))
        .unwrap();
    let (accepted_row, accepted_env) = decode(accepted_line).unwrap();
    let rewrite_acceptance = |env: &Value| {
        before.replace(
            &format!("{accepted_line}\n"),
            &encode(accepted_row.clone(), env),
        )
    };
    let mut unmarked = accepted_env.clone();
    unmarked["body"]
        .as_object_mut()
        .unwrap()
        .remove("image_acceptance");
    unmarked["body"]["event"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("occurrence");
    let mut half_shaped = accepted_env.clone();
    half_shaped["body"]["event"]["result"]["occurrence"] = serde_json::json!({"token":token});
    let mut wrong_caller = accepted_env.clone();
    wrong_caller["body"]["image_acceptance"]["source"]["caller"] = "other-caller".into();
    let mut wrong_sequence = accepted_env.clone();
    wrong_sequence["body"]["event"]["sequence"] =
        (accepted["event"]["sequence"].as_u64().unwrap() + 1).into();

    // Reconstruct a second independently settled read with the same filename and MIME.
    // Change the accepted token *and* matching source receipt, leaving the actual append intact.
    let mut second = String::new();
    let binding = &accepted["image_acceptance"]["source"];
    for (row, mut env) in before.lines().filter_map(decode) {
        let body = &mut env["body"];
        let id = body["id"].as_str().unwrap_or_default();
        if body["kind"]
            == (if direct {
                "basic-tools.file.execute"
            } else {
                "basic-tools.tool.invoke"
            })
            && id == binding["source_call"]
        {
            body["id"] = "gate-second".into();
            if !direct {
                body["caller_id"] = "correlation-second".into();
            }
            body["invocation"]["capability_id"] = (if direct {
                "gate-second"
            } else {
                "correlation-second"
            })
            .into();
            assert_eq!(body["invocation"]["tool_call_id"], provider_call);
            body["invocation"]["tool_call_id"] = "provider-second".into();
        } else if body["kind"] == "action.request" && id == binding["id"] {
            body["id"] = "action-second".into();
            body["tool_source"]["id"] = "gate-second".into();
        } else if body["kind"] == "action.result" && body["image_occurrence"] == token {
            body["id"] = "action-second".into();
            body["image_occurrence"] = "token-second".into();
            body["output"]["data"] = "Yg==".into();
        } else if body["kind"] == "tool.result" && body["output"]["occurrence"] == token {
            body["id"] = if id == binding["source_call"] {
                "gate-second"
            } else {
                "correlation-second"
            }
            .into();
            body["output"]["occurrence"] = "token-second".into();
        } else {
            continue;
        }
        second.push_str(&encode(row, &env));
    }
    assert_eq!(second.lines().count(), if direct { 4 } else { 5 });
    let mut redirected = accepted_env.clone();
    redirected["body"]["event"]["result"]["occurrence"] = "token-second".into();
    redirected["body"]["image_acceptance"]["append"]["id"] = "token-second".into();
    let redirected_source = &mut redirected["body"]["image_acceptance"]["source"];
    redirected_source["token"] = "token-second".into();
    redirected_source["id"] = "action-second".into();
    redirected_source["source_call"] = "gate-second".into();
    redirected_source["correlation"] = (if direct {
        "gate-second"
    } else {
        "correlation-second"
    })
    .into();
    redirected_source["tool_call_id"] = "provider-second".into();
    let append_line = before
        .lines()
        .find(|line| {
            decode(line).is_some_and(|(_, env)| {
                env["body"]["kind"] == "conversation.fact.append"
                    && env["body"]["fact"]["event_id"] == accepted["event"]["event_id"]
            })
        })
        .unwrap();
    let redirected_log =
        rewrite_acceptance(&redirected).replace(append_line, &format!("{second}{append_line}"));
    let (row, mut wrong_append) = decode(append_line).unwrap();
    wrong_append["body"]["fact"]["result"] = redirected["body"]["event"]["result"].clone();
    let wrong_initial = rewrite_acceptance(&redirected).replace(
        &format!("{append_line}\n"),
        &format!("{second}{}", encode(row, &wrong_append)),
    );

    // A prior same-address direct append was rejected. Its receipt cannot be used later.
    let (append_row, mut append_env) = decode(append_line).unwrap();
    append_env["body"]["image_append_id"] = "accepted-direct".into();
    append_env["body"]["fact"]["result"] = source["output"].clone();
    let mut rejected_append = append_env.clone();
    rejected_append["body"]["image_append_id"] = "rejected-direct".into();
    rejected_append["body"]["fact"]["sequence"] = 1.into();
    rejected_append["body"]["fact"]["result"]["data"] = "Yg==".into();
    let mut rejection = accepted_env.clone();
    rejection["body"] = serde_json::json!({
        "kind":"conversation.fact.rejected", "code":"sequence_manager_owned",
        "event_id":accepted["event"]["event_id"], "conversation_id":accepted["event"]["conversation_id"],
        "image_acceptance":{"append":{"from":append_env["from"],"id":"rejected-direct"}},
    });
    let mut redirect_direct = accepted_env.clone();
    redirect_direct["body"]["image_acceptance"] = rejection["body"]["image_acceptance"].clone();
    redirect_direct["body"]["event"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("occurrence");
    let direct = rewrite_acceptance(&redirect_direct).replace(
        &format!("{append_line}\n"),
        &format!(
            "{}{}{}",
            encode(append_row.clone(), &rejected_append),
            encode(accepted_row.clone(), &rejection),
            encode(append_row, &append_env)
        ),
    );
    let forward = before
        .replace(&format!("{source_row}\n"), "")
        .replace(accepted_line, &format!("{accepted_line}\n{source_row}"));
    for (invalid, diagnostic) in [
        (
            before.replace(&format!("{source_row}\n"), ""),
            "missing_image_occurrence",
        ),
        (
            before.replace(source_row, &format!("{source_row}\n{source_row}")),
            "ambiguous_image_occurrence",
        ),
        (forward, "missing_image_occurrence"),
        (rewrite_acceptance(&unmarked), "invalid_image_occurrence"),
        (
            rewrite_acceptance(&half_shaped),
            "image_occurrence_mismatch",
        ),
        (
            rewrite_acceptance(&wrong_caller),
            "image_occurrence_mismatch",
        ),
        (
            rewrite_acceptance(&wrong_sequence),
            "noncontiguous_sequence",
        ),
        (redirected_log, "image_occurrence_mismatch"),
        (wrong_initial, "image_exchange_mismatch"),
        (direct, "image_occurrence_mismatch"),
    ] {
        fs::write(&path, &invalid).unwrap();
        let rejected = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--format",
                "json",
                "--resume",
                id,
                "--prompt",
                "fresh image witness",
            ],
        );
        assert_eq!(rejected.status.code(), Some(1));
        let outcome: Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert_eq!(outcome["error"]["code"], "session_failure");
        assert!(
            outcome["error"]["message"]
                .as_str()
                .unwrap()
                .contains(diagnostic),
            "{outcome}"
        );
        assert!(outcome["session_id"].is_null());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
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
        ["initial", "live", "resume", "resume", "resume"]
    );
    for observation in &observations[1..] {
        let messages = observation["messages"].as_array().unwrap();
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

fn stage_image_terminal() -> PathBuf {
    use serde_json::json;
    use std::fs;
    let dir = isolated_example("img-terminal-");
    let png = IMAGE_WITNESS_BYTES;
    fs::write(dir.join("witness.png"), png).unwrap();
    fs::create_dir(dir.join("other")).unwrap();
    fs::write(dir.join("other/witness.png"), [png, b"second"].concat()).unwrap();
    for (name, image) in [
        ("first.json", "witness.png"),
        ("second.json", "other/witness.png"),
    ] {
        fs::write(
            dir.join("fixture-config/mag/lib").join(name),
            json!({"path": dir.join(image)}).to_string(),
        )
        .unwrap();
    }
    fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        r#"
local mock = require("libs.mock-provider")
mock.serve { respond = function(request)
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
    )
    .unwrap();
    dir
}

#[test]
fn standalone_image_terminal_resolves_exact_png_from_bus() {
    assert_standalone_image_terminal(true);
}

#[test]
fn ordinary_gate_standalone_image_terminal_resolves_exact_png_from_bus() {
    assert_standalone_image_terminal(false);
}

fn assert_standalone_image_terminal(direct: bool) {
    use mlua::LuaSerdeExt;
    use serde_json::{json, Value};
    use std::fs;

    let dir = stage_image_terminal();
    if !direct {
        use_ordinary_file_gate(&dir);
    }
    let output = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "run standalone image",
        ],
    );
    let result: Value = serde_json::from_str(&success(&output)).unwrap();
    let mut logs = fs::read_dir(dir.join("data/nefor/sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
    let path = logs.next().unwrap();
    let log = fs::read_to_string(&path).unwrap();
    assert!(logs.next().is_none());
    let mut rows: Vec<Value> = log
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
    let refs = raw["image_references"].as_array().unwrap();
    assert_eq!(refs.len(), 2);
    let mut sources = Vec::new();
    for (offset, r) in refs.iter().enumerate() {
        let slot = &raw["result"]["value"]["results"][offset];
        assert_eq!(r["path"], json!(["value", "results", offset + 1, "output"]));
        assert_eq!(r["tool_call_id"], slot["id"]);
        assert_eq!(r["occurrence"], slot["output"]["occurrence"]);
        assert!(slot["output"].get("data").is_none());
        let index = rows
            .iter()
            .position(|row| {
                let b = &env(row)["body"];
                b["kind"] == "action.result" && b["image_occurrence"] == r["occurrence"]
            })
            .unwrap();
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

    let lua = mlua::Lua::new();
    let runtime = lua.create_table().unwrap();
    nefor_lua_executor::lua::bindings::install_json(&lua, &runtime).unwrap();
    lua.globals().set("nefor", runtime).unwrap();
    let read: mlua::Function = lua.load(format!(
        "package.path = {path:?} .. ';' .. package.path; return require('libs.mag-run-result').read",
        path = root().join("lua/?.lua").to_str().unwrap(),
    )).eval().unwrap();
    let decode = |rows: &[Value], index| -> (Value, Option<String>) {
        let (body, err): (mlua::Value, Option<String>) =
            read.call((lua.to_value(rows).unwrap(), index + 1)).unwrap();
        (lua.from_value(body).unwrap(), err)
    };
    // The source file and the graph artifact are not needed by the reader.
    fs::remove_file(dir.join("witness.png")).unwrap();
    if let Some(path) = raw["output_path"].as_str() {
        fs::remove_file(path).unwrap();
    }
    let (decoded, problem) = decode(&rows, terminal);
    assert_eq!(problem, None);
    let mut expected = raw.clone();
    expected.as_object_mut().unwrap().remove("image_references");
    for (offset, source) in sources.iter().enumerate() {
        expected["result"]["value"]["results"][offset]["output"] =
            env(&rows[*source])["body"]["output"].clone();
    }
    assert_eq!(decoded, expected);

    // A real second engine opens the same session and starts the same local
    // counters. Reuse the two names but not their bytes.
    let session_id = path.file_stem().unwrap().to_str().unwrap();
    let new_files = ["witness.png", "other/witness.png"];
    for (name, suffix) in new_files.iter().zip([b"third", b"four!"]) {
        fs::write(dir.join(name), [IMAGE_WITNESS_BYTES, suffix].concat()).unwrap();
    }
    stage_example_cold_import(&dir);
    let init = dir.join("fixture-config/init.lua");
    let source = fs::read_to_string(&init).unwrap();
    fs::write(
        &init,
        format!(
            "{source}\n{}",
            include_str!("agentic_cli_mock_e2e/image_cold_prefix.lua")
        ),
    )
    .unwrap();

    let resumed = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            session_id,
            "--prompt",
            "run fresh standalone image",
        ],
    );
    assert_eq!(success(&resumed).trim(), "standalone image finished");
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
    let fresh_refs = fresh["image_references"].as_array().unwrap();
    assert_eq!(fresh_refs.len(), refs.len());
    let requests: Vec<_> = all[rows.len()..]
        .iter()
        .map(env)
        .filter(|e| e["body"]["kind"] == "action.request" && e["body"]["operation"] == "read_image")
        .collect();
    assert_eq!(requests.len(), 2, "only the new tool calls may execute");
    let read_action: mlua::Function = lua
        .load("return require('libs.action-image').read")
        .eval()
        .unwrap();
    let mut fresh_expected = fresh.clone();
    fresh_expected
        .as_object_mut()
        .unwrap()
        .remove("image_references");
    let mut actions = Vec::new();
    let mut repeated_action = None;
    for (offset, (old, new)) in refs.iter().zip(fresh_refs).enumerate() {
        assert_eq!(old["capability_id"], new["capability_id"]);
        assert_ne!(old["occurrence"], new["occurrence"]);
        let old_source = env(&all[sources[offset]])["body"].clone();
        let new_source = all[rows.len()..new_terminal]
            .iter()
            .map(env)
            .find(|e| {
                e["body"]["kind"] == "action.result"
                    && e["body"]["image_occurrence"] == new["occurrence"]
            })
            .unwrap()["body"]
            .clone();
        assert_eq!(old_source["caller"], new_source["caller"]);
        // The two image reads are concurrent; unrelated work may consume
        // a counter value between them, so require a collision, not that
        // both sets of IDs repeat in lockstep.
        if old_source["id"] == new_source["id"] {
            repeated_action = Some((offset, new_source["id"].clone()));
        }
        let gate_id = |slice: &[Value], reference: &Value| {
            slice
                .iter()
                .map(env)
                .find(|e| {
                    if direct {
                        e["body"]["kind"] == "basic-tools.file.execute"
                            && e["body"]["id"] == reference["capability_id"]
                    } else {
                        e["body"]["kind"] == "basic-tools.tool.invoke"
                            && e["body"]["caller_id"] == reference["capability_id"]
                    }
                })
                .unwrap()["body"]["id"]
                .clone()
        };
        assert_eq!(gate_id(&rows, old), gate_id(&all[rows.len()..], new));
        let old_bytes = old_source["output"]["data"].as_str().unwrap();
        let new_bytes = new_source["output"]["data"].as_str().unwrap();
        assert_ne!(old_bytes, new_bytes);
        assert_eq!(tail.matches(old_bytes).count(), 0);
        assert_eq!(after.matches(new_bytes).count(), 1);
        for (t, source) in [(&raw, old_source), (&fresh, new_source.clone())] {
            let reference = &t["result"]["value"]["results"][offset]["output"];
            assert!(reference.get("data").is_none());
            actions.push((reference, source["output"].clone()));
        }
        fresh_expected["result"]["value"]["results"][offset]["output"] =
            new_source["output"].clone();
    }
    for name in new_files {
        fs::remove_file(dir.join(name)).unwrap();
    }
    if let Some(path) = fresh["output_path"].as_str() {
        fs::remove_file(path).unwrap();
    }
    assert_eq!(
        decode(&all, terminal),
        (expected.clone(), None),
        "old MAG result"
    );
    let fresh_decoded = decode(&all, new_terminal);
    let decode_action = |rows: &[Value], reference: &Value| -> (Value, Option<String>) {
        let (output, err): (mlua::Value, Option<String>) = read_action
            .call((
                lua.to_value(rows).unwrap(),
                rows.len() + 1,
                lua.to_value(reference).unwrap(),
            ))
            .unwrap();
        (lua.from_value(output).unwrap(), err)
    };
    let action_results: Vec<_> = actions
        .iter()
        .map(|(reference, expected)| (decode_action(&all, reference), (expected.clone(), None)))
        .collect();
    assert!(
        fresh_decoded == (fresh_expected.clone(), None)
            && action_results
                .iter()
                .all(|(actual, expected)| actual == expected),
        "fresh MAG error: {:?}; action errors: {:?}",
        fresh_decoded.1,
        action_results
            .iter()
            .map(|(actual, _)| &actual.1)
            .collect::<Vec<_>>()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), after);

    let cold_bus: Vec<Value> = fs::read_to_string(dir.join("image-cold-prefix.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let cold_terminal = |body: &Value| {
        cold_bus
            .iter()
            .position(|row| env(row)["body"] == *body)
            .unwrap()
    };
    let old_index = cold_terminal(&raw);
    let new_index = cold_terminal(&fresh);
    assert_eq!(cold_bus[old_index]["historical"], true);
    assert!(cold_bus[new_index].get("historical").is_none());
    assert_eq!(decode(&cold_bus, old_index), (expected.clone(), None));
    assert_eq!(decode(&cold_bus, new_index), (fresh_expected, None));
    for (reference, expected) in &actions {
        assert_eq!(
            decode_action(&cold_bus, reference),
            (expected.clone(), None)
        );
    }

    // A prior opening has the exact same local request ID. It cannot fill
    // a hole in the fresh chain, nor excuse a duplicate in that chain.
    let (repeated_offset, repeated_id) = repeated_action.expect("a real local action ID repeated");
    let request = (rows.len()..new_terminal)
        .find(|&index| {
            let e = env(&all[index]);
            requests.contains(&e) && e["body"]["id"] == repeated_id
        })
        .unwrap();
    let mut missing_request = all.clone();
    missing_request.remove(request);
    let mut duplicate_request = all.clone();
    duplicate_request.insert(request, all[request].clone());
    for (bad, terminal) in [
        (&missing_request, new_terminal - 1),
        (&duplicate_request, new_terminal + 1),
    ] {
        assert!(decode(bad, terminal).1.is_some());
        assert!(decode_action(bad, actions[2 * repeated_offset + 1].0)
            .1
            .is_some());
    }

    let route = (rows.len()..new_terminal)
        .find(|&index| {
            let e = env(&all[index]);
            if direct {
                e["body"]["kind"] == "basic-tools.file.execute"
                    && e["body"]["id"] == fresh_refs[0]["capability_id"]
            } else {
                e["body"]["kind"] == "basic-tools.tool.invoke"
                    && e["body"]["caller_id"] == fresh_refs[0]["capability_id"]
            }
        })
        .unwrap();
    let mut wrong_call = all.clone();
    let mut envelope = env(&all[route]);
    envelope["body"]["invocation"]["tool_call_id"] = fresh_refs[1]["tool_call_id"].clone();
    wrong_call[route]["payload"] = envelope.to_string().into();
    assert!(decode(&wrong_call, new_terminal)
        .1
        .unwrap()
        .contains("terminal invocation"));

    let missing = sources[0];
    for forward in [false, true] {
        let mut bad = rows.clone();
        let row = bad.remove(missing);
        if forward {
            bad.push(row);
        } // forward-only source
        assert!(decode(&bad, terminal - 1).1.is_some());
    }
    let mut duplicate = rows.clone();
    duplicate.insert(terminal, rows[missing].clone());
    assert!(decode(&duplicate, terminal + 1).1.is_some());
    let replace_terminal = |rows: &mut [Value], body| {
        let mut e = env(&rows[terminal]);
        e["body"] = body;
        rows[terminal]["payload"] = e.to_string().into();
    };
    let mut mismatched = raw.clone();
    mismatched["image_references"][0]["occurrence"] = refs[1]["occurrence"].clone();
    mismatched["result"]["value"]["results"][0]["output"] =
        raw["result"]["value"]["results"][1]["output"].clone();
    replace_terminal(&mut rows, mismatched);
    assert!(decode(&rows, terminal).1.unwrap().contains(if direct {
        "direct result"
    } else {
        "terminal invocation"
    }));
    let mut missing_manifest = raw.clone();
    missing_manifest
        .as_object_mut()
        .unwrap()
        .remove("image_references");
    replace_terminal(&mut rows, missing_manifest);
    assert!(decode(&rows, terminal)
        .1
        .unwrap()
        .contains("missing terminal image"));
    let mut duplicate_path = raw.clone();
    duplicate_path["image_references"]
        .as_array_mut()
        .unwrap()
        .push(refs[0].clone());
    replace_terminal(&mut rows, duplicate_path);
    assert!(decode(&rows, terminal).1.is_some());
    replace_terminal(&mut rows, expected.clone());
    assert_eq!(decode(&rows, terminal), (expected, None)); // legacy inline
}

fn stage_linked_image() -> PathBuf {
    use serde_json::json;
    use std::fs;

    let dir = isolated_example("img-linked-");
    let input = dir.join("witness.png");
    fs::write(&input, IMAGE_WITNESS_BYTES).unwrap();
    fs::write(
        dir.join("fixture-config/mag/lib/linked.json"),
        json!({"path": input}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        include_str!("agentic_cli_mock_e2e/linked_image_provider.lua"),
    )
    .unwrap();
    dir
}

fn install_linked_image_barrier(dir: &Path) {
    add_fixture_layer(
        dir,
        "linked-image-barrier",
        include_str!("agentic_cli_mock_e2e/linked_image_barrier.lua"),
    );
}

#[test]
fn standalone_image_occurrence_survives_cold_reopen() {
    use serde_json::Value;
    use std::fs;

    let dir = stage_linked_image();
    let input = dir.join("witness.png");
    let init = dir.join("fixture-config/init.lua");
    let original = fs::read_to_string(&init).unwrap();
    install_linked_image_barrier(&dir);
    let live = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "run linked image",
        ],
    );
    let result: Value = serde_json::from_str(&success(&live)).unwrap();
    assert_eq!(result["answer"], "linked image finished");
    let id = result["session_id"].as_str().unwrap();
    let transcript = dir.join("data/nefor/sessions").join(format!("{id}.jsonl"));
    let before_cold = fs::read_to_string(&transcript).unwrap();
    // A cold reader must use the settled occurrence, not the current path.
    let replacement: &[u8] = b"replacement, not the settled PNG";
    assert_eq!(fs::read(&input).unwrap(), IMAGE_WITNESS_BYTES);
    fs::write(&input, replacement).unwrap();

    fs::write(&init, original).unwrap();
    stage_example_cold_import(&dir);
    install_linked_image_barrier(&dir);
    let cold = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--resume",
            id,
            "--prompt",
            "fresh after linked image import",
        ],
    );
    assert_eq!(success(&cold).trim(), "fresh import turn finished");
    assert_eq!(fs::read(&input).unwrap(), replacement);
    assert_linked_image_readback(&dir, id, &before_cold, &transcript);
}

#[test]
fn saved_image_producers_stay_distinct_on_third_engine_bus() {
    use serde_json::{json, Value};
    use std::fs;

    const SECOND_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0bIDAT\x78\x9c\x63\x60\xf8\x0f\x00\x01\x02\x01\x00\x42\xbe\xbc\x68\x00\x00\x00\x00IEND\xae\x42\x60\x82";
    const SECOND_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGNg+A8AAQIBAEK+vGgAAAAASUVORK5CYII=";
    const FRESH: &str = "fresh after linked image import";

    let dir = stage_linked_image();
    let input = dir.join("witness.png");
    let first = run(
        &dir,
        &[
            "--frontend",
            "cli",
            "--format",
            "json",
            "--prompt",
            "run linked image",
        ],
    );
    let first: Value = serde_json::from_str(&success(&first)).unwrap();
    assert_eq!(first["answer"], "linked image finished");
    let id = first["session_id"].as_str().unwrap();
    let transcript = dir.join("data/nefor/sessions").join(format!("{id}.jsonl"));
    let saved_a = fs::read_to_string(&transcript).unwrap();

    // B appends its own original rows; neither producer's rows are manufactured
    // or rewritten for C. The same configured route reads a different PNG.
    fs::write(&input, SECOND_BYTES).unwrap();
    stage_example_cold_import(&dir);
    let reopen = |prompt| {
        run(
            &dir,
            &["--frontend", "cli", "--resume", id, "--prompt", prompt],
        )
    };
    assert_eq!(
        success(&reopen("run linked image again")).trim(),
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
    let mut expected = Vec::new();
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
        assert_eq!(
            request["tool_source"],
            json!({"name":"basic-tools", "id":execute["id"]})
        );
        assert_eq!(request["image_reference"], true);
        identities.push((
            source["id"].clone(),
            source["caller"].clone(),
            source["image_occurrence"].clone(),
        ));

        let media =
            json!({"type":"media", "filename":"witness.png", "media_type":"image/png", "data":png});
        assert_eq!(source["output"], media);
        let mut terminal = one(segment, "mag", "mag.run_result", &|e| {
            e.get("image_references").is_some()
        });
        assert_eq!(terminal["status"], "completed");
        let reference = json!({"type":"media", "filename":"witness.png", "media_type":"image/png", "occurrence":source["image_occurrence"]});
        let slot = json!({"id":"linked-image-call", "name":"read_image", "output":reference});
        assert_eq!(terminal["result"]["value"]["results"], json!([slot]));
        let refs = terminal
            .as_object_mut()
            .unwrap()
            .remove("image_references")
            .unwrap();
        assert_eq!(refs.as_array().unwrap().len(), 1);
        assert_eq!(refs[0]["occurrence"], source["image_occurrence"]);
        terminal["result"]["value"]["results"][0]["output"] = media.clone();
        expected.push((media, terminal));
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

    // The existing barrier calls both shipped readers inside C against its
    // exact log and the flushed JSONL, and checks that neither read mutates them.
    install_linked_image_barrier(&dir);
    assert_eq!(success(&reopen(FRESH)).trim(), "fresh import turn finished");
    let load = |name| fs::read_to_string(dir.join(name)).unwrap();
    let disk = load("linked-cold-disk.jsonl");
    let bus = load("linked-cold-bus.jsonl");
    let tail = disk
        .strip_prefix(&saved_ab)
        .expect("C rewrote the durable prefix");
    let c = producer(tail);
    assert!(c.is_string() && c != a && c != b);
    assert!(fs::read_to_string(&transcript).unwrap().starts_with(&disk));
    // Cold import seeds event rows, not the durable session file header.
    let saved_rows = rows(&saved_ab);
    let (header, originals) = saved_rows.split_first().expect("missing session header");
    assert_eq!(header["_session"], true);
    assert_eq!(header["session_id"], id);
    assert!(header["started_at"].as_str().is_some_and(|s| !s.is_empty()));

    let mut bus_rows = rows(&bus);
    let (seeded, live) = bus_rows
        .split_at_mut_checked(originals.len())
        .expect("C is missing seeded event rows");
    for (index, (seed, original)) in seeded.iter_mut().zip(originals).enumerate() {
        assert_eq!(
            seed.as_object_mut().unwrap().remove("historical"),
            Some(json!(true)),
            "C bus row {index} must be historical"
        );
        assert_eq!(&*seed, original, "C changed saved event row {index}");
    }
    assert!(
        live.iter().all(|row| row["historical"] != true),
        "C seeded historical rows beyond the saved prefix"
    );
    for png in [IMAGE_WITNESS_PNG, SECOND_PNG] {
        assert_eq!(
            disk.matches(png).count(),
            1,
            "one durable payload per reference"
        );
        assert_eq!(
            bus.matches(png).count(),
            1,
            "one seeded payload per reference"
        );
    }
    let ingress = load("linked-ingress.jsonl");
    let [delivered]: [Value; 1] = rows(&ingress)
        .try_into()
        .expect("C may only deliver its new completion request");
    assert_eq!(delivered["peer"], "mock-plugin");
    let completion = decode(&delivered);
    assert_eq!(completion["body"]["kind"], "mock-plugin.completion.request");
    let last = completion["body"]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], FRESH);
    // The journal now keeps the boot prefix, which includes executor
    // instruction discovery's git_worktree_root lookups; those are not effects.
    let lookups: Vec<Value> = rows(tail)
        .iter()
        .map(|row| decode(row))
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

    let read: Value = serde_json::from_str(&load("linked-cold-read.json")).unwrap();
    for medium in ["disk", "bus"] {
        let entries = read[medium].as_array().unwrap();
        assert_eq!(
            entries.len(),
            2,
            "{medium} must have exactly the two saved terminals"
        );
        let failures: Vec<_> = entries
            .iter()
            .zip(&expected)
            .enumerate()
            .filter(|(_, (entry, (media, terminal)))| {
                &entry["action"] != media
                    || &entry["after"] != media
                    || &entry["mag"] != terminal
                    || !entry["action_error"].is_null()
                    || !entry["after_error"].is_null()
                    || !entry["mag_error"].is_null()
            })
            .map(|(i, (entry, _))| {
                format!(
                    "producer {}: action={:?}, action at end={:?}, MAG={:?}",
                    i + 1,
                    entry["action_error"],
                    entry["after_error"],
                    entry["mag_error"]
                )
            })
            .collect();
        assert!(
            failures.is_empty(),
            "C {medium} readback failed (same local caller/action ID, distinct saved producers): {}",
            failures.join("; ")
        );
    }
}

fn assert_linked_image_readback(dir: &Path, id: &str, before_cold: &str, transcript: &Path) {
    use serde_json::{json, Value};
    use std::fs;

    let load = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
    let rows = |text: &str| {
        text.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    fn env(row: &Value) -> Value {
        row["payload"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    }
    let media = json!({"type":"media", "filename":"witness.png", "media_type":"image/png", "data":IMAGE_WITNESS_PNG});
    let actual_disk = fs::read_to_string(transcript).unwrap();
    let cold_tail = actual_disk
        .strip_prefix(before_cold)
        .expect("cold reopen rewrote the durable prefix");
    // Executor instruction discovery asks Actions for git_worktree_root;
    // those lookups are not effects of the reopened history.
    let lookups: Vec<Value> = rows(cold_tail)
        .iter()
        .map(env)
        .filter(|event| {
            event["body"]["kind"] == "action.request"
                && event["body"]["operation"] == "git_worktree_root"
        })
        .map(|event| event["body"]["id"].clone())
        .collect();
    for row in rows(cold_tail) {
        let event = env(&row);
        if lookups.contains(&event["body"]["id"]) {
            continue;
        }
        assert!(
            !matches!(
                event["body"]["kind"].as_str(),
                Some("action.request" | "action.result" | "basic-tools.file.execute")
            ),
            "unexpected effect in the cold append: {event}"
        );
    }
    let mut canonical_payloads = None;
    for phase in ["live", "cold"] {
        let disk = load(&format!("linked-{phase}-disk.jsonl"));
        let bus = load(&format!("linked-{phase}-bus.jsonl"));
        let reads: Value =
            serde_json::from_str(&load(&format!("linked-{phase}-read.json"))).unwrap();
        assert!(
            actual_disk.starts_with(&disk),
            "{phase} disk capture changed after flush"
        );
        if phase == "live" {
            assert!(before_cold.starts_with(&disk));
        } else {
            assert!(disk.starts_with(before_cold));
        }

        for (medium, text) in [("disk", &disk), ("bus", &bus)] {
            let label = format!("{phase}/{medium}");
            let rows = rows(text);
            let events: Vec<_> = rows.iter().map(env).collect();
            let images = |kind: &str, discriminator: &str| {
                events
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| {
                        e["body"]["kind"] == kind && e["body"].get(discriminator).is_some()
                    })
                    .map(|(i, _)| i)
                    .collect::<Vec<_>>()
            };
            let sources = images("action.result", "image_occurrence");
            let terminals = images("mag.run_result", "image_references");
            assert_eq!(text.matches(IMAGE_WITNESS_PNG).count(), 1, "{label}");
            let [source] = sources[..] else {
                panic!("expected one image source in {label}: {sources:?}");
            };
            let [terminal] = terminals[..] else {
                panic!("expected one image terminal in {label}: {terminals:?}");
            };
            let [readback] = reads[medium].as_array().unwrap().as_slice() else {
                panic!("expected one readback in {label}: {reads}");
            };
            let historic = phase == "cold" && medium == "bus";
            for i in [source, terminal] {
                assert_eq!(rows[i]["origin"], "step", "{label}");
                assert!(rows[i]["target"].is_null(), "{label}");
                assert_eq!(rows[i]["historical"] == true, historic, "{label}");
            }
            assert!(source < terminal, "{label}");
            let raw_payloads = [
                rows[source]["payload"].clone(),
                rows[terminal]["payload"].clone(),
            ];
            assert_eq!(
                canonical_payloads.get_or_insert_with(|| raw_payloads.clone()),
                &raw_payloads,
                "{label}"
            );
            let action = &events[source]["body"];
            let raw = &events[terminal]["body"];
            let reference = json!({"type":"media", "filename":"witness.png", "media_type":"image/png", "occurrence":action["image_occurrence"]});
            assert!(action["image_occurrence"]
                .as_str()
                .is_some_and(|s| !s.is_empty()));
            assert_eq!(action["output"], media, "{label}");
            assert_eq!(events[source]["from"], "actions");
            assert_eq!(events[terminal]["from"], "mag");
            assert_eq!(raw["status"], "completed");
            assert_eq!(
                raw["result"]["semantic_type"]["name"],
                "nefor.wire.ToolHandle"
            );
            let slot = json!({"id":"linked-image-call", "name":"read_image", "output":reference});
            assert_eq!(raw["result"]["value"]["results"], json!([slot]), "{label}");
            assert_eq!(readback["index"], terminal + 1, "{label}");
            assert_eq!(readback["action"], media, "{label}: {readback}");
            assert_eq!(readback["after"], media, "{label}: {readback}");
            assert!(
                readback["action_error"].is_null() && readback["after_error"].is_null(),
                "{label}: {readback}"
            );
            let mut expected = raw.clone();
            expected.as_object_mut().unwrap().remove("image_references");
            expected["result"]["value"]["results"][0]["output"] = media.clone();
            assert_eq!(readback["mag"], expected, "{label}: {readback}");
            assert!(readback["mag_error"].is_null());

            if historic {
                let control = |kind: &str, matches: &dyn Fn(&Value) -> bool| {
                    events
                        .iter()
                        .enumerate()
                        .find(|(i, e)| {
                            rows[*i]["historical"] != true
                                && rows[*i]["target"].is_null()
                                && e["from"] == "sessions"
                                && e["body"]["kind"] == kind
                                && matches(&e["body"])
                        })
                        .unwrap_or_else(|| panic!("missing {kind} in {label}"))
                };
                let (opened, opening) = control("sessions.session_start", &|b| {
                    b["from_resume"] == true && b["from_import"] == true && b["session_id"] == id
                });
                let opening = &opening["body"];
                let (done, _) = control("sessions.resume_done", &|b| {
                    b["resume_id"] == opening["resume_id"]
                        && b["request_id"] == opening["request_id"]
                        && b["producer_id"] == opening["producer_id"]
                });
                assert!(opening["resume_id"].is_string());
                let producer = &events[..opened]
                    .iter()
                    .find(|e| {
                        e["from"] == "sessions"
                            && e["body"]["kind"] == "sessions.session_start"
                            && e["body"]["session_id"] == id
                    })
                    .unwrap()["body"]["producer_id"];
                assert!(producer.is_string());
                assert!(opening["producer_id"].is_string());
                assert_ne!(opening["producer_id"], *producer);
                assert!(terminal < opened && opened < done);
            }
        }
    }
    assert_eq!(actual_disk.matches(IMAGE_WITNESS_PNG).count(), 1);
    assert_linked_image_effects(dir, id, &rows(&load("linked-live-bus.jsonl")), &media);
}

fn assert_linked_image_effects(
    dir: &Path,
    id: &str,
    bus: &[serde_json::Value],
    media: &serde_json::Value,
) {
    use serde_json::{json, Value};
    use std::fs;

    let decode = |row: &Value| -> Value {
        row["payload"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    };
    let events: Vec<_> = bus.iter().map(decode).collect();
    let one = |kind: &str, matches: &dyn Fn(&Value) -> bool| {
        let mut found = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e["body"]["kind"] == kind && matches(e));
        let (index, event) = found.next().unwrap_or_else(|| panic!("missing {kind}"));
        assert!(found.next().is_none(), "duplicate {kind}");
        (index, &event["body"])
    };
    let (terminal_i, terminal) = one("mag.run_result", &|e| {
        e["body"].get("image_references").is_some()
    });
    let (execute_i, execute) = one("basic-tools.file.execute", &|e| {
        e["body"]["name"] == "read_image"
    });
    assert_eq!(events[execute_i]["from"], "mag");
    assert_eq!(execute["subscribed"], true);
    let cap = &execute["id"];
    assert!(cap.is_string());
    let invocation = &execute["invocation"];
    assert_eq!(invocation["capability_id"], *cap);
    assert_eq!(invocation["tool_call_id"], "linked-image-call");
    assert_eq!(invocation["session_id"], id);
    assert_eq!(invocation["run_id"], terminal["run_id"]);
    assert_eq!(invocation["actor_id"], "read");
    assert_eq!(invocation["tool_slot"]["index"], 1);
    let (approve_i, approval) = one("tool-gate.tool.invoke", &|e| e["body"]["id"] == *cap);
    assert_eq!(approval["invocation"], *invocation);
    assert_eq!(approval["file_approval"], execute["sequence"]);
    let (allowed_i, allowed) = one("tool.file_allowed", &|e| e["body"]["id"] == *cap);
    assert_eq!(events[allowed_i]["from"], "tool-gate");
    let (request_i, request) = one("action.request", &|e| {
        e["body"]["operation"] == "read_image"
    });
    assert_eq!(
        request["tool_source"],
        json!({"name":"basic-tools", "id":cap})
    );
    let (source_i, source) = one("action.result", &|e| {
        e["body"]["id"] == request["id"] && e["body"]["output"] == *media
    });
    assert_eq!(source["caller"], events[request_i]["from"]);
    // Select all replies with this ID, including any competing gate relay.
    let (receipt_i, receipt) = one("tool.result", &|e| e["body"]["id"] == *cap);
    assert_eq!(events[receipt_i]["from"], "basic-tools");
    assert_eq!(receipt["name"], "read_image");
    assert_eq!(
        receipt["output"],
        terminal["result"]["value"]["results"][0]["output"]
    );
    assert_eq!(
        terminal["image_references"],
        json!([{
            "path": ["value", "results", 1, "output"], "occurrence": source["image_occurrence"],
            "capability_id": cap, "tool_call_id": "linked-image-call",
        }])
    );
    assert!(
        approve_i < allowed_i
            && allowed_i < execute_i
            && execute_i < request_i
            && request_i < source_i
            && source_i < receipt_i
            && receipt_i < terminal_i
    );
    let args = json!({"path": dir.join("witness.png")});
    for body in [approval, allowed, execute, request] {
        assert_eq!(body["args"], args);
    }

    let rows = |name| {
        fs::read_to_string(dir.join(name))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows("linked-provider.jsonl"),
        [
            json!({"phase":"initial","ordinal":1}),
            json!({"phase":"settled","ordinal":2,"feedback_call_id":"launch_linked_image"}),
            json!({"phase":"fresh","ordinal":1}),
        ]
    );
    let ingress = rows("linked-ingress.jsonl");
    let one_delivery = |peer: &str, matches: &dyn Fn(&Value) -> bool| {
        let mut found = ingress
            .iter()
            .filter(|row| row["peer"] == peer && matches(&decode(row)["body"]));
        let row = found
            .next()
            .unwrap_or_else(|| panic!("missing delivery to {peer}"));
        assert_eq!(row["phase"], "live");
        assert!(found.next().is_none(), "repeated delivery to {peer}");
        decode(row)["body"].clone()
    };
    assert_eq!(
        one_delivery("tool-gate", &|b| b["kind"] == "tool-gate.tool.invoke"
            && b["name"] == "read_image"),
        *approval
    );
    assert_eq!(
        one_delivery("mag", &|b| b["kind"] == "tool.file_allowed"),
        *allowed
    );
    let native = one_delivery("basic-tools", &|b| {
        b["kind"] == "basic-tools.capability.invoke"
    });
    assert_eq!(native["capability"], "read_image");
    assert_eq!(native["args"], args);
    let reopened: Vec<_> = ingress
        .iter()
        .filter(|row| row["phase"] != "live")
        .collect();
    let [fresh] = reopened.as_slice() else {
        panic!("unexpected effects after live: {reopened:?}")
    };
    assert_eq!(fresh["phase"], "cold");
    assert_eq!(fresh["peer"], "mock-plugin");
    let fresh = decode(fresh);
    assert_eq!(fresh["body"]["kind"], "mock-plugin.completion.request");
    let last = fresh["body"]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], "fresh after linked image import");
}

#[test]
fn example_containment_uses_actual_cwd_and_never_replays_native_writes() {
    use serde_json::Value;
    use std::{fs, os::unix::fs::symlink};

    for (mode, alias) in [
        ("safe", false),
        ("auto", false),
        ("yolo", false),
        ("auto", true),
    ] {
        let allow_outside = mode == "yolo" || alias;
        let dir = isolated_example("contain-");
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("target.txt");
        fs::write(&outside_file, b"seed outside").unwrap();
        symlink(outside.path(), dir.join("escape")).unwrap();
        if alias {
            let child = outside.path().join("child");
            fs::create_dir(&child).unwrap();
            symlink(child, dir.join("home/allowed-root-alias")).unwrap();
        }
        stage_native_write_trace(&dir);
        let config = dir.join("fixture-config");
        fs::write(
            dir.join("file-containment.mag"),
            include_str!("file_approval_order/program.mag"),
        )
        .unwrap();
        fs::write(
            config.join("containment-driver.lua"),
            include_str!("file_approval_order/containment_driver.lua"),
        )
        .unwrap();
        fs::write(
            config.join("mock-provider/acceptance.lua"),
            include_str!("file_approval_order/containment_provider.lua"),
        )
        .unwrap();
        stage_containment_driver(&dir, alias.then_some("alias"));
        let output = run_with_env(
            &dir,
            &[
                "--frontend",
                "cli",
                "--mode",
                mode,
                "--prompt",
                "containment fixture",
            ],
            &[("PWD", outside.path().to_str().unwrap())],
        );
        let trace = fs::read_to_string(dir.join("containment-trace.jsonl")).unwrap_or_default();
        assert!(
            output.status.success(),
            "{mode}: {trace}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows: Vec<Value> = trace
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let by_kind = |kind: &str| {
            rows.iter()
                .filter(|row| row["kind"] == kind)
                .collect::<Vec<_>>()
        };
        assert!(
            by_kind("chat.tool.permission_request").is_empty(),
            "{mode}: {trace}"
        );
        assert!(
            by_kind("actor.handler_failed").is_empty(),
            "{mode}: {trace}"
        );
        assert!(
            by_kind("basic-tools.capability.invoke").is_empty(),
            "{mode}: {trace}"
        );
        assert_eq!(
            by_kind("mag.run_result")[0]["status"],
            "completed",
            "{mode}: {trace}"
        );
        let prepares = by_kind("basic-tools.write.prepare");
        let executes = by_kind("basic-tools.write.execute");
        assert_eq!(prepares.len(), 3, "{mode}: {trace}");
        assert_eq!(
            executes.len(),
            if allow_outside { 2 } else { 1 },
            "{mode}: {trace}"
        );
        for p in &prepares {
            assert_eq!(p["cwd"], serde_json::json!(dir.canonicalize().unwrap()));
            assert!(p["id"].as_str().unwrap().starts_with("file-assessment/"));
        }
        for e in &executes {
            assert!(prepares
                .iter()
                .any(|p| p["id"] == e["id"] && p["path"] == e["path"]));
        }
        assert!(
            by_kind("readonly")[0]["error"]
                .as_str()
                .unwrap()
                .contains("ReadOnly"),
            "{mode}: {trace}"
        );
        assert_eq!(fs::read(dir.join("inside.txt")).unwrap(), b"inside bytes");
        assert!(!outside.path().join("inside.txt").exists());
        assert_eq!(
            fs::read(&outside_file).unwrap(),
            if allow_outside {
                b"outside bytes".as_slice()
            } else {
                b"seed outside".as_slice()
            }
        );
        assert!(!dir.join("missing-parent").exists());
        assert!(!dir.join("readonly.txt").exists());
        let feedback = fs::read_to_string(dir.join("feedback.json")).unwrap();
        assert!(feedback.contains("invalid.txt"), "{mode}: {feedback}");
        assert_eq!(
            feedback.contains("outside the configured write folders"),
            !allow_outside,
            "{mode}: {feedback}"
        );
        let sessions = dir.join("data/nefor/sessions");
        let path = fs::read_dir(sessions)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .expect("persisted session");
        let body = fs::read_to_string(&path).unwrap();
        for e in executes {
            let handle = e["handle"].as_str().unwrap();
            assert!(!feedback.contains(handle));
            assert!(!body.contains(handle));
        }
        fs::write(dir.join("inside.txt"), b"after live run").unwrap();
        fs::write(&outside_file, b"after live run").unwrap();
        // Resume with the stock frontend and no driver; keep the alias policy.
        if alias {
            stage_write_policy_fixture(&dir, "alias");
        } else {
            fs::remove_file(config.join("test-fixture.lua")).unwrap();
        }
        let id = path.file_stem().unwrap();
        let output = run_with_env(
            &dir,
            &[
                "--frontend",
                "cli",
                "--resume",
                id.to_str().unwrap(),
                "--prompt",
                "replay witness",
            ],
            &[("M6_REPLAY", "1")],
        );
        assert_eq!(success(&output).trim(), "resumed");
        assert_eq!(fs::read(dir.join("inside.txt")).unwrap(), b"after live run");
        assert_eq!(fs::read(outside_file).unwrap(), b"after live run");
    }
}

#[test]
fn example_explicit_caller_roots_select_writes_without_expanding_containment() {
    let dir = isolated_example("caller-root-");
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .expect("run local fixture git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    git(&["init", "-q", "repository"]);
    git(&[
        "-C",
        "repository",
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "fixture",
    ]);
    let canonical = dir.canonicalize().unwrap();
    let (a, b) = (canonical.join("worktree-a"), canonical.join("worktree-b"));
    for (branch, path) in [("a", &a), ("b", &b)] {
        git(&[
            "-C",
            "repository",
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            path.to_str().unwrap(),
        ]);
    }
    std::fs::write(dir.join("marker.txt"), b"launch cwd sentinel").unwrap();
    std::fs::write(outside.join("marker.txt"), b"outside sentinel").unwrap();
    stage_native_write_trace(&dir);
    let config = dir.join("fixture-config");
    std::fs::write(
        dir.join("file-containment.mag"),
        include_str!("file_approval_order/program.mag"),
    )
    .unwrap();
    std::fs::write(
        config.join("containment-driver.lua"),
        include_str!("file_approval_order/containment_driver.lua"),
    )
    .unwrap();
    std::fs::write(
        config.join("mock-provider/acceptance.lua"),
        include_str!("file_approval_order/caller_root_provider.lua"),
    )
    .unwrap();
    stage_containment_driver(&dir, None);
    let output = run_with_env(
        &dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "auto",
            "--prompt",
            "explicit caller roots",
        ],
        &[
            ("PWD", outside.to_str().unwrap()),
            ("NEFOR_CALLER_A", a.to_str().unwrap()),
            ("NEFOR_CALLER_B", b.to_str().unwrap()),
            ("NEFOR_CALLER_OUTSIDE", outside.to_str().unwrap()),
        ],
    );
    let trace = std::fs::read_to_string(dir.join("containment-trace.jsonl")).unwrap_or_default();
    assert!(output.status.success(), "{trace}\n{output:?}");
    let rows: Vec<serde_json::Value> = trace
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let executions: Vec<_> = rows
        .iter()
        .filter(|row| row["kind"] == "basic-tools.write.execute")
        .collect();
    assert_eq!(executions.len(), 2, "{trace}");
    for (path, expected) in [(a, b"worktree A".as_slice()), (b, b"worktree B".as_slice())] {
        let path = path.join("marker.txt");
        assert_eq!(std::fs::read(&path).unwrap(), expected);
        assert!(
            executions
                .iter()
                .any(|row| row["path"] == path.to_str().unwrap()),
            "{trace}"
        );
    }
    assert_eq!(
        std::fs::read(dir.join("marker.txt")).unwrap(),
        b"launch cwd sentinel"
    );
    assert_eq!(
        std::fs::read(outside.join("marker.txt")).unwrap(),
        b"outside sentinel"
    );
    let feedback = std::fs::read_to_string(dir.join("caller-root-feedback.json")).unwrap();
    assert!(
        feedback.contains("outside the configured write folders"),
        "{feedback}"
    );
    assert!(
        feedback.contains("cwd must be an absolute directory path"),
        "{feedback}"
    );
}

fn stage_actor_probe(dir: &Path, phase: &str) {
    if matches!(
        phase,
        "cold" | "rewind" | "compact-cold" | "compact-continue" | "edited-cold" | "edited-continue"
    ) {
        stage_provider_history_cold_import(dir, true);
    }
    let config = dir.join("fixture-config");
    fs::write(
        config.join("actor-probe.lua"),
        include_str!("../../tests/lua/sessions/example_engine_state_probe.lua"),
    )
    .unwrap();
    fs::write(
        config.join("mock-provider/acceptance.lua"),
        r#"
local mock = require('libs.mock-provider')
local phase = os.getenv('NEFOR_TEST_FILE_ONLY_PHASE')
mock.serve { model = assert(os.getenv('NEFOR_DEFAULT_MODEL')), respond = function(request)
  if phase == 'live' then return mock.text('nonempty durable actor witness') end
  local answers = {
    ['continue'] = 'continued actor witness answer',
    ['rewind-edit'] = 'answer on the edited sibling',
    ['edited-continue'] = 'answer after reopening the edited sibling',
  }
  assert(answers[phase], 'provider called during passive open')
  local f = assert(io.open('actor-continuation-request.jsonl', 'a'))
  local receipt = phase == 'edited-continue' and request.body or { model = request.model, messages = request.messages }
  assert(f:write(nefor.json.encode(receipt), '\n'))
  assert(f:close())
  return mock.text(answers[phase])
end }
"#,
    )
    .unwrap();
    // The probe wraps actor and plugin spawning at boot, learns the opening,
    // and a passive phase replaces only the CLI submitter, all through the
    // example's fixture hook.
    add_fixture_layer(
        dir,
        "actor-probe",
        &format!(
            r#"
local passive = {{ live = false, continue = false, ['compact-live'] = false,
  ['compact-continue'] = false, ['edited-continue'] = false }}
return function(phase, value)
  if phase == "composition-start" then ACTOR_PROBE_EXPECT = dofile({probe:?}) end
  if phase == "cli-frontend" and passive[os.getenv("NEFOR_TEST_FILE_ONLY_PHASE")] ~= false then
    return function() return 'passive-file-only-observation' end
  end
  if phase == "session-opening" then
    ACTOR_PROBE_EXPECT {{ session_id = value.session_id, producer_id = value.producer_id,
      resume_id = value.resume_id, request_id = value.request_id }}
  end
  return value
end
"#,
            probe = config.join("actor-probe.lua"),
        ),
    );
    if phase.starts_with("compact-") {
        // Provider construction has no fixture phase yet; this one splice remains.
        let init = config.join("init.lua");
        let mut source = fs::read_to_string(&init).unwrap();
        let marker = "translator = require(\"openai-provider\").translator,";
        assert_eq!(source.matches(marker).count(), 2);
        source = source.replacen(
            marker,
            "translator = require(\"chatgpt-provider\").translator, tool_gate = tool_settings.gate,",
            1,
        );
        fs::write(
            config.join("mock-provider/acceptance.lua"),
            format!(
                "CASE = 'resume-compacted'; DIR = '.'; PROVIDER_NAME = 'mock-plugin'\n{answers}\n{}",
                include_str!("compaction_process/provider.lua"),
                answers = if phase == "compact-live" {
                    "RESUME_ANSWERS = {'mock answer', 'retained compaction tail answer'}"
                } else {
                    "RESUME_ANSWERS = {'continued compaction answer'}"
                },
            ),
        )
        .unwrap();
        fs::write(init, source).unwrap();
    }
}

#[test]
fn example_engine_owners_compare_after_a_file_only_reopen() {
    use serde_json::Value;
    use std::fs;

    const EDIT: &str = "replace the abandoned second question";

    fn read_json(dir: &Path, file: &str) -> Value {
        let bytes = fs::read(dir.join(file)).unwrap_or_else(|err| panic!("{file}: {err}"));
        serde_json::from_slice(&bytes).unwrap_or_else(|err| panic!("{file}: {err}"))
    }

    fn report(dir: &Path) -> Value {
        read_json(dir, "actor-observation.json")
    }

    fn assert_passive(observation: &Value, phase: &str) {
        assert_eq!(observation["submitted"], 0, "{phase}");
        for field in ["effects", "native_work"] {
            assert!(
                observation[field].as_object().unwrap().is_empty(),
                "{phase}: {field}: {}",
                observation[field]
            );
        }
    }

    fn open_from_log(
        relative_log: &Path,
        bytes: &[u8],
        id: &str,
        phase: &str,
        prompt: &str,
    ) -> (PathBuf, Output) {
        let dir = isolated_example("af-");
        stage_actor_probe(&dir, phase);
        let log = dir.join(relative_log);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, bytes).unwrap();
        let output = run_with_env(
            &dir,
            &["--frontend", "cli", "--resume", id, "--prompt", prompt],
            &[
                ("NEFOR_TEST_FILE_ONLY_PHASE", phase),
                ("NEFOR_DEFAULT_MODEL", "resumed-boot-model"),
                ("NEFOR_TEST_EDIT_PROMPT", EDIT),
            ],
        );
        (dir, output)
    }

    let live_dir = isolated_example("af-");
    stage_actor_probe(&live_dir, "live");
    let first = run_with_env(
        &live_dir,
        &[
            "--frontend",
            "cli",
            "--prompt",
            "durable actor witness question",
        ],
        &[
            ("NEFOR_TEST_FILE_ONLY_PHASE", "live"),
            ("NEFOR_DEFAULT_MODEL", "file-origin-model"),
        ],
    );
    assert_eq!(success(&first).trim(), "nonempty durable actor witness");
    let live = report(&live_dir);
    let conversation = live["manager"]["active"].as_str().unwrap();
    let live_context = &live["manager"]["conversations"][conversation]["context"];
    let live_usage = &live_context["latest_response_usage"];
    assert_eq!(live_usage["kind"], "completed_response");
    // The existing mock reports one output token per byte and zero input tokens.
    assert_eq!(
        live_usage["total_tokens"],
        "nonempty durable actor witness".len()
    );
    assert_eq!(live["loop"]["selection"]["model"], "file-origin-model");
    let id = live["session_id"].as_str().unwrap();
    let relative_log = Path::new("data/nefor/sessions").join(format!("{id}.jsonl"));
    let seed = fs::read(live_dir.join(&relative_log)).unwrap();
    fs::remove_dir_all(&live_dir).unwrap();
    assert!(!live_dir.exists());
    assert!(live["actors"].as_object().unwrap().len() >= 10);
    assert!(live["registrations"]
        .as_object()
        .unwrap()
        .contains_key("read_file"));
    assert!(live["provider_contexts"]
        .as_object()
        .unwrap()
        .contains_key("mock-plugin"));
    assert_eq!(live["effects"]["conversation.provider.invoke"], 1);
    assert_eq!(live["native_work"]["mock-plugin.completion.request"], 1);
    let mut differences = Vec::new();
    for phase in ["framed", "cold"] {
        let (dir, resumed) =
            open_from_log(&relative_log, &seed, id, phase, "must never be submitted");
        success(&resumed);
        let actual = report(&dir);
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert_eq!(actual["submitted"], 0, "{phase}");
        let reply = &actual["manager_reply"];
        let request_id = format!(
            "fixture.context:{}",
            actual["producer_id"].as_str().unwrap()
        );
        assert!(!seed
            .windows(request_id.len())
            .any(|window| window == request_id.as_bytes()));
        assert_eq!(reply["request_id"], request_id, "{phase}: {reply}");
        assert_eq!(
            reply["kind"], "conversation.context.snapshot",
            "{phase}: {reply}"
        );
        assert_eq!(reply["found"], true, "{phase}: {reply}");
        assert_eq!(reply["conversation_id"], conversation, "{phase}");
        for field in [
            "latest_response_usage",
            "messages",
            "history_id",
            "watermark",
        ] {
            assert_eq!(
                reply["context"][field], live_context[field],
                "{phase}: {field}"
            );
        }
        let new_hosts = actual["lead_hosts"].as_object().unwrap();
        assert_eq!(new_hosts.len(), 1, "{phase}: one fresh idle lead host");
        for id in new_hosts.keys() {
            assert!(
                live["lead_hosts"].get(id).is_none(),
                "{phase}: old lead host was executed again"
            );
        }

        assert!(
            actual["effects"].as_object().unwrap().is_empty(),
            "{phase}: reissued work: {actual}"
        );
        for field in [
            "actors",
            "native_peers",
            "source_tools",
            "registrations",
            "manager",
            "loop",
            "provider_contexts",
        ] {
            if actual[field] != live[field] {
                differences.push(format!(
                    "{phase}: {field}: expected {}, observed {}",
                    live[field], actual[field]
                ));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));

    let prompt = "continue from the durable actor witness";
    let answer = "continued actor witness answer";
    let (dir, continued) = open_from_log(&relative_log, &seed, id, "continue", prompt);
    assert_eq!(success(&continued).trim(), answer);
    let before = report(&dir);
    assert_eq!(before["session_id"], id);
    assert_eq!(before["manager"], live["manager"]);
    assert_eq!(before["loop"], live["loop"]);
    assert_eq!(before["provider_contexts"], live["provider_contexts"]);
    assert_eq!(before["submitted"], 0);
    assert!(
        before["effects"].as_object().unwrap().is_empty(),
        "{before}"
    );
    let after = read_json(&dir, "actor-after-turn.json");
    assert_eq!(after["submitted"], 1);
    assert!(after["effects_at_submission"]
        .as_object()
        .unwrap()
        .is_empty());
    assert_eq!(after["effects"]["conversation.provider.invoke"], 1);
    let request = read_json(&dir, "actor-continuation-request.jsonl");
    assert_eq!(request["model"], live["loop"]["selection"]["model"]);
    let mut expected = vec![
        ("user", "durable actor witness question"),
        ("assistant", "nonempty durable actor witness"),
        ("user", prompt),
    ];
    assert_semantic_messages(&request["messages"], &expected);

    let continued_log = fs::read(dir.join(&relative_log)).unwrap();
    assert!(continued_log.starts_with(&seed) && continued_log.len() > seed.len());
    fs::remove_dir_all(dir).unwrap();
    let (dir, reopened) = open_from_log(
        &relative_log,
        &continued_log,
        id,
        "rewind",
        "must never be submitted",
    );
    success(&reopened);
    let reopened = report(&dir);
    assert_eq!(reopened["session_id"], id);
    assert_ne!(reopened["producer_id"], after["producer_id"]);
    assert_eq!(reopened["submitted"], 0);
    assert!(
        reopened["effects"].as_object().unwrap().is_empty(),
        "{reopened}"
    );
    assert_eq!(reopened["loop"]["selection"], live["loop"]["selection"]);
    assert_eq!(reopened["manager"]["active"], conversation);
    expected.push(("assistant", answer));
    assert_semantic_messages(&reopened["loop"]["history"], &expected);
    assert_semantic_messages(
        &reopened["manager"]["conversations"][conversation]["context"]["messages"],
        &expected,
    );

    // Rewind the second real user turn. The first turn must remain in model
    // context, and the manager must retain the now off-head edit target.
    let rewound = read_json(&dir, "actor-after-rewind.json");
    assert_passive(&rewound, "live rewind");
    assert_eq!(rewound["manager"]["active"], conversation);
    let pre = &reopened["manager"]["conversations"][conversation];
    let before = &rewound["manager"]["conversations"][conversation];
    let target = pre["projection"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user" && message["text"] == prompt)
        .unwrap();
    assert_eq!(before["projection"]["pending_edit"]["text"], prompt);
    assert!(target["history_id"]
        .as_array()
        .is_some_and(|path| !path.is_empty()));
    assert_eq!(
        before["projection"]["pending_edit"]["source_history_id"],
        target["history_id"]
    );
    assert_ne!(
        before["context"]["history_id"],
        pre["context"]["history_id"]
    );
    assert_eq!(before["context"]["history_id"], live_context["history_id"]);
    assert_eq!(before["watermark"], pre["watermark"].as_u64().unwrap() + 1);
    assert_eq!(before["watermark"], rewound["rewind_sequence"]);
    assert_eq!(
        rewound["manager_reply"]["kind"],
        "conversation.context.snapshot"
    );
    assert_eq!(rewound["manager_reply"]["found"], true);
    assert_eq!(rewound["manager_reply"]["conversation_id"], conversation);
    assert_eq!(
        rewound["manager_reply"]["context"]["watermark"],
        before["watermark"]
    );
    assert_semantic_messages(
        &rewound["manager_reply"]["context"]["messages"],
        &expected[..2],
    );

    let rewound_log = fs::read(dir.join(&relative_log)).unwrap();
    assert!(rewound_log.starts_with(&continued_log) && rewound_log.len() > continued_log.len());
    fs::remove_dir_all(dir).unwrap();
    for phase in ["framed", "cold"] {
        let (dir, output) = open_from_log(
            &relative_log,
            &rewound_log,
            id,
            phase,
            "must never be submitted",
        );
        success(&output);
        let actual = report(&dir);
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], rewound["producer_id"]);
        assert_eq!(actual["from_import"], phase == "cold");
        assert_passive(&actual, phase);
        assert_eq!(actual["manager"]["active"], conversation, "{phase}");
        let reply = &actual["manager_reply"];
        let fresh_id = format!(
            "fixture.context:{}",
            actual["producer_id"].as_str().unwrap()
        );
        assert!(!rewound_log
            .windows(fresh_id.len())
            .any(|window| window == fresh_id.as_bytes()));
        assert_eq!(reply["request_id"], fresh_id, "{phase}");
        assert_eq!(
            reply["kind"], "conversation.context.snapshot",
            "{phase}: {reply}"
        );
        assert_eq!(reply["found"], true, "{phase}: {reply}");
        assert_eq!(reply["conversation_id"], conversation, "{phase}");
        assert_eq!(
            reply["context"], rewound["manager_reply"]["context"],
            "{phase}: rewound context"
        );
        let restored = &actual["manager"]["conversations"][conversation];
        assert_eq!(restored["watermark"], before["watermark"], "{phase}");
        assert_eq!(
            restored["projection"]["pending_edit"], before["projection"]["pending_edit"],
            "{phase}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    // Use the same two-turn tape to exercise a rewind followed by a real
    // replacement submission in the same process, without losing the pending-edit checks above.
    let (dir, output) = open_from_log(&relative_log, &continued_log, id, "rewind-edit", EDIT);
    success(&output);
    let abandoned = report(&dir);
    let pending = read_json(&dir, "actor-after-rewind.json");
    let edited = read_json(&dir, "actor-after-edit.json");
    let old_owner = &abandoned["manager"]["conversations"][conversation];
    let old = &old_owner["projection"];
    assert_semantic_messages(&old_owner["context"]["messages"], &expected);
    let new_owner = &edited["manager"]["conversations"][conversation];
    let new = &new_owner["projection"];
    assert_eq!(edited["manager"]["active"], conversation);
    assert_eq!(edited["submitted"], 1);
    assert_passive(&pending, "before edit submission");
    let pending_projection = &pending["manager"]["conversations"][conversation]["projection"];
    assert_eq!(
        pending["loop"]["pending_edit"],
        pending_projection["pending_edit"]
    );
    assert_eq!(pending["loop"]["pending_edit"]["text"], prompt);
    assert_eq!(
        pending["loop"]["pending_edit"]["source_history_id"],
        target["history_id"]
    );
    assert!(new.get("pending_edit").is_none());
    assert!(edited["loop"].get("pending_edit").is_none());
    let common = pending["loop"]["history_head"].as_array().unwrap();
    assert!(!common.is_empty());
    assert_eq!(pending["loop"]["history_head"], live_context["history_id"]);
    let old_head = old["history_head"].as_array().unwrap();
    let new_head = new["history_head"].as_array().unwrap();
    assert!(old_head.starts_with(common) && new_head.starts_with(common));
    assert_ne!(
        old_head[common.len()],
        new_head[common.len()],
        "heads must descend from distinct siblings"
    );
    for (projection, observation) in [(old, &abandoned), (new, &edited)] {
        let head = projection["messages"].as_array().unwrap().last().unwrap();
        let message_id = head["id"].as_str().unwrap();
        assert_eq!(head["history_id"], projection["history_head"]);
        assert_eq!(observation["loop"]["history_head"], head["history_id"]);
        assert_eq!(
            edited["loop"]["history_index"][message_id],
            head["history_id"]
        );
    }
    let mut branch = expected[..2].to_vec();
    branch.extend([
        ("user", EDIT),
        ("assistant", "answer on the edited sibling"),
    ]);
    assert_semantic_messages(&new_owner["context"]["messages"], &branch);
    assert_semantic_messages(&edited["loop"]["history"], &branch);
    assert_eq!(edited["loop"]["watermark"], new_owner["watermark"]);
    assert_semantic_messages(&edited["manager_reply"]["context"]["messages"], &branch);
    assert_eq!(
        edited["manager_reply"]["context"]["history_id"],
        new["history_head"]
    );

    let edited_log = fs::read(dir.join(&relative_log)).unwrap();
    assert!(edited_log.starts_with(&continued_log) && edited_log.len() > continued_log.len());
    fs::remove_dir_all(dir).unwrap();
    let next = "first explicit follow-up on the restored sibling";
    for phase in ["edited-framed", "edited-cold", "edited-continue"] {
        let (dir, out) = open_from_log(&relative_log, &edited_log, id, phase, next);
        let answer = success(&out);
        let actual = report(&dir);
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], edited["producer_id"]);
        assert_eq!(actual["from_import"], phase != "edited-framed");
        assert_passive(&actual, phase);
        assert_eq!(actual["manager"], edited["manager"], "{phase}");
        assert_eq!(actual["loop"], edited["loop"], "{phase}");
        let reply = &actual["manager_reply"];
        let query = format!(
            "fixture.context:{}",
            actual["producer_id"].as_str().unwrap()
        );
        assert_eq!(reply["request_id"], query);
        assert!(!edited_log
            .windows(query.len())
            .any(|bytes| bytes == query.as_bytes()));
        assert_eq!(reply["kind"], "conversation.context.snapshot");
        assert_eq!(reply["found"], true);
        assert_eq!(reply["conversation_id"], conversation);
        assert_eq!(
            reply["context"], edited["manager_reply"]["context"],
            "{phase}"
        );

        let receipt = dir.join("actor-continuation-request.jsonl");
        if phase == "edited-continue" {
            assert_eq!(answer.trim(), "answer after reopening the edited sibling");
            let after = read_json(&dir, "actor-after-turn.json");
            assert_eq!(after["submitted"], 1);
            for field in ["effects_at_submission", "native_work_at_submission"] {
                assert!(
                    after[field].as_object().unwrap().is_empty(),
                    "{field}: {}",
                    after[field]
                );
            }
            assert_eq!(
                after["native_work"],
                serde_json::json!({"mock-plugin.completion.request": 1})
            );
            // Exactly one receipt from the separate mock-provider process, not a reconstruction.
            let wire = fs::read_to_string(receipt).unwrap();
            let received: Value = serde_json::from_str(&wire).expect("exactly one native receipt");
            assert_eq!(received["kind"], "mock-plugin.completion.request");
            assert_eq!(received["conversation_id"], conversation);
            assert_eq!(received["model"], edited["loop"]["selection"]["model"]);
            let mut messages = branch.clone();
            messages.push(("user", next));
            assert_semantic_messages(&received["messages"], &messages);
            for (_, text) in messages {
                assert_eq!(wire.matches(text).count(), 1, "native copies of {text}");
            }
            for text in [prompt, "continued actor witness answer"] {
                assert!(
                    !wire.contains(text),
                    "abandoned text in native request: {text}"
                );
            }
        } else {
            assert!(!receipt.exists(), "{phase}: native provider received work");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    fn assert_semantic_messages(messages: &Value, expected: &[(&str, &str)]) {
        let messages: Vec<_> = messages
            .as_array()
            .unwrap_or_else(|| panic!("not messages: {messages}"))
            .iter()
            .filter_map(|message| match message["role"].as_str() {
                Some(role @ ("user" | "assistant")) => Some((
                    role,
                    message["content"].as_str().expect("text fixture message"),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(messages, expected);
    }
}

#[test]
fn accepted_compaction_checkpoint_survives_file_only_reopen() {
    use serde_json::Value;

    const PROMPT: &str = "Durable compaction checkpoint witness";
    const TAIL: &str = "Retain this post-checkpoint turn";
    const CONTINUED: &str = "First explicit input after the compacted reopen";
    fn observe(dir: &Path, phase: &str, resume: Option<&str>) -> Value {
        stage_actor_probe(dir, phase);
        let prompt = if phase == "compact-continue" {
            CONTINUED
        } else {
            PROMPT
        };
        let mut args = vec!["--frontend", "cli", "--prompt", prompt];
        if let Some(id) = resume {
            args.extend(["--resume", id]);
        }
        let out = run_with_env(
            dir,
            &args,
            &[
                ("NEFOR_TEST_FILE_ONLY_PHASE", phase),
                ("NEFOR_TEST_COMPACTION_TAIL", TAIL),
                ("NEFOR_DEFAULT_MODEL", "gpt-test"),
            ],
        );
        assert!(out.status.success(), "{phase}: {out:?}");
        if phase == "compact-continue" {
            assert_eq!(success(&out).trim(), "continued compaction answer");
        }
        let path = dir.join("actor-observation.json");
        serde_json::from_slice(
            &fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
        )
        .unwrap()
    }

    let live_dir = isolated_example("compaction-file-");
    let live = observe(&live_dir, "compact-live", None);
    let conversation = live["manager"]["active"].as_str().unwrap();
    let manager = &live["manager"]["conversations"][conversation];
    let context = &manager["context"];
    let checkpoint = &context["compaction"];
    assert_eq!(checkpoint["status"], "completed");
    assert!(checkpoint["history_cutoff"].as_u64().unwrap() > 0);
    assert_eq!(
        checkpoint["checkpoint"]["artifact"]["items"][0]["encrypted_content"],
        "opaque-native-test"
    );
    assert!(manager["watermark"].as_u64().unwrap() > live["compaction_sequence"].as_u64().unwrap());
    assert_eq!(live["loop"]["watermark"], manager["watermark"]);
    assert_eq!(live["loop"]["compaction"], *checkpoint);
    assert_eq!(live["submitted"], 2);
    assert_eq!(live["manager_reply"]["context"]["compaction"], *checkpoint);
    let provider = &live["provider_contexts"]["mock-plugin"][conversation];
    assert_eq!(provider["compaction"], *checkpoint);
    assert_eq!(provider["watermark"], manager["watermark"]);
    assert_eq!(live["native_work"]["mock-plugin.chat.compact"], 1);
    assert_eq!(live["native_work"]["mock-plugin.completion.request"], 2);

    let id = live["session_id"].as_str().unwrap();
    let relative_log = Path::new("data/nefor/sessions").join(format!("{id}.jsonl"));
    let seed = fs::read(live_dir.join(&relative_log)).unwrap();
    fs::remove_dir_all(&live_dir).unwrap();
    for phase in ["compact-framed", "compact-cold", "compact-continue"] {
        let dir = isolated_example("compaction-file-");
        let log = dir.join(&relative_log);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, &seed).unwrap();
        let actual = observe(&dir, phase, Some(id));
        if phase != "compact-continue" {
            assert!(
                !dir.join("native.jsonl").exists(),
                "{phase}: provider received old work"
            );
        }
        assert_eq!(actual["session_id"], id);
        assert_ne!(actual["producer_id"], live["producer_id"]);
        assert_eq!(actual["from_import"], phase != "compact-framed");
        assert_eq!(actual["submitted"], 0, "{phase}");
        for field in ["effects", "native_work"] {
            assert!(
                actual[field].as_object().unwrap().is_empty(),
                "{phase}: {field}: {}",
                actual[field]
            );
        }
        for field in ["manager", "loop", "provider_contexts"] {
            assert_eq!(actual[field], live[field], "{phase}: {field}");
        }
        let reply = &actual["manager_reply"];
        assert_eq!(reply["kind"], "conversation.context.snapshot", "{phase}");
        assert_eq!(reply["conversation_id"], conversation, "{phase}");
        assert_eq!(reply["found"], true, "{phase}");
        assert_eq!(
            reply["context"]["watermark"], manager["watermark"],
            "{phase}"
        );
        assert_eq!(
            reply["context"], live["manager_reply"]["context"],
            "{phase}"
        );
        if phase == "compact-continue" {
            let after: Value =
                serde_json::from_slice(&fs::read(dir.join("actor-after-turn.json")).unwrap())
                    .unwrap();
            assert_eq!(after["submitted"], 1);
            for field in ["effects_at_submission", "native_work_at_submission"] {
                assert!(
                    after[field].as_object().unwrap().is_empty(),
                    "{field}: {}",
                    after[field]
                );
            }
            assert_eq!(
                after["native_work"],
                serde_json::json!({"mock-plugin.completion.request": 1})
            );

            // Read the exact NCP payload delivered to the native peer, then
            // check that the separate offline process received that request.
            let wire = fs::read_to_string(dir.join("actor-native-request.jsonl")).unwrap();
            let frame: Value = serde_json::from_str(&wire).expect("exactly one native completion");
            let receipts = fs::read_to_string(dir.join("native.jsonl")).unwrap();
            let receipt: Value =
                serde_json::from_str(&receipts).expect("exactly one native receipt");
            let request = &frame["body"];
            assert_eq!(receipt["kind"], "request");
            assert_eq!(receipt["body"]["count"], 1);
            let received = &receipt["body"]["request"];
            for field in [
                "request_id",
                "conversation_id",
                "model",
                "conversation_context",
            ] {
                assert_eq!(received[field], request[field], "native receipt: {field}");
            }
            assert_eq!(request["conversation_id"], conversation);
            assert_eq!(request["model"], "gpt-test");
            assert!(request.get("messages").is_none());
            let native_context = &request["conversation_context"];
            assert_eq!(
                native_context["compaction"]["checkpoint"],
                checkpoint["checkpoint"]
            );
            let tail: Vec<_> = native_context["tail_messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| (m["role"].as_str().unwrap(), m["content"].as_str().unwrap()))
                .collect();
            assert_eq!(
                tail,
                [
                    ("user", TAIL),
                    ("assistant", "retained compaction tail answer"),
                    ("user", CONTINUED)
                ]
            );
            for old in [PROMPT, "mock answer"] {
                assert!(!wire.contains(old), "pre-checkpoint text leaked: {old}");
            }
            for once in [
                "opaque-native-test",
                TAIL,
                "retained compaction tail answer",
                CONTINUED,
            ] {
                assert_eq!(wire.matches(once).count(), 1, "native copies of {once}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn terminal_mag_status_compares_after_file_only_reopen() {
    terminal_mag_file_only_witness();
}

fn terminal_mag_file_only_witness() {
    use serde_json::Value;
    use std::fs;

    fn stage() -> PathBuf {
        let dir = isolated_example("tm-");
        fs::write(
            dir.join("fixture-config/mock-provider/acceptance.lua"),
            include_str!("agentic_cli_mock_e2e/terminal_mag_provider.lua"),
        )
        .unwrap();
        let manifest = dir.join("fixture-config/mag/lib/nefor/toolsets.json");
        let mut toolsets = sample(&dir, "fixture-config/mag/lib/nefor/toolsets.json");
        toolsets["lead"]["tools"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!("mag-await"));
        fs::write(manifest, serde_json::to_vec(&toolsets).unwrap()).unwrap();
        dir
    }

    fn sample(dir: &Path, file: &str) -> Value {
        let path = dir.join(file);
        serde_json::from_slice(&fs::read(&path).unwrap_or_else(|err| panic!("{path:?}: {err}")))
            .unwrap()
    }

    let live_dir = stage();
    let live = run(
        &live_dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "auto",
            "--prompt",
            "Run terminal witness",
        ],
    );
    assert_eq!(success(&live).trim(), "terminal witness queried");
    let apply = sample(&live_dir, "apply.json");
    let handle = sample(&live_dir, "handle.json");
    let listing = sample(&live_dir, "listing.json");
    let run_id = apply["run_id"].as_str().unwrap();
    assert_eq!(handle["run_id"], run_id);
    assert_eq!(handle["active"], false, "live handle: {handle}");
    let expected = &handle["run"];
    assert_eq!(expected["status"], "completed", "live handle: {handle}");
    assert_eq!(
        expected["run_name"], "terminal-witness",
        "live handle: {handle}"
    );
    let nodes = expected["nodes"].as_array().expect("live node inventory");
    assert!(
        nodes
            .iter()
            .any(|node| node["id"] == "runtime-output" && node["status"] == "done"),
        "{nodes:?}"
    );
    assert_eq!(
        apply["result"]["value"]["stdout"], "terminal-witness-body",
        "live handle: {handle}"
    );
    assert_eq!(listing["recent"], serde_json::json!([expected]));

    let metadata = |run: &Value| {
        serde_json::json!({"run_id": run["run_id"], "run_name": run["run_name"],
        "status": run["status"], "terminal": run["terminal"]
        })
    };
    let expected_metadata = metadata(expected);
    let expected_logical = serde_json::json!([
        {"path": ["workflow-label"], "status": "done", "display_count": 2},
        {"path": ["workflow-label", "prepare-label"], "status": "done", "display_count": 2},
        {"path": ["workflow-label", "publish-label"], "status": "done", "display_count": 1},
    ]);

    let logs: Vec<_> = fs::read_dir(live_dir.join("data/nefor/sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    assert_eq!(logs.len(), 1);
    let log = &logs[0];
    let session_id = log.file_stem().unwrap().to_str().unwrap();
    let relative_log = log.strip_prefix(&live_dir).unwrap();
    let _interrupted = run_inner(
        &live_dir,
        &[
            "--frontend",
            "cli",
            "--mode",
            "auto",
            "--resume",
            session_id,
            "--prompt",
            "Start unfinished witness",
        ],
        Intervention::Sigint { started_runs: 4 },
        &[],
    );
    let mut sibling_id = None;
    let recorded = fs::read_to_string(log).unwrap();
    let mut cut = recorded.len();
    let mut started = false;
    let mut busy = false;
    let mut offset = 0;
    for line in recorded.split_inclusive('\n') {
        let row: Value = serde_json::from_str(line).unwrap();
        let line_start = offset;
        offset += line.len();
        let Some(payload) = row["payload"].as_str() else {
            continue;
        };
        let event: Value = serde_json::from_str(payload).unwrap();
        let body = &event["body"];
        if row["origin"] == "step" && row["target"].is_null() && event["from"] == "mag" {
            match body["kind"].as_str() {
                Some("mag.run_started") if body["run_name"] == "unfinished-witness" => {
                    started = true;
                    sibling_id = body["run_id"].as_str().map(str::to_owned);
                }
                Some("mag.actor_busy")
                    if body["id"] == "hold" && body["run_id"].as_str() == sibling_id.as_deref() =>
                {
                    busy = true
                }
                Some("mag.run_result" | "mag.run_complete")
                    if body["run_id"].as_str() == sibling_id.as_deref() =>
                {
                    cut = line_start;
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(
        started && busy,
        "the recorder must witness the unfinished sibling run"
    );
    let sibling_id = sibling_id.expect("unfinished handle");
    assert_ne!(sibling_id, run_id);
    // Use the exact recorder prefix before any shutdown disposition for the sibling.
    let bytes = recorded.as_bytes()[..cut].to_vec();
    fs::remove_dir_all(&live_dir).unwrap();

    let prompt = format!("Inspect terminal witness {run_id} {sibling_id}");
    for phase in ["framed", "cold"] {
        let dir = stage();
        if phase == "cold" {
            stage_provider_history_cold_import(&dir, true);
        }
        let log = dir.join(relative_log);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, &bytes).unwrap();
        let reopened = run(
            &dir,
            &[
                "--frontend",
                "cli",
                "--resume",
                session_id,
                "--prompt",
                &prompt,
            ],
        );
        assert_eq!(
            success(&reopened).trim(),
            "terminal witness queried",
            "{phase} readiness or continuation"
        );
        let actual = sample(&dir, "handle.json");
        let listing = sample(&dir, "listing.json");
        let await_reply = sample(&dir, "await.json");
        let terminate = sample(&dir, "terminate.json");
        assert_eq!(
            await_reply,
            "[tool error] mag-await[await_run_unknown]: no lead-dispatched run is known for this handle",
            "{phase}: {await_reply}"
        );
        assert_eq!(terminate["canceled"], false, "{phase}: {terminate}");
        assert_eq!(
            terminate["status"], "await_run_unknown",
            "{phase}: {terminate}"
        );
        let sibling = sample(&dir, "unfinished-status.json");
        assert_eq!(sibling["run_id"], sibling_id);
        assert_eq!(sibling["active"], false);
        assert_eq!(sibling["status"], "await_run_unknown");
        assert!(sibling.get("run").is_none());
        assert_eq!(sample(&dir, "unfinished-await.json"), await_reply);
        let sibling_control = sample(&dir, "unfinished-terminate.json");
        assert_eq!(sibling_control["canceled"], false);
        assert_eq!(sibling_control["status"], "await_run_unknown");
        assert_eq!(actual["run_id"], run_id, "{phase}: fresh targeted response");
        assert_eq!(actual["active"], false, "{phase}: old run became active");
        assert!(
            listing["active"] == serde_json::json!({})
                || listing["active"] == serde_json::json!([]),
            "{phase}: {listing}"
        );
        let current = fs::read(&log).unwrap();
        let appended = std::str::from_utf8(
            current
                .strip_prefix(bytes.as_slice())
                .expect("recorder preserves input prefix"),
        )
        .unwrap();
        let mut fresh_calls = Vec::new();
        for row in appended.lines() {
            let row: Value = serde_json::from_str(row).unwrap();
            let event: Value = serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
            let body = &event["body"];
            let kind = body["kind"].as_str().unwrap_or_default();
            if kind == "lead-workflow.tool.invoke" {
                fresh_calls.push(body["name"].as_str().unwrap().to_owned());
            }
            if kind.starts_with("mag.") {
                assert_ne!(
                    body["run_id"], sibling_id,
                    "{phase}: unfinished kernel traffic: {event}"
                );
                assert_ne!(
                    body["run_id"], run_id,
                    "{phase}: old kernel traffic: {event}"
                );
            }
            // The journal keeps the boot prefix, which holds executor
            // instruction discovery's git_worktree_root lookups.
            let lookup = body["operation"] == "git_worktree_root"
                || body["capability"] == "git_worktree_root";
            assert!(
                lookup
                    || !matches!(
                        kind,
                        "action.request" | "mag.resume_actor" | "mag.deferred_reply"
                    ) && !kind.ends_with(".capability.invoke")
                        && body["input_cause"] != "internal_async_completion"
                        && body["message"]["input_cause"] != "internal_async_completion",
                "{phase}: replayed effect: {event}"
            );
            assert!(
                !(kind == "mag.execute" && event["from"] == "lead-workflow"),
                "{phase}: reissued workflow: {event}"
            );
        }
        assert_eq!(
            fresh_calls,
            [
                "mag-status",
                "mag-status",
                "mag-await",
                "mag-terminate",
                "mag-status",
                "mag-await",
                "mag-terminate"
            ],
            "{phase}: fresh gate-authorized calls"
        );
        let recent = listing["recent"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| {
                assert_eq!(listing["recent"], serde_json::json!({}));
                &[]
            })
            .iter()
            .map(metadata)
            .collect::<Vec<_>>();
        assert_eq!(
            metadata(&actual["run"]),
            expected_metadata,
            "{phase}: handle"
        );
        assert_eq!(
            recent.as_slice(),
            std::slice::from_ref(&expected_metadata),
            "{phase}: recent"
        );
        for summary in [&actual["run"], &listing["recent"][0]] {
            let fields = summary.as_object().unwrap();
            assert_eq!(fields.len(), 6, "{phase}: only authorized metadata");
            assert_eq!(
                summary["terminal_status"], "completed",
                "{phase}: disposition"
            );
            assert_eq!(
                summary["logical_nodes"], expected_logical,
                "{phase}: authored paths, outcomes and display counts"
            );
            for private in ["nodes", "result", "error", "cancel_reason", "output_path"] {
                assert!(
                    summary.get(private).is_none(),
                    "{phase}: unexpected {private}"
                );
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
