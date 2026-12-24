use crate::*;
use serde_json::json;
use std::{fs, path::Path};

use crate::tools::write_preparations::WritePreparations;
use std::time::Duration;

const TEST_WAIT: Duration = Duration::from_secs(20);

/// Runs a test with one thread for file work, so that it can keep it busy.
fn with_one_worker(test: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(test);
}

/// Keeps that thread busy until the returned sender is used or dropped.
async fn hold_worker() -> std::sync::mpsc::Sender<()> {
    let (started, waiting) = oneshot::channel();
    let (release, held) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || {
        started.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(60));
    });
    waiting.await.unwrap();
    release
}

struct Backend {
    input: mpsc::Sender<io::Result<Line>>,
    output: mpsc::Receiver<Line>,
    task: tokio::task::JoinHandle<io::Result<()>>,
}

impl Backend {
    fn new() -> Self {
        let writes = WritePreparations::default();
        let (input, mut envelopes) = mpsc::channel(8);
        let (out, output) = mpsc::channel(8);
        let task = tokio::spawn(async move { dispatch(&out, &mut envelopes, Some(writes)).await });
        Self {
            input,
            output,
            task,
        }
    }

    async fn send(&self, line: Value) {
        self.input
            .send(Ok(line.as_object().unwrap().clone()))
            .await
            .unwrap();
    }

    async fn request(&mut self, line: Value) -> Value {
        let id = line["id"].clone();
        self.send(line).await;
        self.receive(id).await
    }

    async fn receive(&mut self, id: Value) -> Value {
        let response = tokio::time::timeout(TEST_WAIT, self.output.recv())
            .await
            .unwrap()
            .unwrap();
        let response = Value::Object(response);
        assert_eq!(response["id"], id);
        response
    }

    async fn ingress_barrier(&mut self) {
        let reply = self
            .request(json!({"id":"barrier", "operation":"write_file"}))
            .await;
        assert!(reply["error"].is_string());
    }

    async fn prepare(&mut self, cwd: &Path, id: &str, args: Value) -> Value {
        self.request(json!({"id":id, "operation":"write.prepare", "cwd":cwd, "args":args}))
            .await
    }

    async fn execute(&mut self, id: &str, handle: Option<&Value>, args: Value) -> Value {
        let mut line = json!({"id":id, "operation":"write.execute", "args":args});
        if let Some(handle) = handle {
            line["handle"] = handle.clone();
        }
        self.request(line).await
    }

    async fn finish(self) {
        drop(self.input);
        self.task.await.unwrap().unwrap();
    }
}

#[test]
fn discard_while_prepare_is_blocked_releases_late_pins() {
    with_one_worker(async {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let args = json!({"path":"leaf", "new_string":"untouched"});
        let release = hold_worker().await;
        let mut backend = Backend::new();
        backend
            .send(json!({"id":"late", "operation":"write.prepare", "cwd":cwd, "args":args}))
            .await;
        backend.ingress_barrier().await;
        backend
            .send(json!({"id":"late", "operation":"write.discard"}))
            .await;
        backend.ingress_barrier().await;
        release.send(()).unwrap();
        assert!(backend.prepare(cwd, "later", args.clone()).await["output"].is_object());
        assert!(backend.prepare(cwd, "late", args).await["output"].is_object());
        assert!(!cwd.join("leaf").exists());
        backend.finish().await;
    });
}

#[test]
fn admitted_writes_stay_in_order_while_discard_and_control_progress() {
    with_one_worker(async {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let leaf = cwd.join("leaf");
        fs::write(&leaf, "start").unwrap();
        let first = json!({"path":"leaf", "old_string":"start", "new_string":"mid"});
        let second = json!({"path":"leaf", "old_string":"mid", "new_string":"done"});
        let mut backend = Backend::new();
        let a = backend.prepare(cwd, "first", first.clone()).await;
        let b = backend.prepare(cwd, "second", second.clone()).await;
        let release = hold_worker().await;
        let a = json!({"id":"first", "operation":"write.execute", "handle":a["output"]["handle"], "args":first});
        backend.send(a.clone()).await;
        backend.ingress_barrier().await;
        backend.send(json!({"id":"second", "operation":"write.execute", "handle":b["output"]["handle"], "args":second})).await;
        backend.send(a).await;
        for id in ["first", "second"] {
            backend
                .send(json!({"id":id, "operation":"write.discard"}))
                .await;
        }
        backend.ingress_barrier().await;
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "start");
        release.send(()).unwrap();
        for id in ["first", "second"] {
            assert!(backend.receive(json!(id)).await["output"].is_string());
        }
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "done");
        backend.finish().await;
    });
}

#[test]
fn writer_loss_does_not_wait_for_the_blocked_native_worker() {
    with_one_worker(async {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let release = hold_worker().await;
        let mut backend = Backend::new();
        backend.send(json!({"id":"slow", "operation":"write.prepare", "cwd":cwd, "args":{"path":"leaf","new_string":"unused"}})).await;
        backend.ingress_barrier().await;
        drop(backend.output);
        assert!(matches!(
            tokio::time::timeout(TEST_WAIT, backend.task)
                .await
                .unwrap()
                .unwrap(),
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe
        ));
        release.send(()).unwrap();
        assert!(!cwd.join("leaf").exists());
    });
}

#[test]
fn stdin_eof_does_not_wait_for_a_blocked_prepare() {
    with_one_worker(async {
        let dir = tempfile::tempdir().unwrap();
        let release = hold_worker().await;
        let mut backend = Backend::new();
        backend.send(json!({"id":"slow", "operation":"write.prepare", "cwd":dir.path(), "args":{"path":"leaf","new_string":"unused"}})).await;
        backend.ingress_barrier().await;
        drop(backend.input);
        tokio::time::timeout(TEST_WAIT, backend.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        release.send(()).unwrap();
        assert!(!dir.path().join("leaf").exists());
    });
}

#[test]
fn stdin_eof_lets_a_started_write_finish() {
    with_one_worker(async {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let leaf = cwd.join("leaf");
        fs::write(&leaf, "start").unwrap();
        let args = json!({"path":"leaf", "old_string":"start", "new_string":"done"});
        let mut backend = Backend::new();
        let prepared = backend.prepare(cwd, "slow", args.clone()).await;
        let release = hold_worker().await;
        backend.send(json!({"id":"slow", "operation":"write.execute", "handle":prepared["output"]["handle"], "args":args})).await;
        backend.ingress_barrier().await;
        let Backend {
            input,
            mut output,
            task,
        } = backend;
        drop(input);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!task.is_finished(), "quit must wait for the started write");
        release.send(()).unwrap();
        let reply = tokio::time::timeout(TEST_WAIT, output.recv())
            .await
            .unwrap()
            .unwrap();
        let reply = Value::Object(reply);
        assert_eq!(reply["id"], "slow");
        assert!(reply["output"].is_string(), "{reply}");
        tokio::time::timeout(TEST_WAIT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "done");
    });
}

#[tokio::test]
async fn private_prepare_edits_content_and_consumes_once_without_raw_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    let mut backend = Backend::new();
    let leaf = cwd.join("leaf");
    let original = json!({"path":"leaf", "new_string":"original"});
    let edited = json!({"path":"leaf", "new_string":"edited"});
    let raw = backend.request(json!({"id":"raw", "operation":"write_file", "args":{"path":leaf, "new_string":"bypass"}})).await;
    assert!(raw["error"]
        .as_str()
        .unwrap()
        .contains("requires a prepared write"));
    let prepared = backend.prepare(&cwd, "assessment", original).await;
    assert_eq!(prepared["output"]["resolved"], json!(leaf));
    let handle = &prepared["output"]["handle"];
    assert!(handle.is_string());
    assert!(!leaf.exists());
    let reply = backend
        .execute("assessment", Some(handle), edited.clone())
        .await;
    assert_eq!(reply["output"], "wrote 6 bytes to leaf");
    assert_eq!(fs::read(&leaf).unwrap(), b"edited");
    fs::write(&leaf, "after").unwrap();
    assert!(backend.execute("assessment", Some(handle), edited).await["error"].is_string());
    assert_eq!(fs::read(&leaf).unwrap(), b"after");
    backend.finish().await;
}

#[tokio::test]
async fn absent_wrong_discarded_and_previous_instance_handles_are_inert() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let mut backend = Backend::new();
    let args = json!({"path":"leaf", "new_string":"no"});
    let a = backend.prepare(cwd, "a", args.clone()).await;
    let b = backend.prepare(cwd, "b", args.clone()).await;
    let ah = &a["output"]["handle"];
    let bh = &b["output"]["handle"];
    assert!(ah.is_string() && bh.is_string());
    assert!(backend.prepare(cwd, "b", args.clone()).await["error"].is_string());
    assert!(backend.execute("outer-a", Some(ah), args.clone()).await["error"].is_string());
    assert!(backend.execute("a", Some(bh), args.clone()).await["error"].is_string());
    assert!(backend.execute("a", Some(ah), args.clone()).await["error"].is_string());
    assert!(backend.execute("b", None, args.clone()).await["error"].is_string());
    let c = backend.prepare(cwd, "c", args.clone()).await;
    assert!(c["output"]["handle"].is_string());
    for _ in 0..2 {
        backend
            .send(json!({"id":"c", "operation":"write.discard"}))
            .await;
    }
    assert!(backend
        .execute("c", Some(&c["output"]["handle"]), args.clone())
        .await["error"]
        .is_string());
    backend.finish().await;
    let mut successor = Backend::new();
    let next = successor.prepare(cwd, "a", args.clone()).await;
    assert!(next["output"]["handle"].is_string());
    assert!(successor.execute("a", Some(ah), args).await["error"].is_string());
    assert!(!cwd.join("leaf").exists());
    successor.finish().await;
}

#[tokio::test]
async fn edited_destination_or_operation_and_retargeted_alias_do_not_write() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let mut backend = Backend::new();
    let args = json!({"path":"alias", "new_string":"replacement"});
    fs::write(cwd.join("leaf"), "first").unwrap();
    fs::write(cwd.join("other"), "second").unwrap();
    symlink("leaf", cwd.join("alias")).unwrap();
    for (case, edited, reason) in [
        (
            "path",
            json!({"path":"other","new_string":"bad"}),
            "destination",
        ),
        (
            "operation",
            json!({"path":"alias","old_string":"first","new_string":"bad"}),
            "operation",
        ),
    ] {
        let prepared = backend.prepare(cwd, case, args.clone()).await;
        let reply = backend
            .execute(case, Some(&prepared["output"]["handle"]), edited)
            .await;
        assert!(reply["error"].as_str().unwrap().contains(reason));
    }
    let prepared = backend.prepare(cwd, "retarget", args.clone()).await;
    fs::remove_file(cwd.join("alias")).unwrap();
    symlink("other", cwd.join("alias")).unwrap();
    assert!(backend
        .execute("retarget", Some(&prepared["output"]["handle"]), args)
        .await["error"]
        .is_string());
    assert_eq!(fs::read(cwd.join("leaf")).unwrap(), b"first");
    assert_eq!(fs::read(cwd.join("other")).unwrap(), b"second");
    backend.finish().await;
}
