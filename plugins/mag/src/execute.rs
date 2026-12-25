//! What `mag.execute` says about a run: who it is for.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::run::About;
use crate::tools::{text, Body};

/// The actor whose runs are the turns of a conversation, and the one whose runs
/// are workflows.
const LEAD: &str = "agentic-loop";
const WORKFLOWS: &str = "lead-workflow";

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
