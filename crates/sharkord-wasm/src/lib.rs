//! WebAssembly front for Sharkord.
//!
//! The whole tRPC state machine (handshake, join, subscriptions, message
//! loading, sending) and the client state run here, compiled from the same
//! `sharkord-core` crate as the desktop client. The browser only moves bytes
//! (fetch + WebSocket) and renders the JSON view.
//!
//! ABI (no wasm-bindgen): JS writes UTF-8 JSON into linear memory with
//! `shark_alloc`, calls `shark_dispatch`, reads a length-prefixed JSON reply
//! (4-byte LE length + UTF-8) and frees it with `shark_free_result`.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use sharkord_core::protocol::{self, TrpcIncoming};
use sharkord_core::state::{ClientState, SubscriptionKind};
use sharkord_core::url;

enum Pending {
    Handshake,
    Join,
    GetMessages { channel_id: i64 },
    Other,
}

struct WasmClient {
    base_url: String,
    token: Option<String>,
    server_password: Option<String>,
    locale: String,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    subs: HashMap<u64, SubscriptionKind>,
    state: Option<ClientState>,
    status: String,
    error: Option<String>,
}

#[derive(Default)]
struct Reply {
    send: Vec<String>,
    events: Vec<Value>,
    error: Option<String>,
    ws_url: Option<String>,
    http: Option<Value>,
}

fn event_error(message: impl Into<String>) -> Value {
    json!({ "type": "error", "message": message.into() })
}

impl WasmClient {
    fn new(base_url: &str) -> Self {
        WasmClient {
            base_url: url::normalize_base_url(base_url),
            token: None,
            server_password: None,
            locale: "en".to_string(),
            next_id: 1,
            pending: HashMap::new(),
            subs: HashMap::new(),
            state: None,
            status: "idle".to_string(),
            error: None,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn view(&self) -> Value {
        let mut view = match &self.state {
            Some(state) if self.status == "connected" => state.view(),
            _ => json!({}),
        };
        view["status"] = json!(self.status);
        view["base_url"] = json!(self.base_url);
        view["error"] = json!(self.error);
        view
    }

    fn reply_json(&self, reply: Reply) -> Value {
        let mut out = json!({
            "send": reply.send,
            "events": reply.events,
            "error": reply.error,
            "view": self.view(),
        });
        if let Some(ws_url) = reply.ws_url {
            out["ws_url"] = json!(ws_url);
        }
        if let Some(http) = reply.http {
            out["http"] = http;
        }
        out
    }

    fn dispatch(&mut self, input: &Value) -> Value {
        let cmd = input.get("cmd").and_then(Value::as_str).unwrap_or("");
        let mut reply = Reply::default();

        match cmd {
            "new" => {
                let base = input.get("base_url").and_then(Value::as_str).unwrap_or("");
                *self = WasmClient::new(base);
            }
            "login_body" => {
                let base = input.get("base_url").and_then(Value::as_str).unwrap_or("");
                self.base_url = url::normalize_base_url(base);
                let identity = input.get("identity").and_then(Value::as_str).unwrap_or("");
                let password = input.get("password").and_then(Value::as_str).unwrap_or("");
                let invite = input.get("invite").and_then(Value::as_str);
                let body = protocol::login_body(identity, password, invite);
                reply.http = Some(json!({
                    "url": format!("{}/login", self.base_url),
                    "body": body,
                }));
            }
            "login_result" => {
                let status = input.get("status").and_then(Value::as_u64).unwrap_or(500) as u16;
                let text = input.get("text").and_then(Value::as_str).unwrap_or("");
                match protocol::parse_login_response(status, text) {
                    Ok(token) => {
                        reply.send = self.begin_connection(&token, None);
                        reply.ws_url = Some(url::ws_url(&self.base_url));
                    }
                    Err(msg) => {
                        self.error = Some(msg.clone());
                        self.status = "idle".to_string();
                        reply.error = Some(msg);
                    }
                }
            }
            "use_password" => {
                let password = input.get("password").and_then(Value::as_str).unwrap_or("");
                match self.token.clone() {
                    Some(token) => {
                        reply.send = self.begin_connection(&token, Some(password.to_string()));
                        reply.ws_url = Some(url::ws_url(&self.base_url));
                    }
                    None => reply.error = Some("ingen session at genoptage".to_string()),
                }
            }
            "ws_message" => {
                let text = input.get("text").and_then(Value::as_str).unwrap_or("");
                self.on_ws_text(text, &mut reply);
            }
            "ws_closed" => {
                let reason = input
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("forbindelsen blev lukket");
                self.on_ws_closed(reason, &mut reply);
            }
            "action" => self.on_action(input, &mut reply),
            _ => {
                self.error = None;
                reply.error = Some(format!("ukendt kommando: {cmd}"));
            }
        }

        self.reply_json(reply)
    }

    fn begin_connection(&mut self, token: &str, server_password: Option<String>) -> Vec<String> {
        self.pending.clear();
        self.subs.clear();
        self.state = None;
        self.status = "connecting".to_string();
        self.error = None;
        self.token = Some(token.to_string());
        self.server_password = server_password;
        self.next_id = 1;
        let hs = self.alloc_id();
        self.pending.insert(hs, Pending::Handshake);
        vec![
            protocol::connection_params_frame(token),
            protocol::query_frame(hs, "others.handshake", None),
        ]
    }

    fn fail(&mut self, message: String, reply: &mut Reply) {
        self.status = "error".to_string();
        self.error = Some(message.clone());
        self.state = None;
        self.pending.clear();
        self.subs.clear();
        reply.events.push(event_error(message));
    }

    fn on_ws_closed(&mut self, reason: &str, reply: &mut Reply) {
        if self.status == "connecting" || self.status == "connected" {
            self.fail(
                format!("Forbindelsen blev lukket: {reason}"),
                reply,
            );
        }
    }

    fn on_ws_text(&mut self, text: &str, reply: &mut Reply) {
        match protocol::parse_incoming(text) {
            TrpcIncoming::Ping => reply.send.push("PONG".to_string()),
            TrpcIncoming::Pong
            | TrpcIncoming::Reconnect
            | TrpcIncoming::Ignore
            | TrpcIncoming::Started { .. } => {}
            TrpcIncoming::Stopped { id } => {
                self.subs.remove(&id);
            }
            TrpcIncoming::Data { id, data } => {
                if let Some(kind) = self.subs.get(&id).copied() {
                    if let Some(event) = kind.map(data) {
                        if let Some(state) = self.state.as_mut() {
                            state.apply(event);
                        }
                    }
                } else if let Some(pending) = self.pending.remove(&id) {
                    self.on_reply(pending, data, reply);
                }
            }
            TrpcIncoming::Error { id, code, message } => {
                let msg = format!("{code}: {message}");
                match id {
                    Some(id) => {
                        if self.subs.remove(&id).is_some() {
                            reply.events.push(event_error(msg));
                        } else if let Some(pending) = self.pending.remove(&id) {
                            self.on_reply_error(pending, msg, reply);
                        }
                    }
                    None => self.fail(msg, reply),
                }
            }
        }
    }

    fn on_reply_error(&mut self, pending: Pending, message: String, reply: &mut Reply) {
        match pending {
            Pending::Handshake | Pending::Join => self.fail(message, reply),
            Pending::GetMessages { channel_id } => {
                if let Some(state) = self.state.as_mut() {
                    if state.selected_channel == Some(channel_id) {
                        state.messages_loading = false;
                    }
                }
                reply.events.push(event_error(message));
            }
            Pending::Other => reply.events.push(event_error(message)),
        }
    }

    fn on_reply(&mut self, pending: Pending, data: Value, reply: &mut Reply) {
        match pending {
            Pending::Handshake => match protocol::parse_handshake(data) {
                Ok(handshake) => {
                    let password = self
                        .server_password
                        .as_deref()
                        .filter(|p| !p.is_empty());
                    if handshake.has_password && password.is_none() {
                        self.status = "needs_password".to_string();
                        reply.events.push(json!({ "type": "needs_password" }));
                        return;
                    }
                    let input =
                        protocol::join_server_input(&handshake.handshake_hash, password, &self.locale);
                    let id = self.alloc_id();
                    self.pending.insert(id, Pending::Join);
                    reply
                        .send
                        .push(protocol::query_frame(id, "others.joinServer", Some(input)));
                }
                Err(e) => self.fail(e.to_string(), reply),
            },
            Pending::Join => match protocol::parse_join(data) {
                Ok(join) => {
                    let mut state = ClientState::from_join(&join);
                    for kind in SubscriptionKind::ALL {
                        let id = self.alloc_id();
                        self.subs.insert(id, kind);
                        reply
                            .send
                            .push(protocol::subscription_frame(id, kind.path(), None));
                    }
                    if let Some(channel_id) = state.first_text_channel() {
                        state.select_channel(channel_id);
                        let id = self.alloc_id();
                        self.pending
                            .insert(id, Pending::GetMessages { channel_id });
                        reply.send.push(protocol::query_frame(
                            id,
                            "messages.get",
                            Some(protocol::get_messages_input(channel_id, 100)),
                        ));
                    }
                    self.state = Some(state);
                    self.status = "connected".to_string();
                    reply.events.push(json!({ "type": "connected" }));
                }
                Err(e) => self.fail(e.to_string(), reply),
            },
            Pending::GetMessages { channel_id } => match protocol::parse_messages_page(data) {
                Ok(messages) => {
                    let mut marked = false;
                    if let Some(state) = self.state.as_mut() {
                        marked = state.set_messages(channel_id, messages);
                    }
                    if marked {
                        let id = self.alloc_id();
                        self.pending.insert(id, Pending::Other);
                        reply.send.push(protocol::mutation_frame(
                            id,
                            "channels.markAsRead",
                            Some(protocol::mark_read_input(channel_id)),
                        ));
                    }
                }
                Err(e) => {
                    if let Some(state) = self.state.as_mut() {
                        if state.selected_channel == Some(channel_id) {
                            state.messages_loading = false;
                        }
                    }
                    reply.events.push(event_error(e.to_string()));
                }
            },
            Pending::Other => {}
        }
    }

    fn on_action(&mut self, input: &Value, reply: &mut Reply) {
        let action = input.get("action").and_then(Value::as_str).unwrap_or("");
        match action {
            "select_channel" => {
                let Some(channel_id) = input.get("channel_id").and_then(Value::as_i64) else {
                    reply.error = Some("manglende channel_id".to_string());
                    return;
                };
                let Some(state) = self.state.as_mut() else {
                    return;
                };
                let Some(channel) = state.channel(channel_id) else {
                    return;
                };
                if !channel.is_text() || channel.is_dm {
                    return;
                }
                state.select_channel(channel_id);
                let id = self.alloc_id();
                self.pending
                    .insert(id, Pending::GetMessages { channel_id });
                reply.send.push(protocol::query_frame(
                    id,
                    "messages.get",
                    Some(protocol::get_messages_input(channel_id, 100)),
                ));
            }
            "send_message" => {
                let text = input.get("text").and_then(Value::as_str).unwrap_or("");
                if text.trim().is_empty() {
                    return;
                }
                let Some(channel_id) = self.state.as_ref().and_then(|s| s.selected_channel) else {
                    return;
                };
                let id = self.alloc_id();
                self.pending.insert(id, Pending::Other);
                reply.send.push(protocol::mutation_frame(
                    id,
                    "messages.send",
                    Some(protocol::send_message_input(channel_id, text)),
                ));
            }
            "mark_read" => {
                let Some(channel_id) = input.get("channel_id").and_then(Value::as_i64) else {
                    return;
                };
                let id = self.alloc_id();
                self.pending.insert(id, Pending::Other);
                reply.send.push(protocol::mutation_frame(
                    id,
                    "channels.markAsRead",
                    Some(protocol::mark_read_input(channel_id)),
                ));
            }
            "disconnect" => {
                self.status = "idle".to_string();
                self.error = None;
                self.state = None;
                self.token = None;
                self.server_password = None;
                self.pending.clear();
                self.subs.clear();
            }
            _ => reply.error = Some(format!("ukendt handling: {action}")),
        }
    }
}

static CLIENT: Mutex<Option<WasmClient>> = Mutex::new(None);

/// Run one JSON command and return the JSON reply. Used by the wasm ABI and tests.
pub fn dispatch_json(input: &str) -> String {
    let reply = match serde_json::from_str::<Value>(input) {
        Ok(value) => {
            let mut guard = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(WasmClient::new(""));
            }
            guard.as_mut().unwrap().dispatch(&value)
        }
        Err(_) => json!({
            "send": [],
            "events": [],
            "error": "ugyldig JSON-kommando",
            "view": {},
        }),
    };
    reply.to_string()
}

/// Initialise the process-global web client (used by tests and JS).
pub fn reset_global(base_url: &str) {
    let mut guard = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(WasmClient::new(base_url));
}

fn to_js(json: String) -> *mut u8 {
    let bytes = json.into_bytes();
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&bytes);
    Box::into_raw(out.into_boxed_slice()) as *mut u8
}

#[no_mangle]
pub extern "C" fn shark_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// # Safety
///
/// `ptr` must be null or a pointer returned by [`shark_alloc`] for the
/// same `len`, and it must not be used again after this call.
#[no_mangle]
pub unsafe extern "C" fn shark_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: shark_alloc allocated a Vec<u8> with this pointer and capacity
        // `len` and leaked it; JS calls this once with the same pointer and length.
        drop(Vec::from_raw_parts(ptr, len, len));
    }
}

/// # Safety
///
/// `ptr` must be null or point to `len` initialized bytes from
/// [`shark_alloc`] with the same `len`; the buffer is consumed (freed) by
/// this call. The returned pointer must be freed with [`shark_free_result`].
#[no_mangle]
pub unsafe extern "C" fn shark_dispatch(ptr: *mut u8, len: usize) -> *mut u8 {
    let input = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        // SAFETY: the caller passes a buffer from shark_alloc(len) and gives
        // ownership to this call; length and capacity are both `len`.
        Vec::from_raw_parts(ptr, len, len)
    };
    let text = String::from_utf8_lossy(&input);
    to_js(dispatch_json(&text))
}

/// # Safety
///
/// `ptr` must be null or a pointer returned by a previous call to
/// [`shark_dispatch`], and it must not be used again after this call.
#[no_mangle]
pub unsafe extern "C" fn shark_free_result(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: to_js returned a Box<[u8]> whose first four bytes hold the payload
    // length in little endian, so the pointer and total length match the boxed
    // slice exactly; the box is reclaimed once here.
    let len = u32::from_le_bytes([*ptr, *ptr.add(1), *ptr.add(2), *ptr.add(3)]) as usize + 4;
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_id(frame: &str) -> u64 {
        let v: Value = serde_json::from_str(frame).unwrap();
        v["id"].as_u64().unwrap()
    }

    fn frame_path(frame: &str) -> Option<String> {
        let v: Value = serde_json::from_str(frame).ok()?;
        v["params"]["path"].as_str().map(str::to_string)
    }

    fn reply(client: &mut WasmClient, input: Value) -> Value {
        client.dispatch(&input)
    }

    fn logged_in_client() -> (WasmClient, Value, u64) {
        let mut client = WasmClient::new("http://localhost:4991");
        let r = reply(
            &mut client,
            json!({ "cmd": "login_result", "status": 200, "text": r#"{"token":"jwt-1"}"# }),
        );
        assert_eq!(r["ws_url"], "ws://localhost:4991/?connectionParams=1");
        assert_eq!(r["send"].as_array().unwrap().len(), 2);
        let hs_id = frame_id(r["send"][1].as_str().unwrap());
        let r = reply(
            &mut client,
            json!({ "cmd": "ws_message", "text": format!(r#"{{"id":{hs_id},"result":{{"type":"data","data":{{"handshakeHash":"hash","hasPassword":false,"serverVersion":"0.0.34"}}}}}}"#) }),
        );
        let join_frame = r["send"][0].as_str().unwrap();
        assert_eq!(frame_path(join_frame).as_deref(), Some("others.joinServer"));
        let join_id = frame_id(join_frame);
        let join = json!({
            "serverId": "srv",
            "serverName": "Testserver",
            "ownUserId": 1,
            "categories": [{ "id": 10, "name": "Info", "position": 1, "createdAt": 1 }],
            "channels": [
                { "id": 5, "type": "TEXT", "name": "general", "position": 1, "categoryId": 10, "createdAt": 1 },
                { "id": 6, "type": "TEXT", "name": "random", "position": 2, "categoryId": 10, "createdAt": 1 },
                { "id": 7, "type": "VOICE", "name": "tale", "position": 3, "createdAt": 1 }
            ],
            "users": [{ "id": 1, "name": "alice", "status": "online", "createdAt": 1 }],
            "roles": [], "emojis": [], "publicSettings": {}, "voiceMap": {}, "directMessages": [],
            "readStates": { "5": 0, "6": 3 }
        });
        let r = reply(
            &mut client,
            json!({ "cmd": "ws_message", "text": format!(r#"{{"id":{join_id},"result":{{"type":"data","data":{join}}}}}"#) }),
        );
        (client, r, join_id)
    }

    #[test]
    fn login_body_builds_http_request() {
        let mut client = WasmClient::new("");
        let r = reply(
            &mut client,
            json!({ "cmd": "login_body", "base_url": "example.com/", "identity": " Alice ", "password": "pw", "invite": "" }),
        );
        assert_eq!(r["http"]["url"], "https://example.com/login");
        assert_eq!(r["http"]["body"]["identity"], "alice");
        assert_eq!(r["http"]["body"]["password"], "pw");
        assert!(r["http"]["body"].get("invite").is_none());
    }

    #[test]
    fn full_join_flow_and_message_render() {
        let (mut client, r, _) = logged_in_client();
        assert_eq!(r["view"]["status"], "connected");
        assert_eq!(r["view"]["server_name"], "Testserver");
        assert_eq!(r["view"]["selected_channel"], 5);
        assert_eq!(r["view"]["unread"]["6"], 3);
        let sends = r["send"].as_array().unwrap();
        // One subscription frame per kind plus the messages.get query.
        assert_eq!(sends.len(), SubscriptionKind::ALL.len() + 1);
        let msgs_frame = sends
            .iter()
            .filter_map(|f| f.as_str())
            .find(|f| frame_path(f).as_deref() == Some("messages.get"))
            .unwrap();
        let msgs_id = frame_id(msgs_frame);

        let r = reply(
            &mut client,
            json!({ "cmd": "ws_message", "text": format!(r#"{{"id":{msgs_id},"result":{{"type":"data","data":{{"messages":[{{"id":2,"channelId":5,"userId":1,"content":"<p>hej</p>","createdAt":200}},{{"id":1,"channelId":5,"userId":1,"content":"<p>først</p>","createdAt":100}}],"hasMore":false}}}}}}"#) }),
        );
        assert_eq!(r["view"]["messages_loading"], false);
        assert_eq!(r["view"]["messages"][0]["text"], "først");
        assert_eq!(r["view"]["messages"][1]["author"], "alice");
        assert_eq!(frame_path(r["send"][0].as_str().unwrap()).as_deref(), Some("channels.markAsRead"));
    }

    #[test]
    fn live_events_and_send_action() {
        let (mut client, r, _) = logged_in_client();
        let sends = r["send"].as_array().unwrap();
        let new_sub = sends
            .iter()
            .filter_map(|f| f.as_str())
            .find(|f| frame_path(f).as_deref() == Some("messages.onNew"))
            .unwrap();
        let sub_id = frame_id(new_sub);

        // Message in the open channel appears immediately.
        let r = reply(
            &mut client,
            json!({ "cmd": "ws_message", "text": format!(r#"{{"id":{sub_id},"result":{{"type":"data","data":{{"id":9,"channelId":5,"userId":1,"content":"<p>live</p>","createdAt":300}}}}}}"#) }),
        );
        assert_eq!(r["view"]["messages"][0]["text"], "live");

        // Message in another channel bumps the unread badge.
        let r = reply(
            &mut client,
            json!({ "cmd": "ws_message", "text": format!(r#"{{"id":{sub_id},"result":{{"type":"data","data":{{"id":10,"channelId":6,"userId":1,"content":"<p>andet</p>","createdAt":301}}}}}}"#) }),
        );
        assert_eq!(r["view"]["unread"]["6"], 4);

        // Server ping is answered.
        let r = reply(&mut client, json!({ "cmd": "ws_message", "text": "PING" }));
        assert_eq!(r["send"][0], "PONG");

        // Sending a message emits the tRPC mutation.
        let r = reply(
            &mut client,
            json!({ "cmd": "action", "action": "send_message", "text": "hej verden" }),
        );
        let frame = r["send"][0].as_str().unwrap();
        assert_eq!(frame_path(frame).as_deref(), Some("messages.send"));
        let v: Value = serde_json::from_str(frame).unwrap();
        assert_eq!(v["params"]["input"]["content"], "hej verden");
        assert_eq!(v["method"], "mutation");
    }

    #[test]
    fn server_password_flow() {
        let mut client = WasmClient::new("http://localhost:4991");
        let r = reply(
            &mut client,
            json!({ "cmd": "login_result", "status": 200, "text": r#"{"token":"jwt-2"}"# }),
        );
        let hs_id = frame_id(r["send"][1].as_str().unwrap());
        let r = reply(
            &mut client,
            json!({ "cmd": "ws_message", "text": format!(r#"{{"id":{hs_id},"result":{{"type":"data","data":{{"handshakeHash":"hash","hasPassword":true}}}}}}"#) }),
        );
        assert_eq!(r["view"]["status"], "needs_password");
        assert_eq!(r["events"][0]["type"], "needs_password");

        let r = reply(&mut client, json!({ "cmd": "use_password", "password": "hemmelig" }));
        assert_eq!(r["send"].as_array().unwrap().len(), 2);
        assert_eq!(r["ws_url"], "ws://localhost:4991/?connectionParams=1");
    }

    #[test]
    fn login_error_is_reported() {
        let mut client = WasmClient::new("");
        let r = reply(
            &mut client,
            json!({ "cmd": "login_result", "status": 400, "text": r#"{"errors":{"password":"Forkert adgangskode"}}"# }),
        );
        assert_eq!(r["error"], "Forkert adgangskode");
        assert_eq!(r["view"]["status"], "idle");
    }

    #[test]
    fn global_abi_dispatch_roundtrip() {
        reset_global("http://localhost:4991");
        let out = dispatch_json(r#"{"cmd":"login_body","identity":"a","password":"b"}"#);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["http"]["url"], "http://localhost:4991/login");
        let bad: Value = serde_json::from_str(&dispatch_json("not json")).unwrap();
        assert!(bad["error"].is_string());
    }
}
