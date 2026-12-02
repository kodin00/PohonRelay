//! Control port JSON messages.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::frame::FrameError;

/// Messages the relay accepts from the host mod.
/// Unknown fields are ignored (serde default, no `deny_unknown_fields`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModMessage {
    Hello {
        protocol: i64,
        #[serde(default)]
        token: Option<String>,
        #[serde(default)]
        mod_version: Option<String>,
        #[serde(default)]
        mc_version: Option<String>,
    },
    Accept {
        session_id: String,
        conn_id: String,
    },
    Ping {},
}

/// Messages the relay sends to the host mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMessage {
    Welcome {
        session_id: String,
        domain: String,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
    Incoming {
        conn_id: String,
        remote_addr: String,
    },
    Pong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadProtocol,
    BadToken,
    TooManySessions,
    ServerFull,
    Internal,
}

/// Parses a frame payload.
///
/// - invalid JSON, non-object, or missing string `type` -> `Err` (connection closes)
/// - a `type` the relay does not handle -> `Ok(None)` (frame ignored)
/// - a handled `type` with malformed fields -> `Err`
pub fn parse_mod_message(payload: &[u8]) -> Result<Option<ModMessage>, FrameError> {
    let v: Value =
        serde_json::from_slice(payload).map_err(|e| FrameError::BadJson(e.to_string()))?;
    let ty = v
        .as_object()
        .and_then(|o| o.get("type"))
        .and_then(Value::as_str)
        .ok_or_else(|| FrameError::BadJson("expected object with string \"type\"".into()))?;
    match ty {
        "hello" | "accept" | "ping" => serde_json::from_value(v)
            .map(Some)
            .map_err(|e| FrameError::BadJson(e.to_string())),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hello() {
        let m = parse_mod_message(
            br#"{"type":"hello","protocol":1,"token":null,"mod_version":"0.1.0","mc_version":"1.21.11","extra":[1]}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            m,
            ModMessage::Hello {
                protocol: 1,
                token: None,
                mod_version: Some("0.1.0".into()),
                mc_version: Some("1.21.11".into()),
            }
        );
    }

    #[test]
    fn parses_ping_with_extra_fields() {
        assert_eq!(
            parse_mod_message(br#"{"type":"ping"}"#).unwrap(),
            Some(ModMessage::Ping {})
        );
        assert_eq!(
            parse_mod_message(br#"{"type":"ping","t":5}"#).unwrap(),
            Some(ModMessage::Ping {})
        );
    }

    #[test]
    fn unknown_type_ignored() {
        assert_eq!(
            parse_mod_message(br#"{"type":"future_thing","x":1}"#).unwrap(),
            None
        );
        assert_eq!(parse_mod_message(br#"{"type":"pong"}"#).unwrap(), None);
    }

    #[test]
    fn invalid_rejected() {
        assert!(parse_mod_message(b"not json").is_err());
        assert!(parse_mod_message(b"[1,2]").is_err());
        assert!(parse_mod_message(br#"{"no_type":1}"#).is_err());
        assert!(parse_mod_message(br#"{"type":5}"#).is_err());
        assert!(parse_mod_message(br#"{"type":"accept","session_id":"x"}"#).is_err());
        assert!(parse_mod_message(br#"{"type":"hello","protocol":"1"}"#).is_err());
    }

    #[test]
    fn serializes_relay_messages() {
        let s = |m: &RelayMessage| serde_json::to_value(m).unwrap();
        assert_eq!(s(&RelayMessage::Pong), serde_json::json!({"type":"pong"}));
        assert_eq!(
            s(&RelayMessage::Error {
                code: ErrorCode::TooManySessions,
                message: "m".into()
            }),
            serde_json::json!({"type":"error","code":"too_many_sessions","message":"m"})
        );
        assert_eq!(
            s(&RelayMessage::Incoming {
                conn_id: "c".into(),
                remote_addr: "1.2.3.4:5".into()
            }),
            serde_json::json!({"type":"incoming","conn_id":"c","remote_addr":"1.2.3.4:5"})
        );
        assert_eq!(
            s(&RelayMessage::Welcome {
                session_id: "s".into(),
                domain: "d".into()
            }),
            serde_json::json!({"type":"welcome","session_id":"s","domain":"d"})
        );
    }
}
