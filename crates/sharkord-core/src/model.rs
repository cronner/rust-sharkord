use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Placeholder account the server moves a deleted user's messages and files to.
pub const DELETED_USER_NAME: &str = "__deleted_user__";

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JoinData {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub own_user_id: i64,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub users: Vec<User>,
    #[serde(default)]
    pub roles: Vec<Value>,
    #[serde(default)]
    pub emojis: Vec<Value>,
    #[serde(default)]
    pub public_settings: Value,
    #[serde(default)]
    pub read_states: HashMap<String, i64>,
    #[serde(default)]
    pub voice_map: Value,
    #[serde(default)]
    pub direct_messages: Vec<DirectMessage>,
    #[serde(default)]
    pub external_streams_map: Value,
    #[serde(default)]
    pub show_welcome_dialog: bool,
    #[serde(default)]
    pub own_user_password_set: bool,
}

impl JoinData {
    pub fn unread(&self, channel_id: i64) -> i64 {
        self.read_states
            .get(&channel_id.to_string())
            .copied()
            .unwrap_or(0)
    }
}

/// One direct-message conversation as returned by `others.joinServer`.
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DirectMessage {
    pub channel_id: i64,
    /// The other participant's user id.
    pub user_id: i64,
    #[serde(default)]
    pub last_message_at: i64,
    #[serde(default)]
    pub closed_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: i64,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub is_dm: bool,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

impl Channel {
    pub fn is_text(&self) -> bool {
        self.kind.eq_ignore_ascii_case("TEXT")
    }
    pub fn is_voice(&self) -> bool {
        self.kind.eq_ignore_ascii_case("VOICE")
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub profile_color: Option<String>,
    #[serde(default)]
    pub bio: Option<String>,
    #[serde(default)]
    pub avatar_id: Option<i64>,
    #[serde(default)]
    pub avatar: Option<Value>,
    #[serde(default)]
    pub banner_id: Option<i64>,
    #[serde(default)]
    pub banner: Option<Value>,
    #[serde(default)]
    pub banned: bool,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub role_ids: Vec<i64>,
}

impl User {
    pub fn is_deleted(&self) -> bool {
        self.name == DELETED_USER_NAME
    }
    pub fn is_online(&self) -> bool {
        self.status.as_deref() == Some("online")
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: i64,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub user_id: Option<i64>,
    #[serde(default)]
    pub channel_id: i64,
    #[serde(default)]
    pub parent_message_id: Option<i64>,
    #[serde(default)]
    pub reply_to_message_id: Option<i64>,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub editable: Option<bool>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub edited_at: Option<i64>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub files: Vec<Value>,
    #[serde(default)]
    pub reactions: Vec<Value>,
    #[serde(default)]
    pub reply_count: Option<i64>,
    #[serde(default)]
    pub reply_user_ids: Vec<i64>,
    #[serde(default)]
    pub reply_to: Option<Value>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

impl Message {
    pub fn plain_text(&self) -> String {
        crate::html::html_to_text(self.content.as_deref().unwrap_or(""))
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MessagesPage {
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub has_more: Option<bool>,
    #[serde(default)]
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MessageDeleted {
    #[serde(default)]
    pub message_id: i64,
    #[serde(default)]
    pub channel_id: i64,
    #[serde(default)]
    pub parent_message_id: Option<i64>,
}
