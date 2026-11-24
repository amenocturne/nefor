use std::path::PathBuf;

use nefor_mag::{
    compile_file_with_inputs_and_module_roots_and_options_and_syntax,
    compile_with_inputs_and_module_roots_and_options_and_syntax, CompilerOptions, SyntaxMode,
};

fn book_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/examples")
}

#[test]
fn mag_book_examples_compile() {
    let root = book_root();
    let examples = [
        "01-values.mag",
        "02-types.mag",
        "03-functions.mag",
        "04-modules-and-files.mag",
    ];

    for entry in examples {
        let module_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
        compile_file_with_inputs_and_module_roots_and_options_and_syntax(
            &root,
            entry,
            serde_json::json!({}),
            &[root.clone(), module_root],
            CompilerOptions::default(),
            SyntaxMode::New,
        )
        .unwrap_or_else(|error| panic!("MAG Book example {entry} failed: {error}"));
    }
}

#[test]
fn mag_in_five_minutes_program_compiles() {
    let crate_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let path = crate_root.join("../../mag/book/01. core/00. MAG in Five Minutes.md");
    let markdown = std::fs::read_to_string(&path).unwrap();
    let (_, _, source) = fences(&markdown)
        .find(|(_, info, _)| *info == "mag")
        .unwrap();

    let module_root = crate_root.join("../../mag/lib");
    let artifact = compile_with_inputs_and_module_roots_and_options_and_syntax(
        source,
        &crate_root,
        serde_json::json!({}),
        &[crate_root.clone(), module_root],
        CompilerOptions::default(),
        SyntaxMode::New,
    )
    .unwrap_or_else(|error| panic!("MAG in Five Minutes failed: {error}"));
    let documented: serde_json::Value = serde_json::from_str(
        markdown
            .split_once("```json\n")
            .unwrap()
            .1
            .split_once("\n```")
            .unwrap()
            .0,
    )
    .unwrap();
    for (key, value) in documented.as_object().unwrap() {
        assert_eq!(&artifact[key], value, "documented evidence artifact {key}");
    }
}

// The compiler checks declared wire tags, not running factories. Supply the
// subset of registry contracts used by these examples, as graph_analysis does.
fn book_factory_contracts() -> serde_json::Value {
    let provider = "generic-provider.ProviderOut";
    let calls = "generic-tool.ToolCalls";
    let handle = "generic-tool.ToolHandle";
    let result = "nefor.agent.Result";
    let process_input = ["nefor.process.Input"];
    let process_output = ["nefor.process.Result", "nefor.process.CapabilityFailed"];
    let factories: &[(&str, &[&str], &[&str])] = &[
        ("source", &["mag.Unit"], &["nefor.graph.Value"]),
        ("adapter", &["nefor.agent.Input", provider], &[provider]),
        ("llm", &[provider], &[calls, result]),
        ("structured-output", &[provider], &[calls, result]),
        ("run-tool", &[calls], &[handle]),
        ("tool-result", &[handle], &[provider]),
        ("worktree-create", &["mag.Unit"], &["nefor.worktree.Ready"]),
        ("shell-script", &process_input, &process_output),
        ("process-exec", &process_input, &process_output),
        (
            "dynamic-each",
            &["nefor.dynamic.Input"],
            &["nefor.dynamic.Indexed", "nefor.dynamic.Complete"],
        ),
        (
            "dynamic-output",
            &["nefor.dynamic.Collect"],
            &["nefor.dynamic.Output"],
        ),
        (
            "dynamic-index",
            &["nefor.dynamic.IndexInput"],
            &["nefor.dynamic.Event"],
        ),
        ("dynamic-all", &["nefor.dynamic.Input"], &[provider]),
    ];
    let contracts: Vec<_> = factories
        .iter()
        .map(|(name, input_tags, outputs)| {
            serde_json::json!({
                "identity": format!("nefor.factory.{name}"),
                "type_scheme": {"input_tags": input_tags, "outputs": outputs},
            })
        })
        .collect();
    serde_json::json!({"factory_contracts": contracts})
}

// Deliberately limited to the Book's top-level triple-backtick fences. Walk
// non-MAG fences too, so their contents aren't treated as opening fences.
fn fences(markdown: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    let mut offset = 0;
    let mut lines = markdown
        .split_inclusive('\n')
        .enumerate()
        .map(move |(i, line)| {
            let start = offset;
            offset += line.len();
            (i + 1, start, line)
        });
    std::iter::from_fn(move || {
        let (start, body, info) = lines.find_map(|(i, offset, line)| {
            line.trim_end()
                .strip_prefix("```")
                .map(|info| (i, offset + line.len(), info))
        })?;
        let end = lines
            .find_map(|(_, offset, line)| (line.trim_end() == "```").then_some(offset))
            .unwrap_or_else(|| panic!("unclosed Book fence at line {start}"));
        Some((start, info, &markdown[body..end]))
    })
}

#[test]
fn core_book_fences_match_compiler() {
    check_book_fences("01. core", "mag/examples");
}

#[test]
fn nefor_book_fences_match_compiler() {
    check_book_fences("02. nefor", "examples/nefor-agent/mag/lib");
}

fn check_book_fences(part: &str, source_dir: &str) {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source_dir = repo.join(source_dir);
    let mut roots = vec![source_dir.clone(), repo.join("mag/lib")];
    let starter = repo.join("examples/nefor-agent/mag/lib");
    if source_dir != starter {
        roots.push(starter);
    }
    let chapter_dir = repo.join("mag/book").join(part);
    let mut paths: Vec<_> = std::fs::read_dir(chapter_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    paths.sort();
    let mut checked = 0;
    let mut failures = Vec::new();
    for path in paths {
        let markdown = std::fs::read_to_string(&path).unwrap();
        for (line, info, source) in fences(&markdown) {
            if !info.starts_with("mag") || info == "mag snippet" {
                continue;
            }
            let location = format!("{}:{line}", path.file_name().unwrap().to_string_lossy());
            let expected = match info {
                "mag" => None,
                _ if info.starts_with("mag reject:") => {
                    let diagnostic = info.strip_prefix("mag reject:").unwrap().trim();
                    assert!(
                        !diagnostic.is_empty(),
                        "{location}: missing expected diagnostic"
                    );
                    Some(diagnostic)
                }
                _ => panic!("{location}: unclassified MAG fence {info:?}"),
            };
            let result = compile_with_inputs_and_module_roots_and_options_and_syntax(
                source,
                &source_dir,
                book_factory_contracts(),
                &roots,
                CompilerOptions::default(),
                SyntaxMode::New,
            );
            checked += 1;
            match (expected, result) {
                (None, Ok(_)) => {}
                (None, Err(error)) => failures.push(format!("{location}: {error}")),
                (Some(expected), Err(error)) if error.to_string().contains(expected) => {}
                (Some(expected), other) => {
                    failures.push(format!("{location}: expected {expected:?}, got {other:?}"))
                }
            }
        }
    }
    assert!(checked > 0, "no standalone MAG fences found in {part}");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn dynamic_book_example_file_compiles() {
    let root = book_root();
    let starter = root.join("../../examples/nefor-agent/mag/lib");
    let module_root = root.join("../lib");
    compile_file_with_inputs_and_module_roots_and_options_and_syntax(
        &root,
        "05-dynamic-workflow.mag",
        book_factory_contracts(),
        &[root.clone(), module_root, starter],
        CompilerOptions::default(),
        SyntaxMode::New,
    )
    .unwrap_or_else(|error| panic!("05-dynamic-workflow.mag: {error}"));
}
