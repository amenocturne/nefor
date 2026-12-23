//! What the gate does with one tool call.
//!
//! A tool says what a call means: `safe`, `unsure` or `denied`. The caller's
//! approval policy and the person's permission mode turn that into what
//! happens. [`verdict`] is the only place that does; the README shows it as a
//! table.

use serde_json::Value;

use crate::messages::text;

/// The permission mode the person selected for the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Safe,
    Auto,
    Yolo,
}

impl Mode {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "safe" | "normal" => Some(Self::Safe),
            "auto" => Some(Self::Auto),
            "yolo" => Some(Self::Yolo),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Auto => "auto",
            Self::Yolo => "yolo",
        }
    }
}

/// What the calling agent may do with its tools. The names on the wire are
/// the constructors of MAG's `ToolApprovalPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalPolicy {
    ReadOnly,
    Default,
}

impl ApprovalPolicy {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "ReadOnly" => Some(Self::ReadOnly),
            "Default" => Some(Self::Default),
            _ => None,
        }
    }
}

/// A tool's account of one call, and why unless it is safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Assessment<'a> {
    Safe,
    Unsure(&'a str),
    Denied(&'a str),
}

impl<'a> Assessment<'a> {
    /// The assessment in a source's answer. The gate stands in for no tool:
    /// an answer that does not decide is an error for the call.
    pub(crate) fn read(answer: &'a Value) -> Result<Self, String> {
        let reason = text(answer, "reason").filter(|reason| !reason.is_empty());
        match (text(answer, "decision"), reason) {
            (Some("safe"), _) => Ok(Self::Safe),
            (Some("unsure"), Some(reason)) => Ok(Self::Unsure(reason)),
            (Some("denied"), Some(reason)) => Ok(Self::Denied(reason)),
            (Some("unsure" | "denied"), None) => {
                Err("its source gave no reason for a decision that is not `safe`".into())
            }
            (Some(other), _) => Err(format!(
                "its source answered with the unknown decision `{other}`"
            )),
            (None, _) => Err("its source answered without a decision".into()),
        }
    }
}

/// What happens to a call; a reason goes to whoever is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict<'a> {
    Run,
    Ask(&'a str),
    Deny(String),
}

/// The decision table: no mode widens a `ReadOnly` caller, and the person is
/// never asked about one.
pub(crate) fn verdict<'a>(
    policy: ApprovalPolicy,
    mode: Mode,
    assessment: Assessment<'a>,
) -> Verdict<'a> {
    use {ApprovalPolicy::*, Assessment::*};
    match (policy, assessment, mode) {
        (_, Safe, _) => Verdict::Run,
        (ReadOnly, Unsure(reason) | Denied(reason), _) => {
            Verdict::Deny(format!("your approval policy is ReadOnly and {reason}"))
        }
        (Default, Unsure(_) | Denied(_), Mode::Yolo) => Verdict::Run,
        (Default, Unsure(reason), Mode::Safe) => Verdict::Ask(reason),
        (Default, Unsure(reason), Mode::Auto) => {
            Verdict::Deny(format!("auto mode refuses uncertain calls: {reason}"))
        }
        (Default, Denied(reason), Mode::Safe | Mode::Auto) => Verdict::Deny(reason.to_owned()),
    }
}
