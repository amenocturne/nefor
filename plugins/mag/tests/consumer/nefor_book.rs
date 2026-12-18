use std::path::PathBuf;

use mag::{
    compile_file_with_inputs_and_module_roots_and_options_and_syntax,
    compile_with_inputs_and_module_roots_and_options_and_syntax, CompilerOptions, SyntaxMode,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn nefor_book_graph_example_compiles() {
    let repo = repo_root();
    let root = repo.join("mag/examples");
    let inputs = book_inputs();
    let entry = "05-dynamic-workflow.mag";
    let module_root = repo.join("mag/lib");
    let example = repo.join("examples/nefor-agent/mag/lib");
    let roots = [
        crate::mag_checkout::root().join("lib"),
        root.clone(),
        module_root,
        example,
    ];
    compile_file_with_inputs_and_module_roots_and_options_and_syntax(
        &root,
        entry,
        inputs,
        &roots,
        CompilerOptions::default(),
        SyntaxMode::New,
    )
    .unwrap_or_else(|error| panic!("MAG Book example {entry} failed: {error}"));
}

// The runtime's own registry contracts, without creating a run.
fn book_inputs() -> serde_json::Value {
    let mut contracts = crate::graph::registry::Registry::example()
        .expect("the shipped declarations register")
        .contracts();
    contracts.sort_all_objects();
    assert!(contracts.as_array().is_some_and(|list| !list.is_empty()));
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
fn nefor_book_fences_match_compiler() {
    let repo = repo_root();
    let source_dir = repo.join("examples/nefor-agent/mag/lib");
    let roots = [
        crate::mag_checkout::root().join("lib"),
        source_dir.clone(),
        repo.join("mag/lib"),
    ];
    let chapter_dir = repo.join("mag/book/02. nefor");
    let mut paths: Vec<_> = std::fs::read_dir(chapter_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    paths.sort();
    let inputs = book_inputs();
    let mut checked = 0;
    let mut quick_guide_entrypoints = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        let markdown = std::fs::read_to_string(&path).unwrap();
        let chapter = path.file_name().unwrap().to_str().unwrap();
        for (line, info, source) in fences(&markdown) {
            if info != "mag" {
                continue;
            }
            let location = format!("{chapter}:{line}");
            let Some(source) = entry_source(chapter, source) else {
                continue;
            };
            if chapter == "00. Nefor MAG in Five Minutes.md" {
                quick_guide_entrypoints.push(source.lines().next().unwrap_or_default().to_owned());
            }
            let result = compile_with_inputs_and_module_roots_and_options_and_syntax(
                &source,
                &source_dir,
                inputs.clone(),
                &roots,
                CompilerOptions::default(),
                SyntaxMode::New,
            );
            checked += 1;
            if let Err(error) = result {
                failures.push(format!("{location}: {error}"));
            }
        }
    }
    assert!(
        quick_guide_entrypoints
            .iter()
            .any(|line| line == "import nefor.{ShellScriptParams, Timeout, compile_graph, script}"),
        "the Nefor shell graph must be covered by the Nefor Book test"
    );
    assert!(
        quick_guide_entrypoints
            .iter()
            .any(|line| line == "import agents.{}"),
        "the Nefor development workflow must be covered by the Nefor Book test"
    );
    assert!(checked > 0, "no standalone MAG fences found in Part 2");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// The Book also shows expressions and declarations that aren't entry files.
// Match the start of each contextual fragment, not a moving line number. Where
// a fragment is self-contained, close it here without editing the teaching text.
fn entry_source<'a>(chapter: &str, source: &'a str) -> Option<std::borrow::Cow<'a, str>> {
    let first = source.lines().next().unwrap_or_default();
    let entry = match (chapter, first) {
        ("01. MAG's Place Inside Nefor.md", "import nefor.{compile_graph}" | "import nefor.{Graph, add_edges, compile_topology, edge}" | "import nefor.graph.{}" | "type Modification {") => return None,
        ("03. Hierarchical Composition.md", "import agents.{}") => return None,
        ("04. Development Workflows.md", "import nefor.{ProcessResult, ProcessTermination}") => "import nefor.{ProcessExited}\nartifact(classify_build(ProcessResult {stdout: \"\", stderr: \"Build failed\", termination: ProcessTermination.ProcessExited(ProcessExited {code: 1})}))",
        ("06. Capability Nodes.md", line) if line.starts_with("import nefor.{ProcessExecParams,") || line.starts_with("import nefor.{ShellScriptParams,") => {
            let (imports, expression) = source.split_once("\n\n").unwrap();
            return Some(format!("{imports}\nimport nefor.{{compile_graph}}\n\ncompile_graph({})\n", expression.trim_end()).into());
        }
        _ => return Some(source.into()),
    };
    Some(format!("{source}\n{entry}\n").into())
}
