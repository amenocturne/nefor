//! Refuses a call or an approval that did not come from where it should.
//!
//! Everything on the bus is trusted, and nothing in this repository sends
//! what is refused here. The checks stay together so that dropping them is
//! one decision.

use serde_json::Value;

use crate::calls::Calls;
use crate::messages::{text, tool_error};
use crate::policy::ApprovalPolicy;

#[derive(Default)]
pub(crate) struct Senders {
    last_file_approval: u64,
}

impl Senders {
    /// `Some` is the whole answer to the message; nothing in it means that
    /// the message is ignored.
    pub(crate) fn refuse(&mut self, from: &str, body: &Value, calls: &Calls) -> Option<Vec<Value>> {
        let id = text(body, "id")?;
        match text(body, "kind")? {
            "tool-gate.tool.invoke" => {
                // A config's own actor may call a tool, but then without the
                // provenance that ties a call to a MAG run.
                if body.get("invocation").is_some() {
                    if from != "mag" {
                        return Some(Vec::new());
                    }
                    if !provenance_matches(body) {
                        return Some(vec![tool_error(id, "Invalid MAG invocation provenance")]);
                    }
                }
                if let Some(sequence) = body.get("file_approval") {
                    let newer = |n: &u64| from == "mag" && *n > self.last_file_approval;
                    let Some(sequence) = sequence.as_u64().filter(newer) else {
                        return Some(Vec::new());
                    };
                    self.last_file_approval = sequence;
                }
                body.get("workflow_node").map(|_| {
                    vec![tool_error(
                        id,
                        "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint",
                    )]
                })
            }
            "tool.prepared" => {
                let call = calls.preparing(id)?;
                let checked = call.file_only || call.source == "lead-workflow";
                (checked && call.source != from).then(Vec::new)
            }
            "tool.permission_response" => {
                let (_, call) = calls.asked(id)?;
                let person = from == "nefor-tui"
                    || (from == "cli" && text(body, "decision") == Some("deny"));
                (call.source == "lead-workflow" && !person).then(Vec::new)
            }
            _ => None,
        }
    }
}

/// The provenance names the same call as the message around it.
fn provenance_matches(body: &Value) -> bool {
    let invocation = &body["invocation"];
    let field = |name| text(invocation, name).filter(|value| !value.is_empty());
    let same = |name, outer| field(name).is_some() && invocation.get(name) == body.get(outer);
    let id_in_scope = field("run_scope")
        .zip(field("capability_id"))
        .is_some_and(|(scope, id)| {
            id.strip_prefix(scope)
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(|rest| !rest.is_empty())
        });
    same("actor_id", "from")
        && same("capability_id", "id")
        && id_in_scope
        && field("session_id").is_some()
        && field("run_id").is_some()
        && matches!(field("principal"), Some("lead" | "subagent" | "untrusted"))
        && invocation.get("creator_policy").is_none_or(|policy| {
            policy.as_str().and_then(ApprovalPolicy::parse).is_some()
                && Some(policy) == body.get("approval_policy")
        })
}
