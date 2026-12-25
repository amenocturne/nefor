//! Compiling for others: `mag.load`, and `mag.build` with its cache.

use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::graph::{delta, worker, workers};
use crate::graphs::{mag, one_worker};
use crate::program::{Event, Mag};
use crate::protocol::close;

/// A directory with a `main.mag` that has this artifact.
fn project_of(artifact: &Value) -> TempDir {
    let project = project("artifact(read_json(\"artifact.json\"))");
    write_artifact(&project, artifact);
    project
}

fn project(source: &str) -> TempDir {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("mag.toml"), "version = 1\n").unwrap();
    std::fs::write(project.path().join("main.mag"), source).unwrap();
    project
}

fn write_artifact(project: &TempDir, artifact: &Value) {
    std::fs::write(project.path().join("artifact.json"), artifact.to_string()).unwrap();
}

fn load(mag: &Mag, project: &TempDir, fields: Value) -> Event {
    let mut request =
        json!({"kind": "mag.load", "source_dir": project.path(), "entry": "main.mag"});
    request
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    mag.compile(request)
}

fn build(mag: &Mag, project: &TempDir, cache: &Path, no_cache: bool) -> Event {
    mag.compile(
        json!({"kind": "mag.build", "project_root": project.path(), "entry": "main.mag",
        "cache_dir": cache, "no_cache": no_cache}),
    )
}

fn error(answer: &Event) -> &str {
    assert_eq!(answer["kind"], "mag.error", "{answer:?}");
    answer["message"].as_str().unwrap()
}

#[test]
fn a_loaded_workflow_comes_with_the_node_types() {
    let mag = mag();
    let change = delta(&[worker("agent")], &[], &[], &[]);
    for artifact in [one_worker(), change] {
        let loaded = load(&mag, &project_of(&artifact), json!({}));
        assert_eq!(loaded["kind"], "mag.loaded");
        assert_eq!(loaded["artifact"], artifact);
        assert!(loaded["hash"].as_str().unwrap().starts_with("sha256:"));
        for field in ["factories", "factory_contracts", "factory_approvals"] {
            assert_eq!(loaded[field], mag.hello[field]);
        }
        assert!(!loaded.contains_key("build"));
    }
}

#[test]
fn a_workflow_that_cannot_run_is_not_loaded() {
    let mag = mag();
    let mut wrong = one_worker();
    wrong["program"]["initial"]["actors"][0]["factory"] = json!("nefor.factory.nobody");
    assert!(error(&load(&mag, &project_of(&wrong), json!({}))).contains("nobody"));
    let mut other = one_worker();
    other["kind"] = json!("poem");
    for artifact in [json!({}), json!([1]), other] {
        assert!(error(&load(&mag, &project_of(&artifact), json!({}))).contains("envelope"));
    }
    let nonsense = load(&mag, &project("let = 1"), json!({}));
    assert!(!error(&nonsense).is_empty());
    assert_eq!(nonsense["diagnostic"]["source"], "let = 1", "{nonsense:?}");
    for missing in ["source_dir", "entry"] {
        let answer = load(&mag, &project_of(&one_worker()), json!({missing: null}));
        assert!(error(&answer).contains(missing));
    }
}

#[test]
fn modules_come_from_the_roots_asked_for() {
    let mag = mag();
    let main = "import words.{word}\nartifact(read_json(word))";
    let project = project(main);
    write_artifact(&project, &one_worker());
    let write_module = |directory: &Path| {
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(directory.join("words.mag"), "let word = \"artifact.json\"").unwrap();
    };
    let elsewhere = tempfile::tempdir().unwrap();
    write_module(&elsewhere.path().join("lib"));
    write_module(&project.path().join("inside"));
    let loads = |roots: Value| {
        let answer = load(&mag, &project, json!({"module_roots": roots}));
        answer["kind"] == "mag.loaded"
    };
    assert!(loads(json!(["inside"])));
    assert!(loads(json!([elsewhere.path().join("lib")])));
    assert!(!loads(json!([])));
    let up = Path::new("..")
        .join(elsewhere.path().file_name().unwrap())
        .join("lib");
    for wrong in [
        json!([up]),
        json!(["nowhere"]),
        json!([""]),
        json!([1]),
        json!("inside"),
    ] {
        let answer = load(&mag, &project, json!({"module_roots": wrong}));
        assert!(error(&answer).contains("module"), "{answer:?}");
    }
    assert_eq!(load(&mag, &project, json!({}))["kind"], "mag.error");
    write_module(project.path());
    assert_eq!(
        load(&mag, &project, json!({}))["kind"],
        "mag.loaded",
        "the source's own directory"
    );
}

#[test]
fn a_kept_program_can_run_by_its_hash() {
    let mag = mag();
    let whole = load(&mag, &project_of(&one_worker()), json!({}));
    let kept = load(&mag, &project_of(&one_worker()), json!({"keep": true}));
    assert_eq!(
        json!(kept),
        json!({"kind": "mag.loaded", "in_reply_to": "compile", "hash": whole["hash"]})
    );
    let run = |request: Value| {
        let mut request = request;
        for (field, value) in [("kind", "mag.execute"), ("id", "run"), ("session_id", "s")] {
            request[field] = json!(value);
        }
        mag.tell("test", &request)[0].clone()
    };
    assert_eq!(
        run(json!({"kept": kept["hash"]}))["kind"],
        "mag.run_started"
    );
    let unknown = run(json!({"kept": "sha256:0"}));
    assert!(error(&unknown).contains("sha256:0"));
    error(&run(
        json!({"kept": kept["hash"], "artifact": one_worker()}),
    ));
    error(&run(json!({})));
    let change = project_of(&delta(&[], &[], &[], &[]));
    assert!(error(&load(&mag, &change, json!({"keep": true}))).contains("program"));
}

#[test]
fn a_build_comes_from_the_cache_the_second_time() {
    let mag = mag();
    let project = project_of(&one_worker());
    let cache = tempfile::tempdir().unwrap();
    let status = |no_cache| {
        let built = build(&mag, &project, cache.path(), no_cache);
        assert_eq!(built["artifact"], one_worker(), "{built:?}");
        built["build"]["status"].clone()
    };
    assert_eq!(
        [status(false), status(false), status(true)],
        ["miss", "hit", "bypass"]
    );
    spoil(cache.path());
    assert_eq!(status(false), "miss");
    write_artifact(&project, &json!({}));
    for _ in 0..2 {
        error(&build(&mag, &project, cache.path(), false));
    }
}

fn spoil(directory: &Path) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            spoil(&path);
        } else {
            std::fs::write(path, "{").unwrap();
        }
    }
}

/// What the cache has was checked for the node types of then.
#[test]
fn a_build_from_the_cache_is_checked_for_the_node_types_of_now() {
    let project = project_of(&one_worker());
    let cache = tempfile::tempdir().unwrap();
    let mut renamed = workers();
    renamed[0]["identity"] = json!("test.worker");
    let without = Mag::with(&renamed, &[]);
    for _ in 0..2 {
        let answer = build(&without, &project, cache.path(), false);
        assert!(error(&answer).contains("nefor.factory.worker"));
    }
}

#[test]
fn a_build_names_its_project_and_its_cache_in_full() {
    let mag = mag();
    let project = project_of(&one_worker());
    let cache = tempfile::tempdir().unwrap();
    let good = json!({"kind": "mag.build", "project_root": project.path(), "entry": "main.mag",
        "cache_dir": cache.path()});
    for (field, wrong) in [
        ("project_root", "relative"),
        ("cache_dir", "relative"),
        ("entry", ""),
        ("entry", "../main.mag"),
        ("entry", "/main.mag"),
    ] {
        let mut request = good.clone();
        request[field] = json!(wrong);
        assert!(error(&mag.compile(request)).starts_with("mag.build"));
    }
    for field in ["project_root", "cache_dir", "entry"] {
        let mut request = good.clone();
        request.as_object_mut().unwrap().remove(field);
        assert!(error(&mag.compile(request)).contains(field));
    }
    let mut empty_root = good.clone();
    empty_root["module_roots"] = json!([""]);
    assert!(error(&mag.compile(empty_root)).contains("module_roots"));
    assert_eq!(mag.compile(good)["build"]["status"], "miss");
}

/// The JSON of a type can be deeper than most readers of JSON go.
#[test]
fn a_deep_type_comes_through_the_cache() {
    let mag = mag();
    let deep = (0..140).fold("Int".to_owned(), |ty, _| format!("List<{ty}>"));
    let project = project(&format!(
        r#"type ActorId {{id: String}}
type Endpoint = ActorEndpoint(ActorId)
type Port {{endpoint: Endpoint, `type`: TypeDescriptor, type_id: SemanticTypeId, wire: String}}
type Leaf {{port: Port, steps: List<String>}}
type Flow {{steps: List<String>}}
type StoredBoundary {{`type`: TypeDescriptor, type_id: SemanticTypeId, leaves: List<Leaf>, through: List<Flow>}}
type Boundary {{from: StoredBoundary}}
type Initial {{types: Map<String, TypeDescriptor>, actors: List<String>, routes: List<String>, messages: List<String>, nodes: List<String>, kills: List<String>, result: Boundary}}
type Program {{initial: Initial, operations: List<String>}}
type Envelope {{format: String, version: Int, kind: String, program: Program}}
artifact(Envelope {{
  format: "nefor.mag",
  version: 4,
  kind: "program",
  program: Program {{
    initial: Initial {{
      types: (__map_empty(type_tag<String>()): Map<String, TypeDescriptor>),
      actors: ([]: List<String>),
      routes: ([]: List<String>),
      messages: ([]: List<String>),
      nodes: ([]: List<String>),
      kills: ([]: List<String>),
      result: Boundary {{from: StoredBoundary {{`type`: type_evidence(type_tag<{deep}>()), type_id: type_id(type_evidence(type_tag<{deep}>())), leaves: ([]: List<Leaf>), through: ([]: List<Flow>)}}}},
    }},
    operations: ([]: List<String>),
  }},
}})"#
    ));
    let cache = tempfile::tempdir().unwrap();
    let [miss, hit] = [(); 2].map(|()| build(&mag, &project, cache.path(), false));
    assert_eq!(
        (&miss["build"]["status"], &hit["build"]["status"]),
        (&json!("miss"), &json!("hit"))
    );
    assert_eq!(
        (&miss["kind"], &miss["hash"]),
        (&json!("mag.loaded"), &hit["hash"])
    );
    assert!(serde_json::from_str::<Value>(&hit["artifact"].to_string()).is_err());
}

#[test]
fn requests_are_answered_in_turn() {
    let mag = mag();
    let project = project_of(&one_worker());
    for id in ["a", "b", "c"] {
        mag.send("test", &json!({"kind": "mag.load", "id": id, "source_dir": project.path(), "entry": "main.mag"}));
    }
    let answers = std::iter::from_fn(|| Some(mag.next()["in_reply_to"].clone()));
    assert_eq!(answers.take(3).collect::<Vec<_>>(), ["a", "b", "c"]);
}

/// Nobody is there to hear them.
#[test]
fn the_end_of_the_input_ends_unfinished_builds() {
    let mag = mag();
    let slow =
        "let list: fn(Int) -> List<Int> = |n| => if n == 0 {[0]} else {concat([n], list(n - 1))}\n";
    let project = project(&format!("{slow}artifact(length(list(1000000)))"));
    let cache = project.path().join("cache");
    mag.send(
        "test",
        &json!({"kind": "mag.build", "id": "slow", "project_root": project.path(),
        "entry": "main.mag", "cache_dir": cache}),
    );
    let (last, ended_well) = close(mag);
    assert!(ended_well);
    assert_eq!(
        json!(last),
        json!([{"kind": "mag.goodbye", "reason": "stream closed"}])
    );
}
