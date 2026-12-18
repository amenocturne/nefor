use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn active_target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || repo_root().join("target"),
        |target| {
            let target = PathBuf::from(target);
            if target.is_absolute() {
                target
            } else {
                // Cargo runs an integration test with the package directory as
                // CWD, after resolving the caller's relative target from the
                // workspace root used for this repository's command surface.
                repo_root().join(target)
            }
        },
    )
}

fn binary_path(target_dir: &Path, binary: &str) -> PathBuf {
    target_dir
        .join("debug")
        .join(format!("{binary}{}", std::env::consts::EXE_SUFFIX))
}

pub(crate) fn require_prepared_binaries(
    test_target: &str,
    names: &[&'static str],
) -> HashMap<&'static str, PathBuf> {
    let target_dir = active_target_dir();
    let binaries: HashMap<_, _> = names
        .iter()
        .map(|name| (*name, binary_path(&target_dir, name)))
        .collect();
    let mut missing: Vec<_> = binaries
        .iter()
        .filter(|(_, path)| !path.is_file())
        .map(|(name, path)| format!("{name} ({})", path.display()))
        .collect();
    missing.sort();

    assert!(
        missing.is_empty(),
        "{test_target} requires prepared runtime binaries in the active Cargo target. Missing: {}. Run `just prepare mag-e2e` with the same CARGO_TARGET_DIR, then retry the test.",
        missing.join(", ")
    );

    let paths: Vec<_> = binaries.values().cloned().collect();
    nefor_cargo_test_harness::verify_paths(&paths).unwrap_or_else(|error| {
        panic!(
            "{test_target} requires strictly signed runtime binaries in {}: {error}. Run `just prepare mag-e2e` with the same CARGO_TARGET_DIR, then retry the test.",
            target_dir.display()
        )
    });
    binaries
}

/// MAG and the tool-gate read `{"from": <sender>, "body": <message>}` lines
/// and write each message body as its own line, after a first
/// `{"ready":true}` line. The provider plugins these tests run next to them
/// still speak NCP: every line is a `type`-tagged envelope, the first one is a
/// `ready` system message the reader answers with `ready_ok`, and the lines
/// they read carry `from` and `ts` stamps.
// Each test target uses a different subset of these.
#[allow(dead_code)]
pub(crate) mod wire {
    use serde_json::{json, Map, Value};

    /// A fixed, well-formed stamp: the NCP peers check only its shape.
    const TS: &str = "2026-01-01T00:00:00.000Z";

    /// One input line for MAG or the tool-gate.
    pub(crate) fn mag_line(from: &str, body: Map<String, Value>) -> String {
        json!({"from": from, "body": body}).to_string()
    }

    /// One NCP event line for a provider.
    pub(crate) fn ncp_event(from: &str, body: Map<String, Value>) -> String {
        json!({"type": "event", "from": from, "ts": TS, "body": body}).to_string()
    }

    /// The NCP reply to a peer's `ready` system message.
    pub(crate) fn ncp_ready_ok() -> String {
        json!({"type": "system", "from": "test-composition", "ts": TS, "body": {"kind": "ready_ok"}})
            .to_string()
    }

    /// Whether `line` is an NCP peer's `ready` system message.
    pub(crate) fn is_ncp_ready(line: &str) -> bool {
        let value: Value = serde_json::from_str(line).expect("parse NCP line");
        value["type"] == "system" && value["body"]["kind"] == "ready"
    }

    /// The message body of an output line from either side. A MAG line is the
    /// body itself and carries `kind`; an NCP envelope has `type` and no
    /// top-level `kind`, and yields its event body, or `None` for a system
    /// message.
    pub(crate) fn message_body(line: &str) -> Option<Map<String, Value>> {
        let Value::Object(mut line) = serde_json::from_str(line).expect("parse output line") else {
            panic!("output line is not an object");
        };
        if line.contains_key("kind") {
            return Some(line);
        }
        match line.get("type").and_then(Value::as_str) {
            None => Some(line),
            Some("event") => match line.remove("body") {
                Some(Value::Object(body)) => Some(body),
                other => panic!("NCP event without an object body: {other:?}"),
            },
            Some(_) => None,
        }
    }
}
