//! Wire protocol for the Sharkord server: tRPC v11 JSON frames over WebSocket,
//! HTTP login shaping and input builders. Pure functions only.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error::CoreError;
use crate::model::{JoinData, Message, MessagesPage};

/// Version reported to the server in `others.joinServer`.
pub const CLIENT_VERSION: &str = "0.0.34";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handshake {
    pub handshake_hash: String,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub server_version: String,
}

pub fn parse_handshake(value: Value) -> Result<Handshake, CoreError> {
    serde_json::from_value(value).map_err(|e| CoreError::Json(format!("handshake: {e}")))
}

pub fn join_server_input(handshake_hash: &str, password: Option<&str>, locale: &str) -> Value {
    let mut input = json!({
        "handshakeHash": handshake_hash,
        "locale": locale,
        "clientVersion": CLIENT_VERSION,
    });
    if let Some(pw) = password {
        if !pw.is_empty() {
            input["password"] = json!(pw);
        }
    }
    input
}

pub fn parse_join(value: Value) -> Result<JoinData, CoreError> {
    serde_json::from_value(value).map_err(|e| CoreError::Json(format!("joinServer: {e}")))
}

pub fn parse_messages_page(value: Value) -> Result<Vec<Message>, CoreError> {
    let page: MessagesPage = serde_json::from_value(value)
        .map_err(|e| CoreError::Json(format!("messages.get: {e}")))?;
    Ok(page.messages)
}

/// First frame sent after the WebSocket opens: the JWT connection params.
pub fn connection_params_frame(token: &str) -> String {
    json!({ "method": "connectionParams", "data": { "token": token } }).to_string()
}

fn call_frame(id: u64, method: &str, path: &str, input: Option<Value>) -> String {
    let mut params = Map::new();
    params.insert("path".to_string(), Value::String(path.to_string()));
    if let Some(input) = input {
        params.insert("input".to_string(), input);
    }
    json!({ "id": id, "method": method, "params": params }).to_string()
}

pub fn query_frame(id: u64, path: &str, input: Option<Value>) -> String {
    call_frame(id, "query", path, input)
}

pub fn mutation_frame(id: u64, path: &str, input: Option<Value>) -> String {
    call_frame(id, "mutation", path, input)
}

pub fn subscription_frame(id: u64, path: &str, input: Option<Value>) -> String {
    call_frame(id, "subscription", path, input)
}

/// One incoming WebSocket text frame, decoded.
#[derive(Debug, Clone, PartialEq)]
pub enum TrpcIncoming {
    /// Server keep-alive; answer with `PONG`.
    Ping,
    Pong,
    Reconnect,
    Started { id: u64 },
    /// Query/mutation result or subscription data.
    Data { id: u64, data: Value },
    Error {
        id: Option<u64>,
        code: String,
        message: String,
    },
    Stopped { id: u64 },
    Ignore,
}

impl TrpcIncoming {
    pub fn error_text(&self) -> Option<String> {
        match self {
            TrpcIncoming::Error { code, message, .. } => Some(format!("{code}: {message}")),
            _ => None,
        }
    }
}

pub fn parse_incoming(text: &str) -> TrpcIncoming {
    if text == "PING" {
        return TrpcIncoming::Ping;
    }
    if text == "PONG" {
        return TrpcIncoming::Pong;
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return TrpcIncoming::Ignore;
    };
    if value.get("method").and_then(Value::as_str) == Some("reconnect") {
        return TrpcIncoming::Reconnect;
    }
    let id = value.get("id").and_then(Value::as_u64);

    if let Some(err) = value.get("error") {
        let json = err.get("json").unwrap_or(err);
        let message = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("ukendt fejl")
            .to_string();
        let code = json
            .get("data")
            .and_then(|d| d.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("INTERNAL_SERVER_ERROR")
            .to_string();
        return TrpcIncoming::Error { id, code, message };
    }

    let Some(id) = id else {
        return TrpcIncoming::Ignore;
    };
    let Some(result) = value.get("result") else {
        return TrpcIncoming::Ignore;
    };
    match result.get("type").and_then(Value::as_str).unwrap_or("") {
        "started" => TrpcIncoming::Started { id },
        "data" => TrpcIncoming::Data {
            id,
            data: result.get("data").cloned().unwrap_or(Value::Null),
        },
        "stopped" => TrpcIncoming::Stopped { id },
        _ => TrpcIncoming::Ignore,
    }
}

pub fn get_messages_input(channel_id: i64, limit: i64) -> Value {
    json!({ "channelId": channel_id, "limit": limit })
}

pub fn send_message_input(channel_id: i64, text: &str) -> Value {
    send_message_input_full(channel_id, text, None, None)
}

/// Build `messages.send` input, optionally as an inline reply and/or a thread reply.
pub fn send_message_input_full(
    channel_id: i64,
    text: &str,
    reply_to_message_id: Option<i64>,
    parent_message_id: Option<i64>,
) -> Value {
    let mut input = json!({
        "channelId": channel_id,
        "content": crate::html::plain_to_html(text),
        "files": [],
    });
    if let Some(id) = reply_to_message_id {
        input["replyToMessageId"] = json!(id);
    }
    if let Some(id) = parent_message_id {
        input["parentMessageId"] = json!(id);
    }
    input
}

/// Build `messages.send` input with uploaded file ids from `POST /upload`.
/// The server expects `files` as an array of file ids.
pub fn send_message_input_with_files(
    channel_id: i64,
    text: &str,
    reply_to_message_id: Option<i64>,
    parent_message_id: Option<i64>,
    files: &[String],
) -> Value {
    let mut input =
        send_message_input_full(channel_id, text, reply_to_message_id, parent_message_id);
    if !files.is_empty() {
        input["files"] = json!(files);
    }
    input
}

pub fn get_thread_input(parent_message_id: i64) -> Value {
    json!({ "parentMessageId": parent_message_id })
}

pub fn mark_read_input(channel_id: i64) -> Value {
    json!({ "channelId": channel_id })
}

pub fn edit_message_input(message_id: i64, text: &str) -> Value {
    json!({
        "messageId": message_id,
        "content": crate::html::plain_to_html(text),
    })
}

/// Body for HTTP `POST /login`.
pub fn login_body(identity: &str, password: &str, invite: Option<&str>) -> Value {
    let mut body = json!({
        "identity": identity.trim().to_lowercase(),
        "password": password,
    });
    if let Some(code) = invite {
        let code = code.trim();
        if !code.is_empty() {
            body["invite"] = json!(code);
        }
    }
    body
}

/// Result of a successful `/login` or `/reset-password` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSuccess {
    pub token: String,
    /// One-time recovery code shown after a new account is created or a
    /// password reset. `None` when the server did not issue one.
    pub recovery_code: Option<String>,
}

/// Read `token` and the optional `recoveryCode` from an auth response, or
/// turn the server's error body into a readable message.
fn parse_auth_success(status: u16, text: &str, path: &str) -> Result<AuthSuccess, String> {
    if status == 429 {
        return Err("For mange forsøg. Prøv igen om lidt.".to_string());
    }
    if !(200..300).contains(&status) {
        let value = serde_json::from_str::<Value>(text).ok();
        let field_errors = value
            .as_ref()
            .and_then(|v| v.get("errors").cloned())
            .and_then(|e| e.as_object().cloned())
            .map(|map| {
                let collected: HashMap<String, String> = map
                    .into_iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                    .collect();
                collected.values().cloned().collect::<Vec<_>>().join("; ")
            })
            .filter(|s| !s.is_empty());
        let message = field_errors
            .or_else(|| {
                value
                    .as_ref()
                    .and_then(|v| v.get("error"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| format!("HTTP {status}: {text}"));
        return Err(message);
    }
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("ugyldigt svar fra {path}: {e}"))?;
    let token = value
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("svaret fra {path} manglede token"))?;
    let recovery_code = value
        .get("recoveryCode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    Ok(AuthSuccess {
        token,
        recovery_code,
    })
}

/// Parse the HTTP `/login` response into the token and any recovery code the
/// server issued for a newly created account.
pub fn parse_login_result(status: u16, text: &str) -> Result<AuthSuccess, String> {
    parse_auth_success(status, text, "/login")
}

/// Parse the HTTP `/login` response into a token or a readable error.
pub fn parse_login_response(status: u16, text: &str) -> Result<String, String> {
    parse_login_result(status, text).map(|ok| ok.token)
}

/// Body for HTTP `POST /reset-password`: username or e-mail, the recovery or
/// admin-issued reset code, and the new password.
pub fn reset_password_body(identity: &str, code: &str, password: &str) -> Value {
    json!({
        "identity": identity.trim().to_lowercase(),
        "code": code.trim(),
        "password": password,
    })
}

/// Parse the HTTP `/reset-password` response: a fresh token and, when the
/// server issues them, a new recovery code.
pub fn parse_reset_password_result(status: u16, text: &str) -> Result<AuthSuccess, String> {
    parse_auth_success(status, text, "/reset-password")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_match_trpc_shape() {
        let f = query_frame(3, "messages.get", Some(get_messages_input(5, 50)));
        let v: Value = serde_json::from_str(&f).unwrap();
        assert_eq!(v["id"], 3);
        assert_eq!(v["method"], "query");
        assert_eq!(v["params"]["path"], "messages.get");
        assert_eq!(v["params"]["input"]["channelId"], 5);

        let sub = subscription_frame(9, "messages.onNew", None);
        let v: Value = serde_json::from_str(&sub).unwrap();
        assert_eq!(v["method"], "subscription");
        assert!(v["params"].get("input").is_none());
    }

    #[test]
    fn parses_incoming_frames() {
        assert_eq!(parse_incoming("PING"), TrpcIncoming::Ping);
        assert_eq!(parse_incoming("PONG"), TrpcIncoming::Pong);
        assert_eq!(parse_incoming("not json"), TrpcIncoming::Ignore);
        assert_eq!(
            parse_incoming(r#"{"id":7,"result":{"type":"data","data":{"id":1}}}"#),
            TrpcIncoming::Data {
                id: 7,
                data: json!({"id": 1})
            }
        );
        assert_eq!(
            parse_incoming(r#"{"id":2,"result":{"type":"started"}}"#),
            TrpcIncoming::Started { id: 2 }
        );
        assert_eq!(
            parse_incoming(
                r#"{"id":4,"error":{"json":{"message":"nope","data":{"code":"BAD_REQUEST"}}}}"#
            ),
            TrpcIncoming::Error {
                id: Some(4),
                code: "BAD_REQUEST".to_string(),
                message: "nope".to_string()
            }
        );
    }

    #[test]
    fn edit_message_input_wraps_text_as_html() {
        let input = edit_message_input(7, "ny tekst");
        assert_eq!(input["messageId"], 7);
        assert!(input["content"].as_str().unwrap().contains("ny tekst"));
    }

    #[test]
    fn send_message_input_with_files_sets_file_ids() {
        let input = send_message_input_with_files(5, "", None, None, &["file-id-1".to_string()]);
        assert_eq!(input["channelId"], 5);
        assert_eq!(input["files"], json!(["file-id-1"]));
        assert_eq!(input["content"], "");
        let plain = send_message_input_with_files(5, "hej", Some(2), None, &[]);
        assert_eq!(plain["files"], json!([]));
        assert_eq!(plain["replyToMessageId"], 2);
    }

    #[test]
    fn login_body_trims_and_lowercases_identity() {
        let body = login_body(" Alice ", "pw", Some(""));
        assert_eq!(body["identity"], "alice");
        assert!(body.get("invite").is_none());
        let body = login_body("bob", "pw", Some(" INV "));
        assert_eq!(body["invite"], "INV");
    }

    #[test]
    fn login_response_extracts_token_and_errors() {
        assert_eq!(parse_login_response(200, r#"{"token":"abc"}"#), Ok("abc".into()));
        assert!(parse_login_response(429, "").is_err());
        let err = parse_login_response(400, r#"{"errors":{"identity":"Bad user"}}"#).unwrap_err();
        assert_eq!(err, "Bad user");
    }

    #[test]
    fn login_result_keeps_recovery_code() {
        let ok = parse_login_result(200, r#"{"token":"abc","recoveryCode":" ABCD-EFGH "}"#).unwrap();
        assert_eq!(ok.token, "abc");
        assert_eq!(ok.recovery_code.as_deref(), Some("ABCD-EFGH"));
        let ok = parse_login_result(200, r#"{"token":"abc","recoveryCode":""}"#).unwrap();
        assert_eq!(ok.recovery_code, None);
        // The plain token helper keeps working for existing callers.
        assert_eq!(
            parse_login_response(200, r#"{"token":"t","recoveryCode":"R"}"#),
            Ok("t".into())
        );
    }

    #[test]
    fn reset_password_body_and_response() {
        let body = reset_password_body(" Alice ", " AB12-CD34 ", "hemmeligt");
        assert_eq!(body["identity"], "alice");
        assert_eq!(body["code"], "AB12-CD34");
        assert_eq!(body["password"], "hemmeligt");

        let ok = parse_reset_password_result(
            200,
            r#"{"success":true,"token":"new","recoveryCode":"NEW1-CODE"}"#,
        )
        .unwrap();
        assert_eq!(ok.token, "new");
        assert_eq!(ok.recovery_code.as_deref(), Some("NEW1-CODE"));

        let err = parse_reset_password_result(
            400,
            r#"{"errors":{"code":"Invalid identity or recovery code"}}"#,
        )
        .unwrap_err();
        assert_eq!(err, "Invalid identity or recovery code");
        assert!(parse_reset_password_result(429, r#"{"error":"Too many"}"#)
            .unwrap_err()
            .contains("For mange forsøg"));
        assert_eq!(
            parse_reset_password_result(400, r#"{"error":"Reset is disabled"}"#).unwrap_err(),
            "Reset is disabled"
        );
    }
}
