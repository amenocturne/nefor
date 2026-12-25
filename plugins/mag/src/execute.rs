//! What `mag.execute` asks for: who the run is for, and what it adds to the
//! params of the program's actors.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::program::{ActorSpec, Program};
use crate::run::About;
use crate::tools::{text, Body};

/// The actor whose runs are the turns of a conversation, and the one whose runs
/// are workflows.
const LEAD: &str = "agentic-loop";
const WORKFLOWS: &str = "lead-workflow";

/// The factories of the nodes that ask a model.
const MODELS: [&str; 3] = [
    "nefor.factory.model-turn",
    "nefor.factory.model-prompt",
    "nefor.factory.structured-turn",
];

/// Reads who the run is for from a request of `source`.
pub(crate) fn read_about(source: &str, body: &Body, scope: String) -> Result<About, String> {
    let filled = |field| text(body, field).filter(|text| !text.is_empty());
    let run_id = text(body, "run_id").map_or_else(default_run_id, str::to_owned);
    let session_id = filled("session_id").ok_or("mag.execute requires a non-empty session_id")?;
    let principal = principal(source, body.get("principal"))?;
    let parent_run_id = match body.get("parent_run_id") {
        None => None,
        Some(Value::String(parent))
            if principal == "subagent" && !parent.is_empty() && *parent != run_id =>
        {
            Some(parent.clone())
        }
        Some(_) => return Err(
            "only a workflow submission can name a non-empty parent_run_id different from run_id"
                .into(),
        ),
    };
    let model_snapshot = body.get("model_snapshot").cloned();
    if principal == "subagent" && model_snapshot.is_none() {
        return Err("subagent mag.execute requires model_snapshot".into());
    }
    let conversation_id = match filled("conversation_id") {
        Some(id) => id.to_owned(),
        None if principal == "lead" => {
            return Err("lead mag.execute requires a non-empty conversation_id".into())
        }
        None => format!("{session_id}/{run_id}"),
    };
    Ok(About {
        run_name: text(body, "run_name").unwrap_or(&run_id).to_owned(),
        parent_run_id,
        session_id: session_id.to_owned(),
        conversation_id,
        principal,
        model_snapshot,
        scope,
        run_id,
    })
}

/// As whom the nodes of the run act. Only two actors start runs that act as an
/// agent, each as its own; anyone else's runs do not.
fn principal(source: &str, declared: Option<&Value>) -> Result<&'static str, String> {
    match (source, declared.and_then(Value::as_str)) {
        (LEAD, Some("lead")) => Ok("lead"),
        (WORKFLOWS, Some("subagent")) => Ok("subagent"),
        (LEAD | WORKFLOWS, _) => Err(format!(
            "mag.execute requires the principal authorized for source {source:?}"
        )),
        _ => Ok("untrusted"),
    }
}

fn default_run_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    format!("mag-run-{}", now.map_or(0, |since| since.as_millis()))
}

/// Puts the params of `overlay` into the actors it names by id. Someone has
/// judged a workflow without its overlay, so there it may only be what a model is
/// told about its surroundings.
pub(crate) fn apply_overlay(
    source: &str,
    program: &mut Program,
    overlay: &Map<String, Value>,
) -> Result<(), String> {
    if ![LEAD, WORKFLOWS].contains(&source) {
        return Err(format!("params_overlay is not for runs of {source:?}"));
    }
    let judged = source == WORKFLOWS;
    let mut unknown: Vec<&String> = overlay.keys().collect();
    for actor in &mut program.actors {
        let Some(patch) = overlay.get(&actor.id).and_then(Value::as_object) else {
            continue;
        };
        unknown.retain(|known| **known != actor.id);
        check_patch(actor, patch, judged)?;
        let params = &mut Arc::make_mut(actor).params;
        for (name, value) in patch {
            params[name] = value.clone();
        }
    }
    match unknown.first() {
        Some(actor) if judged => Err(only_system_text(actor)),
        _ => Ok(()),
    }
}

/// Whether these params of `actor` may be replaced.
fn check_patch(actor: &ActorSpec, patch: &Map<String, Value>, judged: bool) -> Result<(), String> {
    let ActorSpec { id, factory, .. } = actor;
    let is_system_text = patch.len() == 1 && patch.get("system").is_some_and(Value::is_string);
    if judged && !(MODELS.contains(&factory.as_str()) && is_system_text) {
        return Err(only_system_text(id));
    }
    let mut protected = protected_params(factory).iter();
    match protected.find(|name| patch.contains_key(**name)) {
        Some(param) => Err(format!(
            "params_overlay for actor {id:?} cannot replace protected compiler-derived param {param:?}"
        )),
        None => Ok(()),
    }
}

fn only_system_text(actor: &str) -> String {
    format!("assessed workflow overlay for actor {actor:?} must only compose model system text")
}

/// What the compiler derived from the types of the workflow.
fn protected_params(factory: &str) -> &'static [&'static str] {
    match factory {
        "nefor.factory.structured-turn" => &["model_profile", "schema"],
        "nefor.factory.model-turn" | "nefor.factory.model-prompt" => &["model_profile"],
        _ => &[],
    }
}
