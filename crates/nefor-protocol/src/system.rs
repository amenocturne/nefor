//! NCP system message bodies. The enum is deliberately closed over the
//! system messages defined by the protocol.

use serde::{Deserialize, Serialize};

use crate::newtypes::{PluginName, Timestamp};

/// Validated body for `type: "system"` envelopes, discriminated by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SystemBody {
    /// First message a plugin sends. It declares its protocol version;
    /// its identity comes from the spawn configuration.
    Ready {
        /// NCP protocol version the plugin implements (SemVer 2.0.0 or
        /// `MAJOR.MINOR` shorthand).
        protocol_version: String,
    },
    /// Accepts the ready handshake.
    ReadyOk,
    /// Reports a protocol error to one plugin.
    Error {
        /// Machine-readable cause, independent of the explanation text.
        code: ErrorCode,
        /// Human-readable explanation.
        message: String,
        /// Delivery facts of the offending message, if attributable.
        #[serde(skip_serializing_if = "Option::is_none")]
        offending: Option<Offending>,
    },
}

/// Stable codes for NCP protocol errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Plugin's declared `protocol_version` is not supported (closes).
    ProtocolVersionMismatch,
    /// Ready body missing required fields, wrong types, or malformed
    /// version strings (closes).
    InvalidReady,
    /// Received line is not valid JSON, or has missing/forbidden envelope
    /// fields.
    MalformedEnvelope,
    /// Envelope's `body` is not a JSON object.
    BodyNotObject,
    /// System-typed message has an unrecognized `kind`.
    UnknownKind,
}

/// Delivery-fact pair identifying the message that caused an [`ErrorCode`].
/// Absent when the error cannot be attributed to a specific message
/// (e.g. connection-level framing errors).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offending {
    /// Identity the composition assigned (or would have assigned) to the
    /// offending message.
    pub from: PluginName,
    /// Timestamp the composition stamped (or would have stamped).
    pub ts: Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_serializes_as_snake_case_kind() {
        let body = SystemBody::Ready {
            protocol_version: "0.1".into(),
        };
        let json = serde_json::to_value(&body).expect("serialize");
        assert_eq!(json["kind"], "ready");
        assert_eq!(json["protocol_version"], "0.1");
    }

    #[test]
    fn ready_ok_serializes() {
        let body = SystemBody::ReadyOk;
        let json = serde_json::to_string(&body).expect("serialize");
        assert_eq!(json, r#"{"kind":"ready_ok"}"#);
    }

    #[test]
    fn error_code_round_trips() {
        for code in [
            ErrorCode::ProtocolVersionMismatch,
            ErrorCode::InvalidReady,
            ErrorCode::MalformedEnvelope,
            ErrorCode::BodyNotObject,
            ErrorCode::UnknownKind,
        ] {
            let json = serde_json::to_string(&code).expect("serialize");
            let back: ErrorCode = serde_json::from_str(&json).expect("parse");
            assert_eq!(back, code);
        }
    }

    #[test]
    fn unknown_kind_is_rejected_by_serde() {
        let raw = r#"{"kind":"not_real"}"#;
        let err = serde_json::from_str::<SystemBody>(raw).unwrap_err();
        assert!(err.to_string().contains("not_real") || err.to_string().contains("unknown"));
    }

    #[test]
    fn system_body_rejects_unknown_fields() {
        let raw = r#"{"kind":"ready","protocol_version":"0.1","extra":1}"#;
        let err = serde_json::from_str::<SystemBody>(raw).unwrap_err();
        assert!(err.to_string().contains("extra"));
    }
}
