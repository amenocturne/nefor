//! Compiling for others: `mag.load`, and `mag.build` with its cache.

use std::fs::OpenOptions;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::graph::workers;
use crate::graphs::{mag, one_worker};
use crate::program::{example_nodes, module_roots, Event, Mag};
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
fn a_loaded_workflow_comes_with_what_its_nodes_may_do() {
    let mag = mag();
    let loaded = load(&mag, &project_of(&one_worker()), json!({}));
    assert_eq!(loaded["kind"], "mag.loaded");
    assert_eq!(loaded["artifact"], one_worker());
    assert!(loaded["hash"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(loaded["factory_approvals"], mag.hello["factory_approvals"]);
    assert!(!loaded.contains_key("build"));
    assert!(!loaded.contains_key("preview"));
}

#[test]
fn a_preview_from_the_library_returns_an_executable_program() {
    let mag = Mag::with(&example_nodes(), &[]);
    let dir = project(
        r#"import nefor.preview.{preview}
import nefor.workflow.{source}
preview(source("seed", 7), [])"#,
    );
    let loaded = load(&mag, &dir, json!({"module_roots": module_roots()}));
    assert_eq!(loaded["kind"], "mag.loaded", "{loaded:?}");
    assert_eq!(loaded["preview"], json!(["start → seed", "seed → result"]));
    mag.start("run", &loaded["artifact"]);
    assert_eq!(mag.result("run")["value"], 7);
}

#[test]
fn preview_text_never_changes_the_program_or_its_hash() {
    let mag = mag();
    let plain = load(&mag, &project_of(&one_worker()), json!({}));
    let wrapped = json!({"executable": one_worker(), "preview": ["no workers"]});
    let dir = project_of(&wrapped);
    let cache = tempfile::tempdir().unwrap();
    let check = |mut answer: Event| {
        assert_eq!(answer.remove("preview"), Some(json!(["no workers"])));
        assert_eq!(answer, plain);
    };
    check(load(&mag, &dir, json!({})));
    for status in ["miss", "hit"] {
        let mut built = build(&mag, &dir, cache.path(), false);
        assert_eq!(built.remove("build").unwrap()["status"], status);
        check(built);
    }
    let kept = load(&mag, &dir, json!({"keep": true}));
    assert_eq!(kept["hash"], plain["hash"]);
    assert!(!kept.contains_key("artifact") && !kept.contains_key("preview"));
    assert!(mag.execute("test", "raw", &wrapped, json!({})).is_err());
}

#[test]
fn a_preview_needs_both_valid_text_and_a_checked_program() {
    let mag = mag();
    for invalid in [
        json!({"executable": one_worker()}),
        json!({"preview": []}),
        json!({"executable": one_worker(), "preview": [42]}),
        json!({"executable": one_worker(), "preview": [], "extra": true}),
    ] {
        assert!(error(&load(&mag, &project_of(&invalid), json!({}))).contains("preview"));
    }
    let mut wrong = one_worker();
    wrong["program"]["actors"][0]["factory"] = json!("nefor.factory.nobody");
    let dir = project_of(&json!({"executable": wrong, "preview": ["valid"]}));
    assert!(error(&load(&mag, &dir, json!({}))).contains("nobody"));
}

#[test]
fn a_workflow_that_cannot_run_is_not_loaded() {
    let mag = mag();
    let mut wrong = one_worker();
    wrong["program"]["actors"][0]["factory"] = json!("nefor.factory.nobody");
    assert!(error(&load(&mag, &project_of(&wrong), json!({}))).contains("nobody"));
    let mut other = one_worker();
    other["format"] = json!("poem");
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

#[test]
fn a_program_reads_what_the_request_gives_it() {
    let mag = mag();
    let project = project(r#"artifact(read_json(host_input("file", type_tag<String>())))"#);
    write_artifact(&project, &one_worker());
    let given = json!({"inputs": {"file": "artifact.json", "nobody asks for this": 1}});
    assert_eq!(load(&mag, &project, given)["kind"], "mag.loaded");
    for (inputs, problem) in [
        (json!({}), r#"host input "file" is not present"#),
        (json!({"inputs": {"file": 1}}), r#"host input "file""#),
        (json!({"inputs": ["file"]}), "inputs must be an object"),
    ] {
        let answer = load(&mag, &project, inputs);
        assert!(error(&answer).contains(problem), "{answer:?}");
    }
}

#[test]
fn a_program_is_compiled_again_when_an_input_changes() {
    let mag = mag();
    let project = project(
        "let limit = host_input(\"limit\", type_tag<Int>())\nartifact(read_json(\"artifact.json\"))",
    );
    write_artifact(&project, &one_worker());
    let cache = tempfile::tempdir().unwrap();
    let status = |limit: u32| {
        let built = mag.compile(
            json!({"kind": "mag.build", "project_root": project.path(), "entry": "main.mag",
            "cache_dir": cache.path(), "inputs": {"limit": limit}}),
        );
        built["build"]["status"].clone()
    };
    assert_eq!([1, 1, 2].map(status), ["miss", "hit", "miss"]);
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
type Program {{actors: List<String>, routes: List<String>, messages: List<String>, nodes: List<String>, operations: List<String>, result: StoredBoundary}}
type Envelope {{format: String, version: Int, program: Program}}
artifact(Envelope {{
  format: "nefor.mag",
  version: 6,
  program: Program {{
    actors: ([]: List<String>),
    routes: ([]: List<String>),
    messages: ([]: List<String>),
    nodes: ([]: List<String>),
    operations: ([]: List<String>),
    result: StoredBoundary {{`type`: type_evidence(type_tag<{deep}>()), type_id: type_id(type_evidence(type_tag<{deep}>())), leaves: ([]: List<Leaf>), through: ([]: List<Flow>)}},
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
    let project = project("");
    let main = project.path().join("main.mag");
    std::fs::remove_file(&main).unwrap();
    // The compiler waits for the text of the program for as long as the pipe is open.
    let made = Command::new("mkfifo").arg(&main).status().unwrap();
    assert!(made.success());
    mag.send(
        "test",
        &json!({"kind": "mag.build", "id": "waits", "project_root": project.path(),
        "entry": "main.mag", "cache_dir": project.path().join("cache")}),
    );
    // This waits until the compiler reads.
    let text = OpenOptions::new().write(true).open(&main).unwrap();
    let (last, ended_well) = close(mag);
    drop(text);
    assert!(ended_well);
    assert!(last.is_empty());
}

#[test]
fn the_compiler_answers_about_libraries_before_the_first_file() {
    let plugin = Mag::with(&example_nodes(), &[]);
    assert_eq!(plugin.hello["guide"], mag::GUIDE);
    let ask = |query: &str, target: &str| {
        plugin.compile(json!({"kind":"mag.inspect", "scope":"libraries",
            "module_roots": module_roots(), "query":query, "target":target}))
    };
    let declarations = ask("browse", "nefor");
    assert_eq!(declarations["kind"], "mag.inspected");
    assert!(declarations["answer"]
        .as_str()
        .unwrap()
        .contains("compile_graph"));
    let doc = ask("doc", "nefor.Node");
    assert!(doc["answer"].as_str().unwrap().contains("workflow_program"));
    assert_eq!(
        ask("source", "agents")["answer"],
        include_str!("../../../../examples/nefor-agent/mag/lib/agents.mag")
    );
    assert!(error(&ask("eval", "main.mag")).contains("workspace"));
    assert!(error(&ask("run", "main.mag")).contains("run"));
    assert!(error(&ask("source", "../secret")).contains("module"));
}

#[test]
fn inspecting_a_project_uses_its_libraries_and_inputs_without_building_or_running_it() {
    let plugin = Mag::with(&example_nodes(), &[]);
    let dir = project(
        r#"import agents.{AgentConfig}
import nefor.{read_only_tools}
import my.own.{answer}
let role = AgentConfig { system: "Review.", toolset: read_only_tools }
let count = host_input("answer_corrections", type_tag<Int>())
(count, answer, ())"#,
    );
    let root = dir.path();
    std::fs::write(
        root.join("mag.toml"),
        "version = 1\nmodule-roots = [\"extra\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("extra/my")).unwrap();
    let module = root.join("extra/my/own.mag");
    std::fs::write(&module, "let answer = 12").unwrap();
    let ask = |query: &str| {
        plugin.compile(json!({"kind":"mag.inspect", "scope":"project",
            "project_root":root, "module_roots":module_roots(), "inputs":crate::program::inputs(),
            "query":query, "target":"main.mag"}))
    };
    let checked = ask("type");
    assert_eq!(checked["kind"], "mag.inspected", "{checked:?}");
    assert!(checked["answer"].get("value").is_none());
    assert_eq!(
        checked["answer"]["bindings"][1],
        json!({"name":"count","type":"Int"})
    );
    assert_eq!(ask("eval")["answer"]["value"], json!([5, 12, null]));
    std::fs::write(&module, "let answer = 24").unwrap();
    assert_eq!(ask("eval")["answer"]["value"], json!([5, 24, null]));
    std::fs::write(root.join("main.mag"), "let =").unwrap();
    assert_eq!(ask("type")["diagnostic"]["source"], "let =");
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 3);
}

#[test]
fn inspecting_files_resolves_the_same_modules_as_loading_files() {
    let plugin = mag();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("words.mag"), "let answer = 12").unwrap();
    std::fs::write(root.join("probe.mag"), "import words.{answer}\nanswer").unwrap();
    let mut request = json!({"kind":"mag.inspect", "scope":"files", "source_dir":root,
        "query":"eval", "target":"probe.mag"});
    assert_eq!(plugin.compile(request.clone())["answer"]["value"], 12);
    request["module_roots"] = json!([".."]);
    assert!(error(&plugin.compile(request)).contains("escapes source_dir"));
}
