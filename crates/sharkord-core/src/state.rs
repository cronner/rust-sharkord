//! Client state shared by all fronts: channels, members, unread counts and
//! the open channel's messages. No I/O, no time, no threads.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::model::{Category, Channel, DirectMessage, JoinData, Message, User, DELETED_USER_NAME};

#[derive(Debug, Clone)]
pub enum SessionEvent {
    NewMessage(Message),
    MessageUpdated(Message),
    MessageDeleted {
        message_id: i64,
        channel_id: i64,
        parent_message_id: Option<i64>,
    },
    ThreadReplyCountUpdated {
        message_id: i64,
        channel_id: i64,
        reply_count: i64,
        reply_user_ids: Vec<i64>,
    },
    UserJoined(User),
    UserLeft(i64),
    UserUpdated(User),
    ChannelCreated(Channel),
    ChannelUpdated(Channel),
    ChannelDeleted(i64),
    CategoryCreated(Category),
    CategoryUpdated(Category),
    CategoryDeleted(i64),
    DmConversationUpdated(DirectMessage),
    ThreadFollowUpdated {
        parent_message_id: i64,
        channel_id: i64,
        unread_count: i64,
        has_unread_mention: bool,
        thread: Option<Value>,
    },
    ServerSettingsUpdated(Value),
    VoiceUserJoined {
        channel_id: i64,
        user_id: i64,
        state: VoiceUserState,
    },
    VoiceUserLeft {
        channel_id: i64,
        user_id: i64,
    },
    VoiceUserStateUpdated {
        channel_id: i64,
        user_id: i64,
        state: VoiceUserState,
    },
    VoiceChannelStateUpdated {
        channel_id: i64,
        active_since: Option<i64>,
    },
    VoiceReaction {
        channel_id: i64,
        user_id: i64,
        emoji: String,
    },
    PluginPush {
        plugin_id: String,
        data: Value,
    },
    PluginComponentsChanged(Vec<String>),
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceUserState {
    #[serde(default)]
    pub mic_muted: bool,
    #[serde(default)]
    pub sound_muted: bool,
    #[serde(default)]
    pub webcam_enabled: bool,
    #[serde(default)]
    pub sharing_screen: bool,
    #[serde(default)]
    pub server_muted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VoicePresence {
    channel_id: i64,
    user_id: i64,
    #[serde(default)]
    state: VoiceUserState,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct VoiceChannelStateValue {
    #[serde(default)]
    active_since: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VoiceReactionPayload {
    channel_id: i64,
    user_id: i64,
    emoji: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VoiceChannelStatePayload {
    channel_id: i64,
    #[serde(default)]
    state: VoiceChannelStateValue,
}

/// Every tRPC subscription the client opens after joining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionKind {
    NewMessage,
    UpdateMessage,
    DeleteMessage,
    ThreadReplyCountUpdate,
    UserJoin,
    UserCreate,
    UserLeave,
    UserDelete,
    UserUpdate,
    ChannelCreate,
    ChannelUpdate,
    ChannelDelete,
    CategoryCreate,
    CategoryUpdate,
    CategoryDelete,
    DmConversationUpdate,
    ThreadFollowUpdate,
    ServerSettings,
    VoiceJoin,
    VoiceLeave,
    VoiceUpdateState,
    VoiceChannelStateUpdate,
    VoiceReaction,
    PluginPush,
    PluginComponentsChange,
}

impl SubscriptionKind {
    pub const ALL: [SubscriptionKind; 25] = [
        SubscriptionKind::NewMessage,
        SubscriptionKind::UpdateMessage,
        SubscriptionKind::DeleteMessage,
        SubscriptionKind::ThreadReplyCountUpdate,
        SubscriptionKind::UserJoin,
        SubscriptionKind::UserCreate,
        SubscriptionKind::UserLeave,
        SubscriptionKind::UserDelete,
        SubscriptionKind::UserUpdate,
        SubscriptionKind::ChannelCreate,
        SubscriptionKind::ChannelUpdate,
        SubscriptionKind::ChannelDelete,
        SubscriptionKind::CategoryCreate,
        SubscriptionKind::CategoryUpdate,
        SubscriptionKind::CategoryDelete,
        SubscriptionKind::DmConversationUpdate,
        SubscriptionKind::ThreadFollowUpdate,
        SubscriptionKind::ServerSettings,
        SubscriptionKind::VoiceJoin,
        SubscriptionKind::VoiceLeave,
        SubscriptionKind::VoiceUpdateState,
        SubscriptionKind::VoiceChannelStateUpdate,
        SubscriptionKind::VoiceReaction,
        SubscriptionKind::PluginPush,
        SubscriptionKind::PluginComponentsChange,
    ];

    pub fn path(self) -> &'static str {
        match self {
            SubscriptionKind::NewMessage => "messages.onNew",
            SubscriptionKind::UpdateMessage => "messages.onUpdate",
            SubscriptionKind::DeleteMessage => "messages.onDelete",
            SubscriptionKind::ThreadReplyCountUpdate => "messages.onThreadReplyCountUpdate",
            SubscriptionKind::UserJoin => "users.onJoin",
            SubscriptionKind::UserCreate => "users.onCreate",
            SubscriptionKind::UserLeave => "users.onLeave",
            SubscriptionKind::UserDelete => "users.onDelete",
            SubscriptionKind::UserUpdate => "users.onUpdate",
            SubscriptionKind::ChannelCreate => "channels.onCreate",
            SubscriptionKind::ChannelUpdate => "channels.onUpdate",
            SubscriptionKind::ChannelDelete => "channels.onDelete",
            SubscriptionKind::CategoryCreate => "categories.onCreate",
            SubscriptionKind::CategoryUpdate => "categories.onUpdate",
            SubscriptionKind::CategoryDelete => "categories.onDelete",
            SubscriptionKind::DmConversationUpdate => "dms.onConversationUpdate",
            SubscriptionKind::ThreadFollowUpdate => "threads.onFollowUpdate",
            SubscriptionKind::ServerSettings => "others.onServerSettingsUpdate",
            SubscriptionKind::VoiceJoin => "voice.onJoin",
            SubscriptionKind::VoiceLeave => "voice.onLeave",
            SubscriptionKind::VoiceUpdateState => "voice.onUpdateState",
            SubscriptionKind::VoiceChannelStateUpdate => "voice.onChannelStateUpdate",
            SubscriptionKind::VoiceReaction => "voice.onReaction",
            SubscriptionKind::PluginPush => "plugins.onPush",
            SubscriptionKind::PluginComponentsChange => "plugins.onComponentsChange",
        }
    }

    /// Decode one subscription payload into a state event.
    pub fn map(self, value: Value) -> Option<SessionEvent> {
        match self {
            SubscriptionKind::NewMessage => {
                serde_json::from_value::<Message>(value).ok().map(SessionEvent::NewMessage)
            }
            SubscriptionKind::UpdateMessage => serde_json::from_value::<Message>(value)
                .ok()
                .map(SessionEvent::MessageUpdated),
            SubscriptionKind::DeleteMessage => serde_json::from_value::<MessageDeleted>(value)
                .ok()
                .map(|d| SessionEvent::MessageDeleted {
                    message_id: d.message_id,
                    channel_id: d.channel_id,
                    parent_message_id: d.parent_message_id,
                }),
            SubscriptionKind::ThreadReplyCountUpdate => {
                serde_json::from_value::<ThreadReplyCount>(value)
                    .ok()
                    .map(|d| SessionEvent::ThreadReplyCountUpdated {
                        message_id: d.message_id,
                        channel_id: d.channel_id,
                        reply_count: d.reply_count,
                        reply_user_ids: d.reply_user_ids,
                    })
            }
            SubscriptionKind::UserJoin | SubscriptionKind::UserCreate => {
                serde_json::from_value::<User>(value).ok().map(SessionEvent::UserJoined)
            }
            SubscriptionKind::UserUpdate => serde_json::from_value::<User>(value)
                .ok()
                .map(SessionEvent::UserUpdated),
            SubscriptionKind::UserLeave | SubscriptionKind::UserDelete => {
                value.as_i64().map(SessionEvent::UserLeft)
            }
            SubscriptionKind::ChannelCreate => serde_json::from_value::<Channel>(value)
                .ok()
                .map(SessionEvent::ChannelCreated),
            SubscriptionKind::ChannelUpdate => serde_json::from_value::<Channel>(value)
                .ok()
                .map(SessionEvent::ChannelUpdated),
            SubscriptionKind::ChannelDelete => value.as_i64().map(SessionEvent::ChannelDeleted),
            SubscriptionKind::CategoryCreate => serde_json::from_value::<Category>(value)
                .ok()
                .map(SessionEvent::CategoryCreated),
            SubscriptionKind::CategoryUpdate => serde_json::from_value::<Category>(value)
                .ok()
                .map(SessionEvent::CategoryUpdated),
            SubscriptionKind::CategoryDelete => value.as_i64().map(SessionEvent::CategoryDeleted),
            SubscriptionKind::DmConversationUpdate => serde_json::from_value::<DirectMessage>(value)
                .ok()
                .map(SessionEvent::DmConversationUpdated),
            SubscriptionKind::ThreadFollowUpdate => {
                serde_json::from_value::<ThreadFollowUpdate>(value)
                    .ok()
                    .map(|d| SessionEvent::ThreadFollowUpdated {
                        parent_message_id: d.parent_message_id,
                        channel_id: d.channel_id,
                        unread_count: d.unread_count,
                        has_unread_mention: d.has_unread_mention,
                        thread: d.thread,
                    })
            }
            SubscriptionKind::ServerSettings => Some(SessionEvent::ServerSettingsUpdated(value)),
            SubscriptionKind::VoiceJoin => serde_json::from_value::<VoicePresence>(value)
                .ok()
                .map(|v| SessionEvent::VoiceUserJoined {
                    channel_id: v.channel_id,
                    user_id: v.user_id,
                    state: v.state,
                }),
            SubscriptionKind::VoiceLeave => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Leave {
                    channel_id: i64,
                    user_id: i64,
                }
                serde_json::from_value::<Leave>(value)
                    .ok()
                    .map(|v| SessionEvent::VoiceUserLeft {
                        channel_id: v.channel_id,
                        user_id: v.user_id,
                    })
            }
            SubscriptionKind::VoiceUpdateState => serde_json::from_value::<VoicePresence>(value)
                .ok()
                .map(|v| SessionEvent::VoiceUserStateUpdated {
                    channel_id: v.channel_id,
                    user_id: v.user_id,
                    state: v.state,
                }),
            SubscriptionKind::VoiceChannelStateUpdate => {
                serde_json::from_value::<VoiceChannelStatePayload>(value)
                    .ok()
                    .map(|v| SessionEvent::VoiceChannelStateUpdated {
                        channel_id: v.channel_id,
                        active_since: v.state.active_since,
                    })
            }
            SubscriptionKind::VoiceReaction => {
                serde_json::from_value::<VoiceReactionPayload>(value)
                    .ok()
                    .map(|v| SessionEvent::VoiceReaction {
                        channel_id: v.channel_id,
                        user_id: v.user_id,
                        emoji: v.emoji,
                    })
            }
            SubscriptionKind::PluginPush => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct PluginPushPayload {
                    plugin_id: String,
                    #[serde(default)]
                    data: Value,
                }
                serde_json::from_value::<PluginPushPayload>(value)
                    .ok()
                    .map(|v| SessionEvent::PluginPush {
                        plugin_id: v.plugin_id,
                        data: v.data,
                    })
            }
            SubscriptionKind::PluginComponentsChange => {
                let list = value.as_array()?;
                let ids: Vec<String> = list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                Some(SessionEvent::PluginComponentsChanged(ids))
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadFollowUpdate {
    #[serde(default)]
    parent_message_id: i64,
    #[serde(default)]
    channel_id: i64,
    #[serde(default)]
    unread_count: i64,
    #[serde(default)]
    has_unread_mention: bool,
    #[serde(default)]
    thread: Option<Value>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadReplyCount {
    #[serde(default)]
    message_id: i64,
    #[serde(default)]
    channel_id: i64,
    #[serde(default)]
    reply_count: i64,
    #[serde(default)]
    reply_user_ids: Vec<i64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageDeleted {
    #[serde(default)]
    message_id: i64,
    #[serde(default)]
    channel_id: i64,
    #[serde(default)]
    parent_message_id: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ClientState {
    pub server_name: String,
    pub own_user_id: i64,
    pub categories: Vec<Category>,
    pub channels: Vec<Channel>,
    pub users: Vec<User>,
    /// Ids of the server's deleted-user placeholder account(s). These are never
    /// exposed in lists; old messages resolve to "Slettet bruger".
    pub deleted_user_ids: HashSet<i64>,
    /// Server roles as returned by `others.joinServer` (used for user/role pickers).
    pub roles: Vec<Value>,
    /// Custom emojis as returned by `others.joinServer` (`{ id, name, file, ... }`).
    pub emojis: Vec<Value>,
    /// Public server settings from `others.joinServer`.
    pub public_settings: Value,
    /// Whether the own account signs in with a local password (false for SSO-only).
    pub own_password_set: bool,
    pub direct_messages: Vec<DirectMessage>,
    pub unread: HashMap<i64, i64>,
    /// Highest message id already counted as unread per channel, so a message
    /// delivered twice after a reconnect is not counted twice.
    pub unread_last_id: HashMap<i64, i64>,
    pub selected_channel: Option<i64>,
    pub messages: Vec<Message>,
    pub messages_loading: bool,
    /// parent message id -> thread replies (oldest first)
    pub thread_messages: HashMap<i64, Vec<Message>>,
    /// channel id -> (user id -> voice state)
    pub voice_users: HashMap<i64, HashMap<i64, VoiceUserState>>,
    /// channel id -> activeSince (start time of the call)
    pub voice_active_since: HashMap<i64, Option<i64>>,
}

impl ClientState {
    pub fn from_join(join: &JoinData) -> Self {
        let mut unread = HashMap::new();
        for (key, value) in &join.read_states {
            if let Ok(id) = key.parse::<i64>() {
                unread.insert(id, *value);
            }
        }
        let mut voice_users: HashMap<i64, HashMap<i64, VoiceUserState>> = HashMap::new();
        let mut voice_active_since = HashMap::new();
        if let Some(map) = join.voice_map.as_object() {
            for (channel_key, entry) in map {
                let Ok(channel_id) = channel_key.parse::<i64>() else {
                    continue;
                };
                if let Some(users) = entry.get("users").and_then(Value::as_object) {
                    for (user_key, raw) in users {
                        let Ok(user_id) = user_key.parse::<i64>() else {
                            continue;
                        };
                        if let Ok(state) = serde_json::from_value::<VoiceUserState>(raw.clone()) {
                            voice_users.entry(channel_id).or_default().insert(user_id, state);
                        }
                    }
                }
                voice_active_since
                    .insert(channel_id, entry.get("activeSince").and_then(Value::as_i64));
            }
        }
        let deleted_user_ids: HashSet<i64> = join
            .users
            .iter()
            .filter(|u| u.is_deleted())
            .map(|u| u.id)
            .collect();
        let users: Vec<User> = join
            .users
            .iter()
            .filter(|u| !u.is_deleted())
            .cloned()
            .collect();
        for users_map in voice_users.values_mut() {
            users_map.retain(|id, _| !deleted_user_ids.contains(id));
        }
        let direct_messages: Vec<DirectMessage> = join
            .direct_messages
            .iter()
            .filter(|dm| !deleted_user_ids.contains(&dm.user_id))
            .cloned()
            .collect();
        ClientState {
            server_name: join.server_name.clone(),
            own_user_id: join.own_user_id,
            categories: join.categories.clone(),
            channels: join.channels.clone(),
            users,
            deleted_user_ids,
            roles: join.roles.clone(),
            emojis: join.emojis.clone(),
            public_settings: join.public_settings.clone(),
            own_password_set: join.own_user_password_set,
            direct_messages,
            unread,
            voice_users,
            voice_active_since,
            ..Default::default()
        }
    }

    /// Users in a voice channel, sorted by user id.
    pub fn voice_members(&self, channel_id: i64) -> Vec<(i64, &VoiceUserState)> {
        let mut list: Vec<(i64, &VoiceUserState)> = self
            .voice_users
            .get(&channel_id)
            .map(|m| {
                m.iter()
                    .filter(|(id, _)| !self.deleted_user_ids.contains(id))
                    .map(|(id, st)| (*id, st))
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by_key(|(id, _)| *id);
        list
    }

    /// The voice channel the own user is in, if any.
    pub fn own_voice_channel(&self) -> Option<i64> {
        self.voice_users
            .iter()
            .find(|(_, users)| users.contains_key(&self.own_user_id))
            .map(|(channel_id, _)| *channel_id)
    }

    /// Put the own user in a voice channel and remove them from any other.
    pub fn set_own_in_voice(&mut self, channel_id: i64) {
        let own = self.own_user_id;
        for users in self.voice_users.values_mut() {
            users.remove(&own);
        }
        self.voice_users
            .entry(channel_id)
            .or_default()
            .entry(own)
            .or_default();
    }

    /// Remove the own user from all voice channels.
    pub fn leave_own_voice(&mut self) {
        let own = self.own_user_id;
        for users in self.voice_users.values_mut() {
            users.remove(&own);
        }
    }

    pub fn first_text_channel(&self) -> Option<i64> {
        self.channels
            .iter()
            .filter(|c| c.is_text() && !c.is_dm)
            .min_by_key(|c| (c.position, c.id))
            .map(|c| c.id)
    }

    pub fn is_deleted_user(&self, id: i64) -> bool {
        self.deleted_user_ids.contains(&id)
    }

    pub fn user_name(&self, id: i64) -> String {
        if self.deleted_user_ids.contains(&id) {
            return "Slettet bruger".to_string();
        }
        match self.users.iter().find(|u| u.id == id) {
            Some(u) if u.name == DELETED_USER_NAME => "Slettet bruger".to_string(),
            Some(u) => u.name.clone(),
            None => "Slettet bruger".to_string(),
        }
    }

    pub fn channel(&self, id: i64) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn sorted_categories(&self) -> Vec<Category> {
        let mut list = self.categories.clone();
        list.sort_by_key(|c| (c.position, c.id));
        list
    }

    pub fn sorted_channels(&self) -> Vec<Channel> {
        let mut list = self.channels.clone();
        list.sort_by_key(|c| (c.position, c.id));
        list
    }

    pub fn sorted_users(&self) -> Vec<User> {
        let mut list: Vec<User> = self
            .users
            .iter()
            .filter(|u| !u.is_deleted() && !self.deleted_user_ids.contains(&u.id))
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            b.is_online()
                .cmp(&a.is_online())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        list
    }

    pub fn upsert_user(&mut self, user: User) {
        if let Some(existing) = self.users.iter_mut().find(|u| u.id == user.id) {
            *existing = user;
        } else {
            self.users.push(user);
        }
    }

    pub fn upsert_message(&mut self, message: Message) {
        if let Some(existing) = self.messages.iter_mut().find(|m| m.id == message.id) {
            let key_changed = existing.created_at != message.created_at;
            *existing = message;
            if key_changed {
                self.messages.sort_by_key(|m| (m.created_at, m.id));
            }
            return;
        }
        // Messages normally arrive in order; only sort when the new one is not
        // at the end, so a busy channel does not re-sort the whole list per message.
        let key = (message.created_at, message.id);
        let at_end = self
            .messages
            .last()
            .map_or(true, |m| (m.created_at, m.id) <= key);
        self.messages.push(message);
        if !at_end {
            self.messages.sort_by_key(|m| (m.created_at, m.id));
        }
    }

    fn upsert_channel(&mut self, channel: Channel) {
        if let Some(existing) = self.channels.iter_mut().find(|c| c.id == channel.id) {
            *existing = channel;
        } else {
            self.channels.push(channel);
        }
    }

    pub fn upsert_dm(&mut self, dm: DirectMessage) {
        if let Some(existing) = self
            .direct_messages
            .iter_mut()
            .find(|d| d.channel_id == dm.channel_id)
        {
            *existing = dm;
        } else {
            self.direct_messages.push(dm);
        }
    }

    pub fn dm_for_channel(&self, channel_id: i64) -> Option<&DirectMessage> {
        self.direct_messages
            .iter()
            .find(|d| d.channel_id == channel_id)
    }

    fn upsert_category(&mut self, category: Category) {
        if let Some(existing) = self.categories.iter_mut().find(|c| c.id == category.id) {
            *existing = category;
        } else {
            self.categories.push(category);
        }
    }

    /// Open a channel locally: clear the view and show a loading hint.
    pub fn select_channel(&mut self, channel_id: i64) {
        self.selected_channel = Some(channel_id);
        self.messages.clear();
        self.messages_loading = true;
        self.thread_messages.clear();
    }

    /// Apply a `messages.getThread` page for one parent message.
    pub fn set_thread_messages(&mut self, parent_message_id: i64, messages: Vec<Message>) {
        let mut list: Vec<Message> = messages
            .into_iter()
            .filter(|m| m.parent_message_id == Some(parent_message_id))
            .collect();
        list.sort_by_key(|m| (m.created_at, m.id));
        self.thread_messages.insert(parent_message_id, list);
    }

    pub fn thread_messages_for(&self, parent_message_id: i64) -> &[Message] {
        self.thread_messages
            .get(&parent_message_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn upsert_thread_message(&mut self, message: Message) {
        let Some(parent) = message.parent_message_id else {
            return;
        };
        let list = self.thread_messages.entry(parent).or_default();
        if let Some(existing) = list.iter_mut().find(|m| m.id == message.id) {
            *existing = message;
        } else {
            list.push(message);
        }
        list.sort_by_key(|m| (m.created_at, m.id));
    }

    /// Apply a `messages.get` page. Returns true when it is for the open channel.
    pub fn set_messages(&mut self, channel_id: i64, messages: Vec<Message>) -> bool {
        if self.selected_channel != Some(channel_id) {
            return false;
        }
        let mut list: Vec<Message> = messages
            .into_iter()
            .filter(|m| m.parent_message_id.is_none())
            .collect();
        list.sort_by_key(|m| (m.created_at, m.id));
        self.messages = list;
        self.messages_loading = false;
        self.unread.insert(channel_id, 0);
        true
    }

    pub fn apply(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::NewMessage(message) => {
                if let Some(parent) = message.parent_message_id {
                    if self.selected_channel == Some(message.channel_id) {
                        let user_id = message.user_id;
                        self.upsert_thread_message(message);
                        if let Some(p) = self.messages.iter_mut().find(|m| m.id == parent) {
                            p.reply_count = Some(p.reply_count.unwrap_or(0) + 1);
                            if let Some(uid) = user_id {
                                if !p.reply_user_ids.contains(&uid) {
                                    p.reply_user_ids.push(uid);
                                }
                            }
                        }
                    }
                    return;
                }
                let channel_id = message.channel_id;
                let last_id = self.unread_last_id.entry(channel_id).or_insert(0);
                let duplicate = message.id > 0 && message.id <= *last_id;
                if message.id > *last_id {
                    *last_id = message.id;
                }
                if self.selected_channel == Some(channel_id) {
                    self.unread.insert(channel_id, 0);
                    self.upsert_message(message);
                } else if !duplicate {
                    *self.unread.entry(channel_id).or_insert(0) += 1;
                }
            }
            SessionEvent::MessageUpdated(message) => {
                if message.parent_message_id.is_some() {
                    if self.selected_channel == Some(message.channel_id) {
                        self.upsert_thread_message(message);
                    }
                } else if self.selected_channel == Some(message.channel_id) {
                    self.upsert_message(message);
                }
            }
            SessionEvent::MessageDeleted {
                message_id,
                channel_id,
                parent_message_id,
            } => {
                if self.selected_channel == Some(channel_id) {
                    if let Some(parent) = parent_message_id {
                        if let Some(list) = self.thread_messages.get_mut(&parent) {
                            list.retain(|m| m.id != message_id);
                        }
                        if let Some(p) = self.messages.iter_mut().find(|m| m.id == parent) {
                            p.reply_count = Some((p.reply_count.unwrap_or(1) - 1).max(0));
                        }
                    } else {
                        self.messages.retain(|m| m.id != message_id);
                        self.thread_messages.remove(&message_id);
                    }
                }
            }
            SessionEvent::ThreadReplyCountUpdated {
                message_id,
                channel_id,
                reply_count,
                reply_user_ids,
            } => {
                if self.selected_channel == Some(channel_id) {
                    if let Some(p) = self.messages.iter_mut().find(|m| m.id == message_id) {
                        p.reply_count = Some(reply_count);
                        p.reply_user_ids = reply_user_ids;
                    }
                }
            }
            SessionEvent::UserJoined(user) | SessionEvent::UserUpdated(user) => {
                if user.is_deleted() || self.deleted_user_ids.contains(&user.id) {
                    self.deleted_user_ids.insert(user.id);
                    self.users.retain(|u| u.id != user.id);
                    for users in self.voice_users.values_mut() {
                        users.remove(&user.id);
                    }
                    self.direct_messages.retain(|d| d.user_id != user.id);
                } else {
                    self.upsert_user(user);
                }
            }
            SessionEvent::UserLeft(id) => {
                if let Some(user) = self.users.iter_mut().find(|u| u.id == id) {
                    user.status = Some("offline".to_string());
                }
            }
            SessionEvent::ChannelCreated(channel) | SessionEvent::ChannelUpdated(channel) => {
                self.upsert_channel(channel)
            }
            SessionEvent::ChannelDeleted(id) => {
                self.channels.retain(|c| c.id != id);
                self.direct_messages.retain(|d| d.channel_id != id);
                self.unread.remove(&id);
                if self.selected_channel == Some(id) {
                    self.selected_channel = None;
                    self.messages.clear();
                    self.messages_loading = false;
                }
            }
            SessionEvent::CategoryCreated(category) | SessionEvent::CategoryUpdated(category) => {
                self.upsert_category(category)
            }
            SessionEvent::CategoryDeleted(id) => {
                self.categories.retain(|c| c.id != id);
                for ch in self.channels.iter_mut() {
                    if ch.category_id == Some(id) {
                        ch.category_id = None;
                    }
                }
            }
            SessionEvent::DmConversationUpdated(dm) => {
                if !self.deleted_user_ids.contains(&dm.user_id) {
                    self.upsert_dm(dm);
                }
            }
            // Followed-thread updates are UI-level and handled by the front.
            SessionEvent::ThreadFollowUpdated { .. } => {}
            SessionEvent::ServerSettingsUpdated(settings) => {
                if let Some(name) = settings.get("name").and_then(Value::as_str) {
                    self.server_name = name.to_string();
                }
                // The event carries the full public settings. The logo is not
                // part of it; the client reloads /info for that.
                self.public_settings = settings.clone();
            }
            SessionEvent::VoiceUserJoined {
                channel_id,
                user_id,
                state,
            } => {
                if self.deleted_user_ids.contains(&user_id) {
                    return;
                }
                for users in self.voice_users.values_mut() {
                    users.remove(&user_id);
                }
                self.voice_users
                    .entry(channel_id)
                    .or_default()
                    .insert(user_id, state);
            }
            SessionEvent::VoiceUserLeft {
                channel_id,
                user_id,
            } => {
                if let Some(users) = self.voice_users.get_mut(&channel_id) {
                    users.remove(&user_id);
                }
            }
            SessionEvent::VoiceUserStateUpdated {
                channel_id,
                user_id,
                state,
            } => {
                if self.deleted_user_ids.contains(&user_id) {
                    return;
                }
                self.voice_users
                    .entry(channel_id)
                    .or_default()
                    .insert(user_id, state);
            }
            SessionEvent::VoiceChannelStateUpdated {
                channel_id,
                active_since,
            } => {
                self.voice_active_since.insert(channel_id, active_since);
            }
            // Voice reactions are transient UI overlays handled by the front.
            SessionEvent::VoiceReaction { .. } => {}
            // Plugin pushes and component changes are handled by the native UI.
            SessionEvent::PluginPush { .. } | SessionEvent::PluginComponentsChanged(_) => {}
        }
    }

    /// Plain JSON snapshot of the state for a thin UI (the web client).
    pub fn view(&self) -> Value {
        let mut unread = Map::new();
        for (id, count) in &self.unread {
            unread.insert(id.to_string(), json!(count));
        }
        let messages: Vec<Value> = self
            .messages
            .iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "user_id": m.user_id,
                    "author": m.user_id.map(|id| self.user_name(id)),
                    "text": m.plain_text(),
                    "has_files": !m.files.is_empty(),
                    "created_at": m.created_at,
                })
            })
            .collect();
        let users: Vec<Value> = self
            .sorted_users()
            .iter()
            .map(|u| {
                json!({
                    "id": u.id,
                    "name": u.name,
                    "online": u.is_online(),
                    "own": u.id == self.own_user_id,
                })
            })
            .collect();
        json!({
            "server_name": self.server_name,
            "own_user_id": self.own_user_id,
            "categories": self.sorted_categories(),
            "channels": self.sorted_channels(),
            "users": users,
            "unread": Value::Object(unread),
            "selected_channel": self.selected_channel,
            "messages": messages,
            "messages_loading": self.messages_loading,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(id: i64, kind: &str) -> Channel {
        Channel {
            id,
            kind: kind.to_string(),
            name: format!("c{id}"),
            position: id,
            ..Default::default()
        }
    }

    fn message(id: i64, channel_id: i64) -> Message {
        Message {
            id,
            channel_id,
            user_id: Some(1),
            content: Some(format!("<p>msg {id}</p>")),
            created_at: id,
            ..Default::default()
        }
    }

    #[test]
    fn join_state_picks_channel_and_tracks_unread() {
        let join = JoinData {
            server_name: "Test".into(),
            own_user_id: 1,
            channels: vec![channel(2, "TEXT"), channel(1, "TEXT"), channel(3, "VOICE")],
            users: vec![User {
                id: 1,
                name: "alice".into(),
                status: Some("online".into()),
                ..Default::default()
            }],
            read_states: HashMap::from([("1".to_string(), 4)]),
            ..Default::default()
        };
        let mut state = ClientState::from_join(&join);
        assert_eq!(state.first_text_channel(), Some(1));
        assert_eq!(state.unread.get(&1), Some(&4));

        state.select_channel(1);
        assert!(state.messages_loading);
        assert!(state.set_messages(1, vec![message(5, 1), message(2, 1)]));
        assert_eq!(state.unread.get(&1), Some(&0));
        assert_eq!(state.messages[0].id, 2);
        assert!(!state.set_messages(2, vec![]));

        state.apply(SessionEvent::NewMessage(message(6, 1)));
        state.apply(SessionEvent::NewMessage(message(7, 2)));
        assert_eq!(state.messages.len(), 3);
        assert_eq!(state.unread.get(&2), Some(&1));
        // The same message delivered again after a reconnect must not count twice.
        state.apply(SessionEvent::NewMessage(message(7, 2)));
        assert_eq!(state.unread.get(&2), Some(&1));
        // Out-of-order messages still sort correctly and older ids are ignored.
        state.apply(SessionEvent::NewMessage(message(9, 2)));
        state.apply(SessionEvent::NewMessage(message(6, 2)));
        assert_eq!(state.unread.get(&2), Some(&2));

        state.apply(SessionEvent::MessageDeleted {
            message_id: 6,
            channel_id: 1,
            parent_message_id: None,
        });
        assert_eq!(state.messages.len(), 2);

        // Out-of-order updates in the open channel still sort by time and id.
        state.select_channel(2);
        state.set_messages(2, vec![message(10, 2), message(7, 2)]);
        // Older than the last message in the list, so the list must be re-sorted.
        state.apply(SessionEvent::NewMessage(message(9, 2)));
        assert_eq!(
            state.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![7, 9, 10]
        );
    }

    #[test]
    fn view_is_json_snapshot() {
        let mut state = ClientState {
            server_name: "Test".into(),
            own_user_id: 1,
            channels: vec![channel(1, "TEXT")],
            unread: HashMap::from([(1, 2)]),
            ..Default::default()
        };
        state.select_channel(1);
        state.set_messages(1, vec![message(4, 1)]);
        state.unread.insert(1, 2);
        let view = state.view();
        assert_eq!(view["server_name"], "Test");
        assert_eq!(view["unread"]["1"], 2);
        assert_eq!(view["messages"][0]["text"], "msg 4");
        assert_eq!(view["messages_loading"], false);
    }

    #[test]
    fn subscription_kinds_map_payloads() {
        let msg = subscription_frame_payload();
        let mapped = SubscriptionKind::NewMessage.map(msg).unwrap();
        assert!(matches!(mapped, SessionEvent::NewMessage(m) if m.id == 9));
        assert!(matches!(
            SubscriptionKind::ChannelDelete.map(json!(3)),
            Some(SessionEvent::ChannelDeleted(3))
        ));
        assert!(matches!(
            SubscriptionKind::ServerSettings.map(json!({ "name": "Nyt navn" })),
            Some(SessionEvent::ServerSettingsUpdated(_))
        ));
        // Server settings updates replace the public settings snapshot too.
        let mut state = ClientState::default();
        state.apply(SessionEvent::ServerSettingsUpdated(json!({
            "name": "Nyt navn",
            "allowRecoveryCodes": false
        })));
        assert_eq!(state.server_name, "Nyt navn");
        assert_eq!(state.public_settings["allowRecoveryCodes"], json!(false));
        assert!(matches!(
            SubscriptionKind::CategoryDelete.map(json!(4)),
            Some(SessionEvent::CategoryDeleted(4))
        ));
        assert!(matches!(
            SubscriptionKind::DmConversationUpdate.map(json!({ "channelId": 5, "userId": 2, "lastMessageAt": 10, "closedAt": null })),
            Some(SessionEvent::DmConversationUpdated(d)) if d.channel_id == 5 && d.user_id == 2
        ));
    }

    fn subscription_frame_payload() -> Value {
        json!({
            "id": 9,
            "channelId": 1,
            "userId": 1,
            "content": "<p>hi</p>",
            "createdAt": 10
        })
    }
}
