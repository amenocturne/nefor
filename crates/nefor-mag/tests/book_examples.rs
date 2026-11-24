use std::path::{Path, PathBuf};

use mlua::{Lua, LuaSerdeExt};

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
    let inputs = book_inputs(&root.join("../.."));
    let examples = [
        "01-values.mag",
        "02-types.mag",
        "03-functions.mag",
        "04-modules-and-files.mag",
        "05-dynamic-workflow.mag",
    ];

    let module_root = root.join("../lib");
    let starter = root.join("../../examples/nefor-agent/mag/lib");
    let roots = [root.clone(), module_root, starter];
    for entry in examples {
        compile_file_with_inputs_and_module_roots_and_options_and_syntax(
            &root,
            entry,
            inputs.clone(),
            &roots,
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

// Load the kernel's own registry without creating a run or invoking factories.
fn book_inputs(repo: &Path) -> serde_json::Value {
    let lua = Lua::new();
    let kernel = repo.join("plugins/mag/lua/mag-kernel");
    let shared = repo.join("lua");
    let package: mlua::Table = lua.globals().get("package").unwrap();
    package
        .set(
            "path",
            format!(
                "{0}/?.lua;{0}/?/init.lua;{1}/?.lua;{1}/?/init.lua",
                kernel.display(),
                shared.display()
            ),
        )
        .unwrap();
    package.set("cpath", "").unwrap();
    lua.load("nefor = { log = function() end }").exec().unwrap();
    let kernel: mlua::Table = lua
        .load(kernel.join("init.lua"))
        .eval()
        .expect("load the shipped MAG kernel");
    let registry_contracts: mlua::Function = kernel.get("registry_contracts").unwrap();
    let contracts: mlua::Value = registry_contracts.call(lua.array_metatable()).unwrap();
    let mut contracts: serde_json::Value = lua.from_value(contracts).unwrap();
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
    let inputs = book_inputs(&repo);
    let mut checked = 0;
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
    assert!(checked > 0, "no standalone MAG fences found in {part}");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// The Book also shows expressions and declarations that aren't entry files.
// Match the start of each contextual fragment, not a moving line number. Where
// a fragment is self-contained, close it here without editing the teaching text.
fn entry_source<'a>(chapter: &str, source: &'a str) -> Option<std::borrow::Cow<'a, str>> {
    let first = source.lines().next().unwrap_or_default();
    let entry = match (chapter, first) {
        ("01. Pure Typed Data Manipulation Language.md", line) => match line {
            "let message = str(prefix, \" world\")" => "artifact(message)",
            "let finished = \"done\"" => "artifact(first([1, 2, 3]))",
            line if line.starts_with("let script = strip_margin(") => "artifact((`one-line`, script))",
            "type Language {name: String, stable: Bool}" => "artifact((name, renamed))",
            "let numbers = [1, 2, 3]" => "artifact((joined, size, head, shortened))",
            line if line.starts_with("let rendered = map(") || line.starts_with("type IndexedValue ") || line.starts_with("let copied = fold(") => return None,
            "import core.map.{}" if source.contains("let grouped = ") => "artifact(`b-values`)",
            line if line.starts_with("let doubled = ") => "artifact((doubled, later))",
            _ => return Some(source.into()),
        },
        ("03. Types.md", "type Flag = Off | On(Int)") => "artifact((off, on))",
        ("03. Types.md", "type Option<T> = Some(T) | None") => "artifact((render_option(answer), inferred, absent))",
        ("03. Types.md", line) if ["type Score ", "Score {", "type Accepted ", "(String, Int)", "let decision:", "let explanation =", "type InlineDecision ", "InlineDecision.Rejected(", "type Box<"].iter().any(|prefix| line.starts_with(prefix)) => return None,
        ("04. Functions and Composition.md", line) if line.starts_with("(|value|") => return None,
        ("04. Functions and Composition.md", line) if line.starts_with("type Label {") || line.starts_with("type Entry<") => {
            let (bindings, expression) = source.trim_end().rsplit_once('\n').unwrap();
            return Some(format!("{bindings}\nartifact({expression})\n").into());
        }
        ("05. Modules and File Inputs.md", "// Qualified references only.") => "artifact((first, second, label(42), third))",
        ("05. Modules and File Inputs.md", "import modules.labels") => "artifact(modules.labels.title)",
        ("05. Modules and File Inputs.md", "newtype UserId = String") => "artifact((id, text))",
        ("05. Modules and File Inputs.md", line) if line.starts_with("import numbers.") || line.starts_with("type Label =") || line.starts_with("let prompt = read(") => return None,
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
