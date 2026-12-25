//! Compiling MAG, away from the runs: one request at a time, in a thread of its own.

use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread;

use mag::error::MagError as CompilerError;
use mag::project_cache::CachePolicy;
use mag::{CompilerOptions, FileCompileRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::check::checked_program;
use crate::nodes::NodeTypes;
use crate::program::{read_delta, Program};
use crate::tools::{text, Body};
use crate::Event;

#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) id: Option<String>,
    /// Keep the program here and say only its hash.
    pub(crate) keep: bool,
    source: Source,
}

#[derive(Debug)]
enum Source {
    Files(Files),
    Project(Project),
}

/// `mag.load`.
#[derive(Debug)]
struct Files {
    source_dir: PathBuf,
    entry: String,
    module_roots: Option<Value>,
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

/// What came of a job.
#[derive(Debug)]
pub(crate) struct Compiled {
    pub(crate) job: Job,
    pub(crate) result: Result<Workflow, Refusal>,
}

#[derive(Debug)]
pub(crate) struct Workflow {
    pub(crate) artifact: Value,
    pub(crate) hash: String,
    /// `None` when the artifact is a change of a graph.
    pub(crate) program: Option<Arc<Program>>,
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
            module_roots: body.get("module_roots").cloned(),
        };
        Ok(Self::new(body, Source::Files(files)))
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
        Ok(Self::new(body, Source::Project(project)))
    }

    fn new(body: &Body, source: Source) -> Self {
        Self {
            id: text(body, "id").map(str::to_owned),
            keep: body.get("keep") == Some(&Value::Bool(true)),
            source,
        }
    }

    fn compile(&self, types: &NodeTypes) -> Result<Workflow, Refusal> {
        let inputs = json!({"factory_contracts": types.contracts()});
        let (artifact, build) = match &self.source {
            Source::Files(files) => (compile_files(files, inputs)?, None),
            Source::Project(project) => {
                let (artifact, build) = build_project(project, inputs)?;
                (artifact, Some(build))
            }
        };
        let program = match artifact["kind"].as_str() {
            Some("program") => Some(Arc::new(checked_program(&artifact, types)?)),
            Some("delta") if self.keep => {
                return Err("only a program can be kept".to_owned().into())
            }
            Some("delta") => {
                read_delta(&artifact)?;
                None
            }
            _ => {
                let reason = "MAG requires a nefor.mag program or delta envelope";
                return Err(reason.to_owned().into());
            }
        };
        Ok(Workflow {
            hash: format!("sha256:{:x}", Sha256::digest(artifact.to_string())),
            artifact,
            program,
            build,
        })
    }
}

fn compile_files(files: &Files, inputs: Value) -> Result<Value, Refusal> {
    let roots = module_roots(files.module_roots.as_ref(), &files.source_dir)?;
    let request = FileCompileRequest {
        source_dir: &files.source_dir,
        entry: &files.entry,
        inputs,
        module_roots: &roots,
        options: CompilerOptions::default(),
    };
    Ok(mag::compile_file(request, None)?)
}

/// The directories modules are looked for in: those asked for, or the source's own.
/// A relative one is inside the source directory and stays there.
fn module_roots(requested: Option<&Value>, source_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let requested = match requested {
        None => return Ok(vec![source_dir.to_path_buf()]),
        Some(Value::Array(roots)) => roots,
        Some(_) => return Err("mag.load module_roots must be an array of paths".into()),
    };
    let source_dir = source_dir
        .canonicalize()
        .map_err(|error| format!("mag.load source_dir cannot be resolved: {error}"))?;
    let resolve = |root: &Value| {
        let root = root
            .as_str()
            .filter(|root| !root.is_empty())
            .ok_or("mag.load module_roots entries must be non-empty strings")?;
        let path = source_dir.join(root);
        let resolved = path.canonicalize().map_err(|error| {
            let path = path.display();
            format!("mag.load module root {path} cannot be resolved: {error}")
        })?;
        if Path::new(root).is_relative() && !resolved.starts_with(&source_dir) {
            return Err(format!(
                "mag.load relative module root {root} escapes source_dir"
            ));
        }
        Ok(resolved)
    };
    requested.iter().map(resolve).collect()
}

fn build_project(project: &Project, inputs: Value) -> Result<(Value, Value), Refusal> {
    let prepared = mag::project_config::prepare(&project.project_root, &project.module_roots)
        .map_err(|error| {
            let path = error.path.display();
            format!("{}: {path}: {}", error.code, error.message)
        })?;
    let request = FileCompileRequest {
        source_dir: &prepared.project_root,
        entry: &project.entry,
        module_roots: &prepared.module_roots,
        inputs,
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
