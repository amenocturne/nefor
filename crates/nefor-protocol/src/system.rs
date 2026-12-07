//! System message bodies (spec §5).
//!
//! Each variant of [`SystemBody`] maps one-to-one to a recognized system
//! `kind` from §5.1–§5.4. Adding a variant is a spec change — the enum is
//! intentionally closed, not `#[non_exhaustive]`.

use serde::{Deserialize, Serialize};

use crate::newtypes::{PluginName, Timestamp};

/// Validated body for `type: "system"` envelopes.
///
/// Serde tags on `kind` drive JSON encoding: `{"kind": "...", ...}`. The
/// enum is closed; extending NCP with a new system message is a minor
/// version bump (§9) that requires a new variant here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SystemBody {
    /// §5.1 — plugin → engine. First message a plugin sends after
    /// connecting; declares the NCP version the plugin speaks. Identity
    /// (`from`) is assigned by the engine from spawn-config, not from the
    /// plugin.
    Ready {
        /// NCP protocol version the plugin implements (SemVer 2.0.0 or
        /// `MAJOR.MINOR` shorthand).
        protocol_version: String,
    },
    /// §5.2 — engine → plugin. Accepts the ready handshake.
    ReadyOk {
        /// Engine implementation version (SemVer 2.0.0, not validated
        /// here — the plugin receiver decides what to do with it).
        engine_version: String,
    },
    /// §5.3 — engine → all. The engine is shutting down.
    Shutdown {
        /// Free-form explanation of why the engine is shutting down.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Milliseconds between this broadcast and forced connection close.
        #[serde(skip_serializing_if = "Option::is_none")]
        grace_ms: Option<u64>,
    },
    /// §5.4 — engine → one plugin. Protocol-level error report.
    Error {
        /// Machine-readable error code drawn from §8.
        code: ErrorCode,
        /// Human-readable explanation.
        message: String,
        /// Delivery facts of the offending message, if attributable.
        #[serde(skip_serializing_if = "Option::is_none")]
        offending: Option<Offending>,
    },
}

/// Error codes carried by `error.code` (§8).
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
    /// Plugin's receive queue was full; engine dropped a message.
    QueueOverflow,
    /// Plugin exceeded per-connection rate limits.
    RateLimited,
    /// The host failed while handling this plugin's output (for example its
    /// Lua ingress callback raised). The message names the failure; the
    /// plugin's output was not published.
    HostError,
}

/// Delivery-fact pair identifying the message that caused an [`ErrorCode`].
/// Absent when the error cannot be attributed to a specific message
/// (e.g. connection-level framing errors).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offending {
    /// Identity the engine assigned (or would have assigned) to the
    /// offending message.
    pub from: PluginName,
    /// Timestamp the engine stamped (or would have stamped).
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
        let body = SystemBody::ReadyOk {
            engine_version: "0.1.0".into(),
        };
        let json = serde_json::to_string(&body).expect("serialize");
        assert_eq!(json, r#"{"kind":"ready_ok","engine_version":"0.1.0"}"#);
    }

    #[test]
    fn shutdown_omits_none_fields() {
        let body = SystemBody::Shutdown {
            reason: None,
            grace_ms: None,
        };
        let json = serde_json::to_string(&body).expect("serialize");
        assert_eq!(json, r#"{"kind":"shutdown"}"#);
    }

    #[test]
    fn error_code_round_trips() {
        for code in [
            ErrorCode::ProtocolVersionMismatch,
            ErrorCode::InvalidReady,
            ErrorCode::MalformedEnvelope,
            ErrorCode::BodyNotObject,
            ErrorCode::UnknownKind,
            ErrorCode::QueueOverflow,
            ErrorCode::RateLimited,
            ErrorCode::HostError,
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
