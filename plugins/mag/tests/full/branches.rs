//! Ways for each constructor of an enum.

use serde_json::{json, Value};

use crate::program::compile;
use crate::stage::Stage;

const NAMES: &str = r#"
import core.types.{Either, Option, Result}
import nefor.{&&&, >>>, Node, branch, compile_graph, discard, identity, on, otherwise, source, wrap}
type Setup = Created(Int) | AlreadyThere(String) | Broken(String) | Skipped
type Way = Number(Int) | Text(String) | Nothing | Other(Setup)
"#;

fn compiled(source: &str) -> Result<Value, String> {
    compile(&format!("{NAMES}{source}"))
}

/// Where the cases take this value of the enum `ty`.
fn way(ty: &str, value: &str, cases: &str) -> Value {
    let source = format!(
        r#"
let start: {ty} = {value}
compile_graph(source("start", start) >>> branch<{ty}, Way>("way", [{cases}]))"#
    );
    let host = Stage::new();
    host.start("run", &compiled(&source).unwrap());
    host.drain();
    host.result("run")["value"].clone()
}

#[test]
fn a_value_of_any_enum_goes_the_way_of_its_constructor() {
    let nothing = json!({"constructor": "Nothing", "value": null});
    let number = json!({"constructor": "Number", "value": 7});
    let text = json!({"constructor": "Text", "value": "a"});

    let setup = r#"on("Created", wrap<Int, Way>("Number")), on("AlreadyThere", wrap<String, Way>("Text")),
      on("Broken", wrap<String, Way>("Text")), on("Skipped", wrap<Unit, Way>("Nothing"))"#;
    assert_eq!(way("Setup", "Setup.Created(7)", setup), number);
    assert_eq!(way("Setup", r#"Setup.AlreadyThere("a")"#, setup), text);
    assert_eq!(way("Setup", "Setup.Skipped", setup), nothing);

    let option = r#"on("Some", wrap<Int, Way>("Number")), on("None", wrap<Unit, Way>("Nothing"))"#;
    assert_eq!(way("Option<Int>", "Option.Some(7)", option), number);
    assert_eq!(way("Option<Int>", "Option.None", option), nothing);

    let either = r#"on("Left", wrap<Int, Way>("Number")), on("Right", wrap<String, Way>("Text"))"#;
    assert_eq!(way("Either<Int, String>", "Either.Left(7)", either), number);
    let either_text = r#"Either.Right("a")"#;
    assert_eq!(way("Either<Int, String>", either_text, either), text);

    let result = r#"on("Ok", wrap<Int, Way>("Number")), on("Error", wrap<String, Way>("Text"))"#;
    assert_eq!(way("Result<String, Int>", "Result.Ok(7)", result), number);
}

#[test]
fn otherwise_takes_the_constructors_that_no_case_names_as_they_are() {
    let cases = r#"on("Created", wrap<Int, Way>("Number")), otherwise(wrap<Setup, Way>("Other"))"#;
    let created = way("Setup", "Setup.Created(7)", cases);
    assert_eq!(created, json!({"constructor": "Number", "value": 7}));
    for (value, constructor, held) in [
        (r#"Setup.Broken("a")"#, "Broken", json!("a")),
        ("Setup.Skipped", "Skipped", Value::Null),
    ] {
        let setup = json!({"constructor": constructor, "value": held});
        let other = json!({"constructor": "Other", "value": setup});
        assert_eq!(way("Setup", value, cases), other);
    }
}

#[test]
fn cases_that_do_not_fit_the_enum_do_not_compile() {
    const CREATED: &str = r#"on("Created", discard<Int>("a"))"#;
    const REST: &str = r#"otherwise(discard<Setup>("rest"))"#;
    let all = format!(
        r#"{CREATED}, on("AlreadyThere", discard<String>("b")), on("Broken", discard<String>("c")),
        on("Skipped", identity<Unit>("d"))"#
    );
    for (ty, cases, problem) in [
        ("Setup", CREATED, "<program>.Setup.Skipped has no case"),
        (
            "Setup",
            &format!(r#"on("Createdd", discard<Int>("a")), {REST}"#),
            "<program>.Setup has no constructor Createdd",
        ),
        (
            "Setup",
            &format!("{CREATED}, {CREATED}, {REST}"),
            "<program>.Setup.Created has several cases",
        ),
        (
            "Setup",
            &format!(r#"on("Broken", discard<Int>("a")), {REST}"#),
            "<program>.Setup.Broken gives String, but its node takes Int",
        ),
        (
            "Setup",
            &format!("{all}, {REST}"),
            "every constructor has a case, so otherwise gets nothing",
        ),
        (
            "Setup",
            &format!("{CREATED}, {REST}, {REST}"),
            "otherwise is there several times",
        ),
        ("Int", CREATED, "Int is not an enum"),
    ] {
        let source = format!(r#"artifact(branch<{ty}, Unit>("way", [{cases}]))"#);
        let error = compiled(&source).unwrap_err();
        let problem = format!("branch way: {problem}");
        assert!(error.contains(&problem), "{problem}: {error}");
    }
}

/// Both cases give a pair to the same place. The halves of one must not wait for those of
/// the other.
#[test]
fn pairs_for_different_constructors_are_apart() {
    let program = compiled(
        r#"
type Pair = Both((Int, Int)) | Neither((Int, Int))
let pair: fn(String) -> Node<Int, (Int, Int)> = |id| =>
  identity<Int>(str(id, "-left")) &&& identity<Int>(str(id, "-right"))
let start: Either<Int, Int> = Either.Left(1)
compile_graph(source("start", start) >>> branch<_, Pair>("way", [
  on("Left", pair("both") >>> wrap("Both")),
  on("Right", pair("neither") >>> wrap("Neither")),
]))"#,
    )
    .unwrap();
    let paths = |constructor: &str| -> Vec<Value> {
        let leaves = &program["program"]["result"]["leaves"];
        let leaves = leaves.as_array().unwrap().iter();
        let steps = leaves.map(|leaf| leaf["steps"].as_array().unwrap());
        steps
            .filter(|steps| steps[2]["value"]["constructor"] == constructor)
            .map(|steps| steps[1]["value"]["path"].clone())
            .collect()
    };
    let (both, neither) = (paths("Both"), paths("Neither"));
    assert_eq!((both.len(), neither.len()), (2, 2), "{program:#}");
    assert!(both[0] == both[1] && neither[0] == neither[1]);
    assert_ne!(both[0], neither[0]);
}

#[test]
fn a_value_is_wrapped_only_in_a_constructor_that_holds_its_type() {
    let wrapped = |constructor: &str| {
        let source = r#"
type Work = Task(String) | Attempt(Int)
compile_graph(source("task", "a") >>> wrap<String, Work>("__NAME__"))
"#;
        compiled(&source.replace("__NAME__", constructor))
    };
    let host = Stage::new();
    host.start("run", &wrapped("Task").unwrap());
    host.drain();
    let task = json!({"constructor": "Task", "value": "a"});
    assert_eq!(host.result("run")["value"], task);
    let error = wrapped("Attempt").unwrap_err();
    let problem = "wrap Attempt: incompatible type; expected Int, got String";
    assert!(error.contains(problem), "{error}");
}
