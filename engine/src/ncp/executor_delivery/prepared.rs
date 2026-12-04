//! Private transport for an already-approved, subscribed stock write.
use std::num::NonZeroU64;

use nefor_protocol::{Envelope, PluginName, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ncp::connection::{admit_frame, AdmissionError};

pub(in crate::ncp) const BACKEND: &str = "basic-tools";
pub(in crate::ncp) const OWNER: &str = "mag";
const RESULT: &str = "basic-tools.write.result";

#[derive(Clone, Debug, Eq, PartialEq, Hash, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct AssessmentId(String);

impl AssessmentId {
    pub(in crate::ncp) fn as_str(&self) -> &str {
        &self.0
    }
    pub(in crate::ncp) fn valid(&self) -> bool {
        self.0.len() <= 16 * 1024
            && self
                .0
                .strip_prefix("file-assessment/")
                .is_some_and(|id| !id.is_empty())
    }

    pub(in crate::ncp) fn payload(
        &self,
        target: &PluginName,
        kind: &str,
        fields: impl IntoIterator<Item = (String, Value)>,
    ) -> Result<String, AdmissionError> {
        let mut body: Map<String, Value> = fields.into_iter().collect();
        body.insert("id".into(), self.0.as_str().into());
        body.insert("kind".into(), format!("basic-tools.write.{kind}").into());
        admit_frame(Envelope::event(target.clone(), Timestamp::now(), body).to_line())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrepareWrite {
    pub assessment: AssessmentId,
    pub args: Map<String, Value>,
    pub cwd: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreparedExecute {
    sequence: NonZeroU64,
    pub subscribed: bool,
    assessment: AssessmentId,
    invocation: Map<String, Value>,
    handle: String,
    args: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub(in crate::ncp) struct PreparedScope {
    pub sequence: NonZeroU64,
    pub assessment: AssessmentId,
    pub invocation: Map<String, Value>,
}

impl PreparedExecute {
    pub(in crate::ncp) fn into_native(
        self,
        target: &PluginName,
    ) -> Result<Option<(PreparedScope, String)>, AdmissionError> {
        let valid_id = |id: &str| !id.is_empty() && id.len() <= 16 * 1024;
        let Some(capability) = self.invocation.get("capability_id").and_then(Value::as_str) else {
            return Ok(None);
        };
        if target.as_str() != BACKEND
            || !valid_id(capability)
            || !valid_id(&self.assessment.0)
            || self.assessment.0.strip_prefix("file-assessment/") != Some(capability)
            || !valid_id(&self.handle)
            || !self
                .invocation
                .get("actor_id")
                .and_then(Value::as_str)
                .is_some_and(valid_id)
        {
            return Ok(None);
        }
        let payload = self.assessment.payload(
            target,
            "execute",
            [
                ("handle".into(), self.handle.into()),
                ("args".into(), self.args.into()),
            ],
        )?;
        Ok(Some((
            PreparedScope {
                sequence: self.sequence,
                assessment: self.assessment,
                invocation: self.invocation,
            },
            payload,
        )))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::ncp) enum PreparedTerminal {
    Success(String),
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SuccessEnvelope {
    #[serde(rename = "type")]
    kind: String,
    body: SuccessBody,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SuccessBody {
    kind: String,
    id: AssessmentId,
    output: String,
}

pub(in crate::ncp) fn native_terminal(line: &str) -> Option<(AssessmentId, PreparedTerminal)> {
    // Recover correlation even for an ambiguous error, then consume the slot
    // as unknown. Strict decoding checks duplicates and rejects extra fields.
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("type")?.as_str()? != "event" || value.get("body")?.get("kind")? != RESULT {
        return None;
    }
    let id = AssessmentId(value.get("body")?.get("id")?.as_str()?.to_owned());
    let terminal = match serde_json::from_str::<SuccessEnvelope>(line) {
        Ok(env)
            if env.kind == "event"
                && env.body.kind == RESULT
                && env.body.id == id
                && !env.body.output.is_empty() =>
        {
            PreparedTerminal::Success(env.body.output)
        }
        _ => PreparedTerminal::Unknown,
    };
    Some((id, terminal))
}

pub(in crate::ncp) fn private_line(line: &str) -> bool {
    use nefor_protocol::prepared_write_drain::{RECORDED, TERMINAL};
    serde_json::from_str::<Value>(line)
        .ok()
        .is_some_and(|value| matches!(value["body"]["kind"].as_str(), Some(RECORDED | TERMINAL)))
}

pub(in crate::ncp) fn recorded(
    line: &str,
) -> Option<nefor_protocol::prepared_write_drain::Recorded> {
    use nefor_protocol::prepared_write_drain::{Recorded, RECORDED};
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct AckEnvelope {
        #[serde(rename = "type")]
        kind: String,
        body: AckBody,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct AckBody {
        kind: String,
        sequence: NonZeroU64,
        assessment: AssessmentId,
        diagnostic: Map<String, Value>,
    }
    let ack: AckEnvelope = serde_json::from_str(line).ok()?;
    if ack.kind != "event" || ack.body.kind != RECORDED || !ack.body.assessment.valid() {
        return None;
    }
    Some(Recorded {
        sequence: ack.body.sequence,
        assessment: ack.body.assessment.0,
        diagnostic: ack.body.diagnostic,
    })
}
