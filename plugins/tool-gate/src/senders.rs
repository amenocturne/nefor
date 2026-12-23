//! Refuses a call or an approval that did not come from where it should.
//!
//! Everything on the bus is trusted, and nothing in this repository sends
//! what is refused here. The checks stay together so that dropping them is
//! one decision.

use serde_json::Value;

use crate::calls::Calls;
use crate::messages::{text, tool_error};
use crate::policy::ApprovalPolicy;

/// What the checks say about one message.
pub(crate) enum Check {
    Passed,
    /// Nobody is told: the answer could settle somebody else's call.
    Ignored,
    Refused(Value),
}

/// Also remembers MAG's last file call: each one has a higher number than the
/// one before, so a repeated one is not decided twice.
#[derive(Default)]
pub(crate) struct Senders {
    last_file_approval: u64,
}

impl Senders {
    pub(crate) fn check(&mut self, from: &str, body: &Value, calls: &Calls) -> Check {
        let Some(id) = text(body, "id") else {
            return Check::Passed;
        };
        match text(body, "kind") {
            Some("tool-gate.tool.invoke") => self.check_call(from, id, body),
            Some("tool.prepared") => ignore_if(calls.preparing(id).is_some_and(|call| {
                (call.file_only || call.source == "lead-workflow") && call.source != from
            })),
            Some("tool.permission_response") => {
                let person = from == "nefor-tui"
                    || (from == "cli" && text(body, "decision") == Some("deny"));
                let workflow = calls
                    .asked(id)
                    .is_some_and(|(_, call)| call.source == "lead-workflow");
                ignore_if(workflow && !person)
            }
            _ => Check::Passed,
        }
    }

    /// A config's own actor may call a tool. Only MAG may say which of its
    /// runs a call belongs to, and leave the start of a file call to itself.
    fn check_call(&mut self, from: &str, id: &str, body: &Value) -> Check {
        if body.get("invocation").is_some() {
            if from != "mag" {
                return Check::Ignored;
            }
            if !provenance_matches(body) {
                return Check::Refused(tool_error(id, "Invalid MAG invocation provenance"));
            }
        }
        if let Some(sequence) = body.get("file_approval") {
            let newer = |n: &u64| from == "mag" && *n > self.last_file_approval;
            let Some(sequence) = sequence.as_u64().filter(newer) else {
                return Check::Ignored;
            };
            self.last_file_approval = sequence;
        }
        if body.get("workflow_node").is_some() {
            return Check::Refused(tool_error(
                id,
                "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint",
            ));
        }
        Check::Passed
    }
}

fn ignore_if(wrong: bool) -> Check {
    if wrong {
        Check::Ignored
    } else {
        Check::Passed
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
