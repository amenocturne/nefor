//! Compiling MAG, away from the runs: one request at a time, in a thread of its own.

use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread;

use mag::error::MagError as CompilerError;
use mag::inspect;
use mag::project_cache::CachePolicy;
use mag::{CompilerOptions, FileCompileRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::check::checked_program;
use crate::nodes::NodeTypes;
use crate::program::Program;
use crate::tools::{text, Body};
use crate::Event;

#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) id: Option<String>,
    /// Keep the program here and say only its hash.
    pub(crate) keep: bool,
    /// What the program can ask for with `host_input`, by name. The sender knows what is in it.
    inputs: Value,
    source: Source,
}

#[derive(Debug)]
enum Source {
    Files(Files),
    Project(Project),
    Inspect(Inspection),
}

/// `mag.load`.
#[derive(Debug)]
struct Files {
    source_dir: PathBuf,
    entry: String,
    module_roots: Option<Vec<PathBuf>>,
}

/// `mag.build`: with a `mag.toml`, and a cache.
#[derive(Debug, Deserialize)]
struct Project {
    project_root: PathBuf,
    entry: String,
    #[serde(default)]
    module_roots: Vec<PathBuf>,
    cache_dir: PathBuf,
    #[serde(default)]
    no_cache: bool,
}

/// Library queries also work before the caller creates a workspace.
#[derive(Debug, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
enum Scope {
    Libraries,
    Files { source_dir: PathBuf },
    Project { project_root: PathBuf },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Query {
    Browse,
    Doc,
    Source,
    Type,
    Eval,
}

#[derive(Debug, Deserialize)]
struct Inspection {
    query: Query,
    target: String,
    #[serde(flatten)]
    scope: Scope,
    module_roots: Option<Vec<PathBuf>>,
}

#[derive(Debug)]
pub(crate) enum Product {
    Workflow(Box<Workflow>),
    Answer(Value),
}

/// What came of a job.
#[derive(Debug)]
pub(crate) struct Compiled {
    pub(crate) job: Job,
    pub(crate) result: Result<Product, Refusal>,
}

#[derive(Debug)]
pub(crate) struct Workflow {
    pub(crate) artifact: Value,
    pub(crate) hash: String,
    pub(crate) program: Program,
    pub(crate) preview: Option<Vec<String>>,
    /// Whether the cache had it, and how long that took.
    pub(crate) build: Option<Value>,
}

#[derive(Debug)]
pub(crate) enum Refusal {
    Reason(String),
    Compiler(CompilerError),
}

/// Compiles each job it is sent, one after another.
pub(crate) fn start(types: Arc<NodeTypes>, done: Sender<Event>) -> std::io::Result<Sender<Job>> {
    /// Types nest deep, and so do the calls that go through them.
    const STACK: usize = 64 << 20;
    let (sender, jobs) = channel::<Job>();
    thread::Builder::new().stack_size(STACK).spawn(move || {
        for job in jobs {
            let result = job.compile(&types);
            let compiled = Box::new(Compiled { job, result });
            if done.send(Event::Compiled(compiled)).is_err() {
                return;
            }
        }
    })?;
    Ok(sender)
}

impl From<String> for Refusal {
    fn from(reason: String) -> Self {
        Self::Reason(reason)
    }
}

impl From<CompilerError> for Refusal {
    fn from(error: CompilerError) -> Self {
        Self::Compiler(error)
    }
}

impl Job {
    pub(crate) fn load(body: &Body) -> Result<Self, String> {
        let source_dir = text(body, "source_dir").ok_or("mag.load missing source_dir")?;
        let entry = text(body, "entry").ok_or("mag.load missing entry")?;
        let files = Files {
            source_dir: source_dir.into(),
            entry: entry.to_owned(),
            module_roots: body
                .get("module_roots")
                .map(|roots| {
                    serde_json::from_value(roots.clone())
                        .map_err(|_| "mag.load module_roots must be an array of paths")
                })
                .transpose()?,
        };
        Self::new(body, Source::Files(files))
    }

    pub(crate) fn inspect(body: &Body) -> Result<Self, String> {
        let inspection = Inspection::deserialize(body)
            .map_err(|error| format!("mag.inspect invalid request: {error}"))?;
        Self::new(body, Source::Inspect(inspection))
    }

    pub(crate) fn build(body: &Body) -> Result<Self, String> {
        let project = Project::deserialize(body)
            .map_err(|error| format!("mag.build invalid request: {error}"))?;
        if !project.project_root.is_absolute() || !project.cache_dir.is_absolute() {
            return Err("mag.build project_root and cache_dir must be absolute paths".into());
        }
        let entry = Path::new(&project.entry);
        let leaves_project = entry.components().any(|part| part == Component::ParentDir);
        if project.entry.is_empty() || entry.is_absolute() || leaves_project {
            return Err(
                "mag.build entry must be a non-empty project-relative path without '..'".into(),
            );
        }
        if (project.module_roots.iter()).any(|root| root.as_os_str().is_empty()) {
            return Err("mag.build module_roots entries must be non-empty paths".into());
        }
        Self::new(body, Source::Project(project))
    }

    fn new(body: &Body, source: Source) -> Result<Self, String> {
        let inputs = body.get("inputs").cloned().unwrap_or_else(|| json!({}));
        if !inputs.is_object() {
            return Err("inputs must be an object".into());
        }
        Ok(Self {
            id: text(body, "id").map(str::to_owned),
            keep: body.get("keep") == Some(&Value::Bool(true)),
            inputs,
            source,
        })
    }

    fn compile(&self, types: &NodeTypes) -> Result<Product, Refusal> {
        let (artifact, build) = match &self.source {
            Source::Inspect(request) => return request.answer(&self.inputs).map(Product::Answer),
            Source::Files(files) => (compile_files(files, &self.inputs)?, None),
            Source::Project(project) => {
                let (artifact, build) = build_project(project, &self.inputs)?;
                (artifact, Some(build))
            }
        };
        let (artifact, preview) = split_preview(artifact)?;
        let program = checked_program(&artifact, types)?;
        Ok(Product::Workflow(Box::new(Workflow {
            hash: format!("sha256:{:x}", Sha256::digest(artifact.to_string())),
            artifact,
            program,
            preview,
            build,
        })))
    }
}

// A preview is text supplied by the workflow author. Only the executable
// determines what is checked, hashed, approved and run.
fn split_preview(mut artifact: Value) -> Result<(Value, Option<Vec<String>>), String> {
    let Value::Object(fields) = &mut artifact else {
        return Ok((artifact, None));
    };
    if !fields.contains_key("executable") && !fields.contains_key("preview") {
        return Ok((artifact, None));
    }
    let shape = "a workflow preview requires exactly executable and preview";
    if fields.len() != 2 {
        return Err(shape.into());
    }
    let executable = fields.remove("executable").ok_or(shape)?;
    let lines = serde_json::from_value(fields.remove("preview").ok_or(shape)?)
        .map_err(|_| "preview must be a list of strings")?;
    Ok((executable, Some(lines)))
}

impl Inspection {
    fn answer(&self, inputs: &Value) -> Result<Value, Refusal> {
        let requested = self.module_roots.as_deref();
        let (folder, roots) = match &self.scope {
            Scope::Libraries => (None, requested.unwrap_or_default().to_vec()),
            Scope::Files { source_dir } => (Some(source_dir), module_roots(requested, source_dir)?),
            Scope::Project { project_root } => (
                Some(project_root),
                prepare(project_root, requested.unwrap_or_default())?.module_roots,
            ),
        };
        let file = |query| -> Result<Value, Refusal> {
            let folder =
                folder.ok_or_else(|| "file inspection requires a MAG workspace".to_owned())?;
            let request = FileCompileRequest {
                source_dir: folder,
                entry: &self.target,
                module_roots: &roots,
                inputs: inputs.clone(),
                options: CompilerOptions::default(),
            };
            Ok(inspect::file(request, query, None)?)
        };
        match self.query {
            Query::Browse => Ok(inspect::browse(&roots, &self.target)?.into()),
            Query::Doc => Ok(inspect::doc(&roots, &self.target)?.into()),
            Query::Source => Ok(inspect::source(&roots, &self.target)?.into()),
            Query::Type => file(inspect::Query::Type),
            Query::Eval => file(inspect::Query::Eval),
        }
    }
}

fn compile_files(files: &Files, inputs: &Value) -> Result<Value, Refusal> {
    let roots = module_roots(files.module_roots.as_deref(), &files.source_dir)?;
    let request = FileCompileRequest {
        source_dir: &files.source_dir,
        entry: &files.entry,
        inputs: inputs.clone(),
        module_roots: &roots,
        options: CompilerOptions::default(),
    };
    Ok(mag::compile_file(request, None)?)
}

/// The directories modules are looked for in: those asked for, or the source's own.
/// A relative one is inside the source directory and stays there.
fn module_roots(requested: Option<&[PathBuf]>, source_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let Some(requested) = requested else {
        return Ok(vec![source_dir.to_path_buf()]);
    };
    let source_dir = source_dir
        .canonicalize()
        .map_err(|error| format!("source_dir cannot be resolved: {error}"))?;
    let resolve = |root: &PathBuf| {
        if root.as_os_str().is_empty() {
            return Err("module_roots entries must be non-empty paths".into());
        }
        let path = source_dir.join(root);
        let resolved = path.canonicalize().map_err(|error| {
            let path = path.display();
            format!("module root {path} cannot be resolved: {error}")
        })?;
        if root.is_relative() && !resolved.starts_with(&source_dir) {
            return Err(format!(
                "relative module root {} escapes source_dir",
                root.display()
            ));
        }
        Ok(resolved)
    };
    requested.iter().map(resolve).collect()
}

fn prepare(root: &Path, roots: &[PathBuf]) -> Result<mag::project_config::PreparedProject, String> {
    mag::project_config::prepare(root, roots).map_err(|error| {
        let path = error.path.display();
        format!("{}: {path}: {}", error.code, error.message)
    })
}

fn build_project(project: &Project, inputs: &Value) -> Result<(Value, Value), Refusal> {
    let prepared = prepare(&project.project_root, &project.module_roots)?;
    let request = FileCompileRequest {
        source_dir: &prepared.project_root,
        entry: &project.entry,
        module_roots: &prepared.module_roots,
        inputs: inputs.clone(),
        options: CompilerOptions::default(),
    };
    let policy = match project.no_cache {
        true => CachePolicy::Bypass,
        false => CachePolicy::Use,
    };
    let output = mag::project_cache::build_in(
        request,
        prepared.config_version,
        &project.cache_dir,
        policy,
        None,
    )?;
    let artifact = read_artifact(&output.bytes)
        .map_err(|error| format!("mag.build artifact decoding failed: {error}"))?;
    Ok((artifact, json!(output.cache)))
}

/// Types nest deeper than the 128 levels that `serde_json` reads by itself.
fn read_artifact(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    let mut input = serde_json::Deserializer::from_slice(bytes);
    input.disable_recursion_limit();
    let artifact = Value::deserialize(&mut input)?;
    input.end()?;
    Ok(artifact)
}
