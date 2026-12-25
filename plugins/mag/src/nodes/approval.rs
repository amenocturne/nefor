//! What the nodes of a type mean for whoever approves a workflow before it runs.
//! This program only makes sure that a declaration says it in full, and passes it on.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Approval {
    noun: String,
    permission: Permission,
    judge: Judge,
    cancel: Cancel,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Permission {
    Noop {},
    /// The creator of the workflow must have at least this policy.
    Minimum {
        policy: Policy,
        reason: String,
    },
    /// The parameter holds the policy the node's own calls run with.
    Agent {
        parameter: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
enum Policy {
    ReadOnly,
    Default,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Judge {
    Noop {},
    /// The node calls `tool` with `arguments`, so that tool's judge decides.
    Capability {
        tool: String,
        arguments: Vec<String>,
        /// The parameter a person is shown.
        shown: String,
        /// For each parameter, what it means when its value is not known before the run.
        runtime_bound: BTreeMap<String, RuntimeBound>,
    },
}

/// `ignored`, or the judge's decision: `[result, reason]`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum RuntimeBound {
    Word(String),
    Decision(Vec<String>),
}

impl RuntimeBound {
    fn is_valid(&self) -> bool {
        match self {
            Self::Word(word) => word == "ignored",
            Self::Decision(decision) => match decision.as_slice() {
                [result] | [result, _] if result == "safe" => true,
                [result, reason] => {
                    (result == "unsure" || result == "denied") && !reason.is_empty()
                }
                _ => false,
            },
        }
    }
}

/// A node has nothing to say about how it is cancelled: the runtime does that.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Cancel {
    Noop {},
}

impl Approval {
    /// Every parameter it names has to be among `params`, and a judge has to say
    /// what each of them means.
    pub(super) fn check(&self, params: &Value) -> Result<(), String> {
        let declared = |name: &str| params.get(name).is_some();
        if self.noun.is_empty() {
            return Err("noun must be a non-empty string".into());
        }
        match &self.permission {
            Permission::Minimum { reason, .. } if reason.is_empty() => {
                return Err("minimum permission needs a valid policy and reason".into())
            }
            Permission::Agent { parameter } if !declared(parameter) => {
                return Err("agent permission needs a declared policy parameter".into())
            }
            _ => {}
        }
        let Judge::Capability {
            tool,
            arguments,
            shown,
            runtime_bound,
        } = &self.judge
        else {
            return Ok(());
        };
        if tool.is_empty() || arguments.is_empty() || !declared(shown) {
            return Err("judge needs a tool, arguments and a declared shown parameter".into());
        }
        let distinct: HashSet<&String> = arguments.iter().collect();
        if distinct.len() != arguments.len() || !arguments.iter().all(|name| declared(name)) {
            return Err("judge.arguments must list distinct declared parameters".into());
        }
        if !(runtime_bound.iter()).all(|(name, meaning)| declared(name) && meaning.is_valid()) {
            return Err(
                "judge.runtime_bound must map declared parameters to ignored or a valid decision"
                    .into(),
            );
        }
        let undefined = params.as_object().and_then(|params| {
            params
                .keys()
                .find(|name| !runtime_bound.contains_key(*name))
        });
        match undefined {
            Some(name) => Err(format!("judge.runtime_bound does not define param {name}")),
            None => Ok(()),
        }
    }
}
