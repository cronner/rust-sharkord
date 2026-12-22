use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use eframe::egui;
use serde_json::Value;
use sharkord_core::model::{Channel, DirectMessage, JoinData, Message, User};
use sharkord_core::state::{ClientState, SessionEvent, VoiceUserState};

use crate::admin::AdminPanel;
use crate::config::{self, Prefs, StoredConfig};
use crate::images::{self, ImageCache};
use crate::media::{Attachment, ImageViewer, MediaKind, MediaStore};
use crate::user_settings::UserSettingsPanel;
use crate::video_codec::{CaptureTarget, CaptureTargetInfo};
use crate::voice_engine::{
    EngineEvent, ScreenQuality, VoiceStreamStats, VoiceStats, VoiceTransportStats,
};
use crate::worker::{UiCommand, UiEvent};

// Discord-inspired dark palette.
const BG: egui::Color32 = egui::Color32::from_rgb(49, 51, 56); // #313338 chat
const SIDEBAR: egui::Color32 = egui::Color32::from_rgb(43, 45, 49); // #2b2d31 kanalliste
const CARD: egui::Color32 = egui::Color32::from_rgb(56, 58, 64); // #383a40 knapper/input
const CARD_DARK: egui::Color32 = egui::Color32::from_rgb(35, 36, 40); // #232428 bund/bokse
const BORDER: egui::Color32 = egui::Color32::from_rgb(63, 65, 71);
const TEXT: egui::Color32 = egui::Color32::from_rgb(242, 243, 245);
const TEXT_SOFT: egui::Color32 = egui::Color32::from_rgb(219, 222, 225);
const MUTED: egui::Color32 = egui::Color32::from_rgb(148, 155, 164);
const GREEN: egui::Color32 = egui::Color32::from_rgb(35, 165, 90);
const RED: egui::Color32 = egui::Color32::from_rgb(218, 55, 60);
const RED_BG: egui::Color32 = egui::Color32::from_rgb(74, 40, 42);
const BLURPLE: egui::Color32 = egui::Color32::from_rgb(88, 101, 242);
const SEL_BG: egui::Color32 = egui::Color32::from_rgb(64, 66, 73);
const HOVER: egui::Color32 = egui::Color32::from_rgb(53, 55, 60);
const REACTED_BG: egui::Color32 = egui::Color32::from_rgb(58, 68, 145);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
// Voice status colours, matching the Sharkord web UI.
const VOICE_ON: egui::Color32 = egui::Color32::from_rgb(74, 222, 128);
const SHARE_PURPLE: egui::Color32 = egui::Color32::from_rgb(167, 139, 250);
// Neutral dark palette for the voice call screen, copied from the web client.
const WEB_BG: egui::Color32 = egui::Color32::from_rgb(10, 10, 10); // #0a0a0a
const WEB_CARD: egui::Color32 = egui::Color32::from_rgb(23, 23, 23); // #171717
const WEB_TEXT: egui::Color32 = egui::Color32::from_rgb(250, 250, 250);
const WEB_MUTED: egui::Color32 = egui::Color32::from_rgb(163, 163, 163);
const WEB_GREEN: egui::Color32 = egui::Color32::from_rgb(34, 197, 94); // #22c55e
const WEB_RED: egui::Color32 = egui::Color32::from_rgb(236, 66, 69); // #ec4245
const WEB_RED_HOVER: egui::Color32 = egui::Color32::from_rgb(218, 55, 60); // #da373c
const WEB_LINE: egui::Color32 = egui::Color32::from_rgb(46, 46, 46);
// Active control tints from the web call bar (red-500, green-500, blue-500)
// and the softer icon colours used in the web sidebar.
const WEB_ACTIVE_RED: egui::Color32 = egui::Color32::from_rgb(239, 68, 68);
const WEB_ACTIVE_BLUE: egui::Color32 = egui::Color32::from_rgb(59, 130, 246);
const WEB_ACTIVE_GREEN_SOFT: egui::Color32 = egui::Color32::from_rgb(74, 222, 128);
const WEB_ACTIVE_BLUE_SOFT: egui::Color32 = egui::Color32::from_rgb(96, 165, 250);
const WEB_SECONDARY: egui::Color32 = egui::Color32::from_rgb(38, 38, 38); // #262626
// White at ~10 % (premultiplied), for borders on the dark cards.
const WEB_BORDER: egui::Color32 = egui::Color32::from_rgba_premultiplied(26, 26, 26, 26);
// White at ~8 %, for hover backgrounds.
const WEB_HOVER: egui::Color32 = egui::Color32::from_rgba_premultiplied(22, 22, 22, 22);

/// Premultiplied tint of `color` at byte alpha, for overlays on dark cards.
fn tint(color: egui::Color32, alpha: u8) -> egui::Color32 {
    let f = |c: u8| ((c as u16 * alpha as u16) / 255) as u8;
    egui::Color32::from_rgba_premultiplied(f(color.r()), f(color.g()), f(color.b()), alpha)
}

/// Premultiplied white overlay at byte alpha (10 = ~4 %, 26 = ~10 %).
fn white_alpha(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

struct ServerPrompt {
    base_url: String,
    token: String,
    /// Recovery code from login/reset, shown after the server-password step.
    recovery_code: Option<String>,
}

struct UserPopoverState {
    user_id: i64,
    pos: egui::Pos2,
    pivot: egui::Align2,
    ignore_outside_click: bool,
}

struct VoiceFrame {
    width: u32,
    height: u32,
    rgba: Arc<Vec<u8>>,
    texture: Option<egui::TextureHandle>,
    dirty: bool,
}

fn ensure_voice_texture(ctx: &egui::Context, key: &str, frame: &mut VoiceFrame) -> Option<egui::TextureId> {
    if frame.texture.is_none() || frame.dirty {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.rgba,
        );
        if let Some(tex) = frame.texture.as_mut() {
            tex.set(image, egui::TextureOptions::LINEAR);
        } else {
            frame.texture = Some(ctx.load_texture(
                format!("voice-frame-{key}"),
                image,
                egui::TextureOptions::LINEAR,
            ));
        }
        frame.dirty = false;
    }
    frame.texture.as_ref().map(|t| t.id())
}

/// Store a new frame for one stream.
/// The existing GPU texture is kept so the next draw updates it in place with
/// `TextureHandle::set` instead of allocating a new texture for every frame.
fn set_voice_frame(
    frames: &mut HashMap<String, VoiceFrame>,
    key: String,
    width: u32,
    height: u32,
    rgba: Arc<Vec<u8>>,
) {
    match frames.get_mut(&key) {
        Some(existing) => {
            existing.width = width;
            existing.height = height;
            existing.rgba = rgba;
            existing.dirty = true;
        }
        None => {
            frames.insert(
                key,
                VoiceFrame {
                    width,
                    height,
                    rgba,
                    texture: None,
                    dirty: true,
                },
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarMode {
    Channels,
    DirectMessages,
    Threads,
}

#[derive(Debug, Clone, Default)]
struct FollowedThread {
    parent_message_id: i64,
    channel_id: i64,
    user_id: Option<i64>,
    plugin_id: Option<String>,
    content: Option<String>,
    last_reply_at: i64,
    reply_count: i64,
    reply_user_ids: Vec<i64>,
    unread_count: i64,
    has_unread_mention: bool,
}

impl FollowedThread {
    fn from_value(v: &Value) -> Option<Self> {
        let parent_message_id = v.get("parentMessageId").and_then(Value::as_i64)?;
        let channel_id = v.get("channelId").and_then(Value::as_i64)?;
        Some(Self {
            parent_message_id,
            channel_id,
            user_id: v.get("userId").and_then(Value::as_i64),
            plugin_id: v.get("pluginId").and_then(Value::as_str).map(str::to_string),
            content: v.get("content").and_then(Value::as_str).map(str::to_string),
            last_reply_at: v.get("lastReplyAt").and_then(Value::as_i64).unwrap_or(0),
            reply_count: v.get("replyCount").and_then(Value::as_i64).unwrap_or(0),
            reply_user_ids: v
                .get("replyUserIds")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default(),
            unread_count: v.get("unreadCount").and_then(Value::as_i64).unwrap_or(0),
            has_unread_mention: v
                .get("hasUnreadMention")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

/// A pending "move call here" confirmation: the channel the user wants to join
/// and the channel the own user is in on another tab or device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MoveCallPrompt {
    target_channel_id: i64,
    elsewhere_channel_id: i64,
}

/// Desktop-only view state on top of the shared `ClientState`.
/// One floating emoji reaction in the voice call view.
struct VoiceReactionBurst {
    user_id: i64,
    emoji: String,
    started: Instant,
}

struct SessionState {
    base_url: String,
    token: String,
    client: ClientState,
    is_admin: bool,
    permissions: Vec<String>,
    editing: Option<(i64, String)>,
    emoji_picker_for: Option<i64>,
    confirm_delete_message: Option<i64>,
    /// Pending "move call here" confirmation while the own user is in a call
    /// on another tab or device.
    confirm_move_call: Option<MoveCallPrompt>,
    /// When the "move call here" prompt was opened, so the second click of a
    /// double-click does not dismiss it from the backdrop.
    confirm_move_call_at: Instant,
    /// Channel this client has asked the worker to join and when it asked,
    /// until the join is answered (joined, left or failed). Keeps a
    /// double-click from asking to move the call or from joining twice.
    joining_voice: Option<(i64, Instant)>,
    /// Mute choices made before joining a call (used while not in voice).
    pending_mic_muted: bool,
    pending_sound_muted: bool,
    /// True when the current sound mute also muted the microphone, so turning
    /// the sound back on restores the microphone like the web client does.
    deafen_restores_mic: bool,
    /// Emoji picker state shared by the composer and reaction picker.
    composer_emoji_open: bool,
    emoji_search: String,
    emoji_category: usize,
    recent_emojis: Vec<String>,
    /// Ignore clicks outside the picker on the frame it opens (the opening
    /// click is itself "outside" the popup).
    emoji_ignore_outside_click: bool,
    /// Screen rect of the composer's emoji button, used to place the picker.
    composer_emoji_anchor: Option<egui::Rect>,
    pinned_messages: Option<Vec<Message>>,
    pinned_channel_id: Option<i64>,
    media: MediaStore,
    input: String,
    /// Unsent composer text saved per channel.
    drafts: HashMap<i64, String>,
    /// Local files chosen for the next message in `pending_files_channel`.
    pending_files: Vec<String>,
    pending_files_channel: Option<i64>,
    /// Files chosen in other channels, kept while the user switches around.
    pending_files_cache: HashMap<i64, Vec<String>>,
    /// Channel of the message the worker is currently uploading and sending.
    sending_message: Option<i64>,
    input_focus: bool,
    /// Cached plain text per message (key = id + content hash), so HTML is not
    /// re-parsed on every repaint.
    plain_text_cache: HashMap<(i64, u64), String>,
    error: Option<String>,
    /// Voice channel shown in the main panel, if any.
    voice_view: Option<i64>,
    /// Channel where this client has an active local voice engine.
    local_voice_channel: Option<i64>,
    voice_joined_at: Option<Instant>,
    voice_frames: HashMap<String, VoiceFrame>,
    /// Latest transport statistics from the voice engine.
    voice_stats: Option<VoiceStats>,
    /// Whether the transport statistics window is open.
    voice_stats_open: bool,
    /// Open popovers in the voice call header (voice options, volume).
    voice_options_open: bool,
    voice_options_anchor: Option<egui::Rect>,
    audio_controls_open: bool,
    audio_controls_anchor: Option<egui::Rect>,
    /// Voice reaction picker state and active floating reactions.
    voice_reaction_picker_open: bool,
    voice_reaction_full_open: bool,
    voice_reaction_anchor: Option<egui::Rect>,
    voice_reactions: Vec<VoiceReactionBurst>,
    /// Whether the right-hand member list is visible.
    show_members: bool,
    /// Last pointer activity, used to auto-hide the floating call controls.
    voice_controls_last_active: f64,
    voice_controls_pointer: Option<egui::Pos2>,
    /// Screen-share audio source: `None` = whole system, `Some(pid)` = one app/game.
    share_audio_pid: Option<u32>,
    share_audio_apps: Vec<crate::screen_audio::AudioApp>,
    share_audio_apps_at: Option<Instant>,
    /// Screen-share quality preset.
    screen_quality: ScreenQuality,
    /// What to share (a monitor or one window).
    capture_target: CaptureTarget,
    /// Discord-style share picker dialog.
    share_picker_open: bool,
    share_tab: usize,
    share_targets: Vec<CaptureTargetInfo>,
    share_selected: Option<CaptureTarget>,
    share_previews: HashMap<String, VoiceFrame>,
    /// Client preferences (notifications, embeds, hotkeys, ...).
    prefs: Prefs,
    /// Server logo file object from `/info`.
    server_logo: Option<Value>,
    /// Open thread (parent message id) in the right sidebar.
    thread_open: Option<i64>,
    thread_parent: Option<Message>,
    thread_parent_loading: bool,
    thread_input: String,
    /// Parent message id of a thread reply that is being uploaded and sent.
    thread_sending: Option<i64>,
    thread_loading: bool,
    /// Left sidebar view: channels, direct messages or followed threads.
    sidebar_mode: SidebarMode,
    dm_search_open: bool,
    dm_search_query: String,
    followed_threads: Vec<FollowedThread>,
    /// Highest seen reply id per thread, used to drop replayed thread events.
    thread_last_id: HashMap<i64, i64>,
    threads_loaded: bool,
    threads_loading: bool,
    threads_next_cursor: Option<Value>,
    /// Inline reply target in the main composer.
    reply_target: Option<i64>,
    scroll_to_message: Option<i64>,
    /// Message whose hover toolbar is visible (keeps the toolbar open while the pointer moves onto it).
    hovered_message: Option<i64>,
    /// Image opened in the full-screen viewer.
    image_viewer: Option<ImageViewer>,
    /// Open user profile popover.
    user_popover: Option<UserPopoverState>,
    /// Native plugin topbar buttons and popovers (music-bot, IPTV).
    plugin_ui: crate::plugins::PluginUi,
}

impl SessionState {
    /// Store or clear the unsent text for the current channel.
    fn save_current_draft(&mut self) {
        if let Some(channel_id) = self.selected_channel {
            if self.input.is_empty() {
                self.drafts.remove(&channel_id);
            } else {
                self.drafts.insert(channel_id, self.input.clone());
            }
        }
    }

    /// Save the draft for the current channel and load the draft for `channel_id`.
    fn switch_draft_to(&mut self, channel_id: i64) {
        self.save_current_draft();
        self.input = self.drafts.get(&channel_id).cloned().unwrap_or_default();
    }

    /// True when this client has a join for `channel_id` on the way and it was
    /// requested recently. The timeout lets a click retry a join that stalled.
    fn joining_voice_to(&self, channel_id: i64) -> bool {
        self.joining_voice
            .is_some_and(|(id, at)| id == channel_id && at.elapsed() < Duration::from_secs(15))
    }

    /// Format the call duration of a voice channel as mm:ss.
    fn voice_elapsed(&self, channel_id: i64) -> Option<String> {
        let secs = if let Some(start) = self.voice_active_since.get(&channel_id).copied().flatten() {
            ((chrono::Local::now().timestamp_millis() - start) / 1000).max(0) as u64
        } else if self.local_voice_channel == Some(channel_id) {
            self.voice_joined_at?.elapsed().as_secs()
        } else {
            return None;
        };
        Some(format!("{:02}:{:02}", secs / 60, secs % 60))
    }
}

impl std::ops::Deref for SessionState {
    type Target = ClientState;
    fn deref(&self) -> &ClientState {
        &self.client
    }
}

impl std::ops::DerefMut for SessionState {
    fn deref_mut(&mut self) -> &mut ClientState {
        &mut self.client
    }
}

/// Check a permission name against the own user's flattened role permissions.
/// `"*"` marks the Owner role, which has every permission.
fn has_permission(permissions: &[String], permission: &str) -> bool {
    permissions
        .iter()
        .any(|p| p == "*" || p == permission)
}

fn can_open_admin(permissions: &[String]) -> bool {
    [
        "MANAGE_SETTINGS",
        "MANAGE_RATE_LIMITS",
        "MANAGE_ROLES",
        "MANAGE_EMOJIS",
        "MANAGE_STORAGE",
        "MANAGE_USERS",
        "MANAGE_INVITES",
        "MANAGE_UPDATES",
        "VIEW_METRICS",
        "MANAGE_PLUGINS",
        "MANAGE_CHANNELS",
        "MANAGE_CATEGORIES",
        "MANAGE_CHANNEL_PERMISSIONS",
    ]
    .iter()
    .any(|p| has_permission(permissions, p))
}

fn convert_ascii_emoji(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Common text smiles that Discord converts automatically.
    let pairs: [(&str, &str); 29] = [
        (":-)", "🙂"),
        (":)", "🙂"),
        ("=)", "🙂"),
        (":-(", "🙁"),
        (":(", "🙁"),
        ("=(", "🙁"),
        (":-D", "😀"),
        (":D", "😀"),
        ("=D", "😀"),
        (";-)", "😉"),
        (";)", "😉"),
        (":-P", "😛"),
        (":P", "😛"),
        (":-p", "😛"),
        (":p", "😛"),
        (";P", "😜"),
        (";p", "😜"),
        (":-O", "😮"),
        (":O", "😮"),
        (":-o", "😮"),
        (":o", "😮"),
        (":-/", "😕"),
        (":-|", "😐"),
        (":|", "😐"),
        (":-*", "😘"),
        (":*", "😘"),
        (":'(", "😢"),
        ("</3", "💔"),
        ("<3", "❤️"),
    ];
    while !rest.is_empty() {
        let mut matched = None;
        for (pat, emoji) in pairs {
            if rest.starts_with(pat) {
                matched = Some((pat, emoji));
                break;
            }
        }
        if let Some((pat, emoji)) = matched {
            out.push_str(emoji);
            rest = &rest[pat.len()..];
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

fn combo_matches(ctx: &egui::Context, combo: &str) -> bool {
    let combo = combo.trim();
    if combo.is_empty() {
        return false;
    }
    let parts: Vec<&str> = combo
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let Some(last) = parts.last() else {
        return false;
    };
    let key_name = last.to_uppercase();
    let (mut ctrl, mut shift, mut alt) = (false, false, false);
    for part in &parts[..parts.len() - 1] {
        match part.to_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" => alt = true,
            _ => {}
        }
    }
    ctx.input(|i| {
        let mods_match =
            i.modifiers.ctrl == ctrl && i.modifiers.shift == shift && i.modifiers.alt == alt;
        mods_match
            && i.events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::Key {
                        key,
                        pressed: true,
                        ..
                    } if format!("{:?}", key).to_uppercase() == key_name
                )
            })
    })
}

impl SessionState {
    fn from_join(join: JoinData, base_url: String, token: String, prefs: Prefs) -> Self {
        let permissions = Self::compute_permissions(&join);
        let is_admin = has_permission(&permissions, "MANAGE_SETTINGS");
        SessionState {
            base_url,
            token,
            client: ClientState::from_join(&join),
            is_admin,
            permissions,
            editing: None,
            emoji_picker_for: None,
            confirm_delete_message: None,
            confirm_move_call: None,
            confirm_move_call_at: Instant::now(),
            joining_voice: None,
            pending_mic_muted: false,
            pending_sound_muted: false,
            deafen_restores_mic: false,
            composer_emoji_open: false,
            emoji_search: String::new(),
            emoji_category: 1,
            recent_emojis: Vec::new(),
            emoji_ignore_outside_click: false,
            composer_emoji_anchor: None,
            pinned_messages: None,
            pinned_channel_id: None,
            media: MediaStore::default(),
            input: String::new(),
            drafts: HashMap::new(),
            pending_files: Vec::new(),
            pending_files_channel: None,
            pending_files_cache: HashMap::new(),
            sending_message: None,
            input_focus: false,
            plain_text_cache: HashMap::new(),
            error: None,
            voice_view: None,
            local_voice_channel: None,
            voice_joined_at: None,
            voice_frames: HashMap::new(),
            voice_stats: None,
            voice_stats_open: false,
            voice_options_open: false,
            voice_options_anchor: None,
            audio_controls_open: false,
            audio_controls_anchor: None,
            voice_reaction_picker_open: false,
            voice_reaction_full_open: false,
            voice_reaction_anchor: None,
            voice_reactions: Vec::new(),
            show_members: true,
            voice_controls_last_active: 0.0,
            voice_controls_pointer: None,
            share_audio_pid: None,
            share_audio_apps: Vec::new(),
            share_audio_apps_at: None,
            screen_quality: ScreenQuality::default(),
            capture_target: CaptureTarget::default(),
            share_picker_open: false,
            share_tab: 0,
            share_targets: Vec::new(),
            share_selected: None,
            share_previews: HashMap::new(),
            prefs,
            server_logo: None,
            thread_open: None,
            thread_parent: None,
            thread_parent_loading: false,
            thread_input: String::new(),
            thread_sending: None,
            thread_loading: false,
            sidebar_mode: SidebarMode::Channels,
            dm_search_open: false,
            dm_search_query: String::new(),
            followed_threads: Vec::new(),
            thread_last_id: HashMap::new(),
            threads_loaded: false,
            threads_loading: false,
            threads_next_cursor: None,
            reply_target: None,
            scroll_to_message: None,
            hovered_message: None,
            image_viewer: None,
            user_popover: None,
            plugin_ui: crate::plugins::PluginUi::default(),
        }
    }

    fn compute_permissions(join: &JoinData) -> Vec<String> {
        let Some(own) = join.users.iter().find(|u| u.id == join.own_user_id) else {
            return Vec::new();
        };
        let mut permissions = Vec::new();
        for role in &join.roles {
            let Some(id) = role.get("id").and_then(Value::as_i64) else {
                continue;
            };
            if !own.role_ids.contains(&id) {
                continue;
            }
            // Rolle 1 er Owner i Sharkord og har alle rettigheder.
            if id == 1 {
                permissions.push("*".to_string());
            }
            if let Some(list) = role.get("permissions").and_then(Value::as_array) {
                for permission in list {
                    if let Some(name) = permission.as_str() {
                        permissions.push(name.to_string());
                    }
                }
            }
        }
        permissions
    }
}

fn message_mentions_own(client: &ClientState, message: &Message) -> bool {
    let own = client.own_user_id;
    let content = message.content.as_deref().unwrap_or("");
    if content.is_empty() {
        return false;
    }
    let own_id = own.to_string();
    for attr in ["data-user-id", "data-id", "data-mention-id"] {
        if content.contains(&format!("{attr}=\"{own_id}\""))
            || content.contains(&format!("{attr}='{own_id}'"))
        {
            return true;
        }
    }
    let own_name = client
        .users
        .iter()
        .find(|u| u.id == own)
        .map(|u| u.name.trim())
        .unwrap_or("");
    if own_name.is_empty() {
        return false;
    }
    let text = sharkord_core::html::html_to_text(content).to_lowercase();
    let needle = format!("@{}", own_name.to_lowercase());
    let mut offset = 0usize;
    while let Some(found) = text[offset..].find(&needle) {
        let start = offset + found;
        let end = start + needle.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .map_or(true, |c| !c.is_alphanumeric());
        let after_ok = text[end..]
            .chars()
            .next()
            .map_or(true, |c| !(c.is_alphanumeric() || c == '_' || c == '-'));
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn message_replies_to_own(
    client: &ClientState,
    followed_threads: &[FollowedThread],
    thread_parent: Option<&Message>,
    message: &Message,
) -> bool {
    let own = client.own_user_id;
    if message
        .reply_to
        .as_ref()
        .and_then(|r| r.get("userId"))
        .and_then(Value::as_i64)
        == Some(own)
    {
        return true;
    }
    let mut targets = Vec::new();
    if let Some(id) = message.reply_to_message_id {
        targets.push(id);
    }
    if let Some(parent) = message.parent_message_id {
        targets.push(parent);
    }
    for id in targets {
        if client
            .messages
            .iter()
            .any(|m| m.id == id && m.user_id == Some(own))
        {
            return true;
        }
        if thread_parent.is_some_and(|m| m.id == id && m.user_id == Some(own)) {
            return true;
        }
        if client
            .thread_messages
            .values()
            .any(|list| list.iter().any(|m| m.id == id && m.user_id == Some(own)))
        {
            return true;
        }
        if followed_threads
            .iter()
            .any(|t| t.parent_message_id == id && t.user_id == Some(own))
        {
            return true;
        }
    }
    false
}

/// Build the Windows notification for a new message when the user's
/// notification preferences ask for it.
fn message_notification(
    client: &ClientState,
    prefs: &Prefs,
    followed_threads: &[FollowedThread],
    thread_parent: Option<&Message>,
    message: &Message,
) -> Option<crate::tray::TrayNotification> {
    if message.user_id == Some(client.own_user_id) {
        return None;
    }
    let is_dm = client.channel(message.channel_id).is_some_and(|c| c.is_dm)
        || client.dm_for_channel(message.channel_id).is_some();
    let plugin = message.plugin_id.is_some();
    if plugin {
        if !prefs.notify_plugins {
            return None;
        }
    } else {
        let mentioned = message_mentions_own(client, message);
        let reply_to_me = message_replies_to_own(client, followed_threads, thread_parent, message);
        let wanted = prefs.notify_all_messages
            || (prefs.notify_mentions_only && mentioned)
            || (prefs.notify_dms && is_dm)
            || (prefs.notify_replies && reply_to_me);
        if !wanted {
            return None;
        }
    }
    let author = match message.user_id {
        Some(uid) if uid != 0 => client.user_name(uid),
        _ if plugin => crate::lang::tr("Udvidelse", "Extension").to_string(),
        _ => client.user_name(message.user_id.unwrap_or(0)),
    };
    let channel_name = client
        .channel(message.channel_id)
        .map(|c| c.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            client
                .dm_for_channel(message.channel_id)
                .map(|dm| client.user_name(dm.user_id))
        })
        .unwrap_or_else(|| crate::lang::tr("kanal", "channel").to_string());
    let title = if is_dm {
        format!("{} – {}", author, crate::lang::tr("Privat besked", "Direct message"))
    } else if message.parent_message_id.is_some() {
        format!(
            "{} – #{} ({})",
            author,
            channel_name,
            crate::lang::tr("tråd", "thread")
        )
    } else {
        format!("{} – #{}", author, channel_name)
    };
    let title = truncate_chars(&title, 60);
    let preview = message
        .plain_text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let body = if preview.is_empty() && !message.files.is_empty() {
        crate::lang::tr("(vedhæftet fil)", "(attachment)").to_string()
    } else {
        preview
    };
    if body.is_empty() {
        return None;
    }
    Some(crate::tray::TrayNotification {
        title,
        body: truncate_chars(&body, 180),
        sound: prefs.notification_sounds,
        channel_id: Some(message.channel_id),
        message_id: Some(message.id),
        thread_parent_id: message.parent_message_id,
    })
}

pub struct SharkordApp {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<UiCommand>,
    ev_rx: mpsc::Receiver<UiEvent>,
    pending_frames: crate::voice_engine::SharedFrames,
    config: StoredConfig,
    base_url: String,
    identity: String,
    password: String,
    show_password: bool,
    invite: String,
    loading: bool,
    auto_trying: bool,
    /// When to try the saved login again after a dropped connection.
    reconnect_at: Option<Instant>,
    reconnect_attempts: u8,
    connect_error: Option<String>,
    server_prompt: Option<ServerPrompt>,
    server_password: String,
    /// True while the login card shows the "forgot password" form.
    forgot_mode: bool,
    reset_code: String,
    reset_password: String,
    reset_confirm: String,
    /// Recovery code issued at login or reset; shown once in a modal.
    recovery_notice: Option<String>,
    /// True after the recovery code was copied to the clipboard.
    recovery_copied: bool,
    state: Option<SessionState>,
    admin: AdminPanel,
    user_settings: UserSettingsPanel,
    tray: Option<crate::tray::Tray>,
    /// True until the first frame when started with `--tray`.
    tray_start_hidden: bool,
    /// Hide again on the frame after the first painted frame (eframe always
    /// shows the window after its first frame, even with `with_visible(false)`).
    tray_pending_hide: bool,
    /// One native minimize has been turned into a tray hide; reset on restore.
    tray_minimized_latched: bool,
    /// Set when quitting from the tray menu, so the close request goes through.
    quitting: bool,
    /// True while the window is "hidden" in the tray (moved off-screen, see
    /// `tray::hide_main_window`).
    window_hidden: bool,
    /// Whether the app window was focused on the last frame.
    window_focused: bool,
    /// Last unread count sent to the tray icon.
    tray_unread_sent: i64,
    add_category_open: bool,
    add_category_name: String,
    images: ImageCache,
    search_open: bool,
    search_focus: bool,
    search_query: String,
    search_results: Option<SearchResults>,
    search_loading: bool,
    search_error: Option<String>,
    /// True once the automatic update check has been sent to the worker.
    update_check_started: bool,
    /// Newer release found by the update check: (version, download page).
    update_notice: Option<(String, String)>,
    /// The user closed the update banner for this run.
    update_notice_dismissed: bool,
}

struct SearchMessageHit {
    id: Option<i64>,
    channel_id: i64,
    channel_name: String,
    user_id: Option<i64>,
    plain_content: String,
    created_at: Option<i64>,
    parent_id: Option<i64>,
}

struct SearchFileHit {
    channel_id: i64,
    channel_name: String,
    name: String,
    snippet: String,
    message_id: Option<i64>,
}

#[derive(Default)]
struct SearchResults {
    messages: Vec<SearchMessageHit>,
    files: Vec<SearchFileHit>,
    truncated: bool,
}

/// Parse a `messages.search` answer once when it arrives instead of cloning the
/// JSON arrays on every repaint while the search dialog is open.
fn parse_search_results(value: &Value) -> SearchResults {
    let messages = value
        .get("messages")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|m| SearchMessageHit {
                    id: m.get("id").and_then(Value::as_i64),
                    channel_id: m.get("channelId").and_then(Value::as_i64).unwrap_or(0),
                    channel_name: m
                        .get("channelName")
                        .and_then(Value::as_str)
                        .unwrap_or("kanal")
                        .to_string(),
                    user_id: m.get("userId").and_then(Value::as_i64),
                    plain_content: m
                        .get("plainContent")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    created_at: m.get("createdAt").and_then(Value::as_i64),
                    parent_id: m.get("parentMessageId").and_then(Value::as_i64),
                })
                .collect()
        })
        .unwrap_or_default();
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|f| {
                    let file = f.get("file");
                    SearchFileHit {
                        channel_id: f.get("channelId").and_then(Value::as_i64).unwrap_or(0),
                        channel_name: f
                            .get("channelName")
                            .and_then(Value::as_str)
                            .unwrap_or("kanal")
                            .to_string(),
                        name: file
                            .and_then(|v| v.get("originalName").or_else(|| v.get("name")))
                            .and_then(Value::as_str)
                            .unwrap_or("fil")
                            .to_string(),
                        snippet: f
                            .get("messageContent")
                            .and_then(Value::as_str)
                            .map(sharkord_core::html::html_to_text)
                            .unwrap_or_default(),
                        message_id: f.get("messageId").and_then(Value::as_i64),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    SearchResults {
        messages,
        files,
        truncated: value.get("truncated").and_then(Value::as_bool) == Some(true),
    }
}

/// Turn technical connection errors into a short, friendly Danish message.
/// The authentication check uses the same classifier as the worker, so the
/// displayed message and the saved-token handling always agree.
fn friendly_connect_error(raw: &str) -> String {
    let lower = raw.to_lowercase();
    if lower.contains("ugyldigt svar fra serveren")
        || lower.contains("invalid response from the server")
    {
        return tr!("Serveren svarede med noget uventet. Tjek serveradressen, eller prøv igen senere.", "The server gave an unexpected response. Check the server address or try again later.")
            .to_string();
    }
    if lower.contains("timede ud") {
        return tr!("Serveren svarede ikke i tide. Tjek serveradressen, eller prøv igen senere.", "The server did not answer in time. Check the server address or try again later.")
            .to_string();
    }
    let network = lower.contains("connection refused")
        || lower.contains("tcp connect")
        || lower.contains("failed to connect")
        || lower.contains("dns")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("network")
        || lower.contains("unreachable")
        || lower.contains("os error 100")
        || lower.contains("os error 1100")
        || lower.contains("error sending request")
        || lower.contains("connect error");
    if network {
        return tr!("Kan ikke få forbindelse til serveren. Tjek internettet og serveradressen.", "Cannot connect to the server. Check the internet connection and the server address.")
            .to_string();
    }
    if crate::worker::is_auth_error(raw) {
        if lower.contains("forbidden") {
            return tr!("Du har ikke adgang til denne server.", "You do not have access to this server.").to_string();
        }
        return tr!("Forkert brugernavn eller adgangskode, eller login er udløbet.", "Wrong username or password, or the login has expired.").to_string();
    }
    if lower.contains("adgangsnøgle") || lower.contains("access key") || lower.contains("another server") {
        return tr!("Den gemte adgang hører til en anden server. Log ind igen.", "The saved login belongs to a different server. Log in again.").to_string();
    }
    raw.to_string()
}

/// Enabled state and tooltip for a microphone button: a moderator mute locks
/// it, and when both the mic and the sound are muted one click lifts both.
fn mic_button_policy(
    mic_muted: bool,
    sound_muted: bool,
    server_muted: bool,
) -> (bool, &'static str) {
    if server_muted {
        (
            false,
            tr!("Du er muted af en moderator", "You are muted by a moderator"),
        )
    } else if mic_muted && sound_muted {
        (
            true,
            tr!("Slå mikrofon og lyd til", "Unmute microphone and sound"),
        )
    } else if mic_muted {
        (true, tr!("Slå mikrofonen til", "Unmute microphone"))
    } else {
        (true, tr!("Slå mikrofonen fra", "Mute microphone"))
    }
}

/// New `(mic_muted, sound_muted)` after a mic toggle. Muting the microphone
/// keeps the sound state. Unmuting while deafened turns both the microphone
/// and the sound back on, so one click lifts the whole mute; `restore_mic` is
/// cleared because nothing is left for a later undeafen to restore. A
/// moderator mute cannot be changed.
fn next_mic_state(
    mic_muted: bool,
    sound_muted: bool,
    server_muted: bool,
    restore_mic: &mut bool,
) -> Option<(bool, bool)> {
    if server_muted {
        return None;
    }
    if mic_muted {
        if sound_muted {
            *restore_mic = false;
        }
        Some((false, false))
    } else {
        Some((true, sound_muted))
    }
}

/// New `(mic_muted, sound_muted)` after a deafen toggle, following the web
/// client: deafening also mutes the microphone, and undeafening restores the
/// microphone if the deafen muted it (unless a moderator muted the user).
/// `restore_mic` remembers that the current deafen muted the microphone.
fn next_sound_state(
    mic_muted: bool,
    sound_muted: bool,
    server_muted: bool,
    restore_mic: &mut bool,
) -> (bool, bool) {
    let next_sound = !sound_muted;
    let next_mic = if next_sound {
        if mic_muted {
            mic_muted
        } else {
            *restore_mic = true;
            true
        }
    } else if std::mem::take(restore_mic) && !server_muted {
        false
    } else {
        mic_muted
    };
    (next_mic, next_sound)
}

/// Apply a microphone toggle and play the optional mic cue on the output
/// device chosen in settings. `None` when the toggle is not allowed.
fn toggle_mic_state(
    mic_muted: bool,
    sound_muted: bool,
    server_muted: bool,
    restore_mic: &mut bool,
    prefs: &Prefs,
) -> Option<(bool, bool)> {
    let next = next_mic_state(mic_muted, sound_muted, server_muted, restore_mic)?;
    crate::ui_sounds::play_voice_feedback(
        prefs.mute_sounds,
        crate::ui_sounds::FeedbackKind::Microphone,
        next.0,
        &prefs.playback_id,
    );
    Some(next)
}

/// Apply a deafen toggle (microphone link included) and play the optional
/// sound cue on the output device chosen in settings.
fn toggle_sound_state(
    mic_muted: bool,
    sound_muted: bool,
    server_muted: bool,
    restore_mic: &mut bool,
    prefs: &Prefs,
) -> (bool, bool) {
    let next = next_sound_state(mic_muted, sound_muted, server_muted, restore_mic);
    crate::ui_sounds::play_voice_feedback(
        prefs.mute_sounds,
        crate::ui_sounds::FeedbackKind::Sound,
        next.1,
        &prefs.playback_id,
    );
    next
}

/// State shown by the mic and headphone buttons in the bottom-left user panel.
/// When the own user is in a call from another tab or device (for example the
/// web client), the server's state is shown there and the buttons are read-only
/// because only that client can change the call.
#[derive(Debug, Clone)]
struct OwnVoicePanel {
    channel_id: Option<i64>,
    local: bool,
    mic_muted: bool,
    sound_muted: bool,
    server_muted: bool,
    can_toggle: bool,
    state: VoiceUserState,
}

fn own_voice_panel(state: &SessionState) -> OwnVoicePanel {
    let channel_id = state.local_voice_channel.or_else(|| state.own_voice_channel());
    let voice_state = channel_id
        .and_then(|vc| state.voice_users.get(&vc))
        .and_then(|users| users.get(&state.own_user_id))
        .cloned()
        .unwrap_or_default();
    let local = state.local_voice_channel.is_some();
    let in_voice = channel_id.is_some();
    let server_muted = in_voice && voice_state.server_muted;
    OwnVoicePanel {
        channel_id,
        local,
        mic_muted: if in_voice {
            voice_state.mic_muted || voice_state.server_muted
        } else {
            state.pending_mic_muted
        },
        sound_muted: if in_voice {
            voice_state.sound_muted
        } else {
            state.pending_sound_muted
        },
        server_muted,
        can_toggle: local || !in_voice,
        state: voice_state,
    }
}

fn mic_filters_from_prefs(prefs: &Prefs) -> crate::audio_engine::MicFilterConfig {
    crate::audio_engine::MicFilterConfig {
        noise_suppression: prefs.noise_suppression != "none",
        noise_gate_enabled: prefs.noise_gate_enabled,
        noise_gate_threshold_db: prefs.noise_gate_threshold_db as f32,
        auto_gain_control: prefs.auto_gain_control,
    }
}

fn fnv_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

impl SharkordApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_system_fonts(&cc.egui_ctx);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BG;
        visuals.window_fill = SIDEBAR;
        visuals.extreme_bg_color = CARD;
        visuals.faint_bg_color = CARD_DARK;
        visuals.override_text_color = Some(TEXT);
        visuals.hyperlink_color = BLURPLE;
        visuals.window_stroke = egui::Stroke::new(1.0, BORDER);
        visuals.selection.bg_fill = BLURPLE;
        visuals.selection.stroke = egui::Stroke::new(1.0, WHITE);
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, BORDER);
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, TEXT);
        visuals.widgets.inactive.bg_fill = CARD;
        visuals.widgets.inactive.weak_bg_fill = CARD;
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT);
        visuals.widgets.hovered.bg_fill = SEL_BG;
        visuals.widgets.hovered.weak_bg_fill = SEL_BG;
        visuals.widgets.active.bg_fill = BLURPLE;
        visuals.widgets.active.weak_bg_fill = BLURPLE;
        for r in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            r.corner_radius = egui::CornerRadius::same(5);
            r.bg_stroke = egui::Stroke::new(1.0, BORDER);
            r.fg_stroke = egui::Stroke::new(1.0, TEXT);
        }
        cc.egui_ctx.set_visuals(visuals);
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(8.0, 4.0);
        });

        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let repaint_ctx = cc.egui_ctx.clone();
        let wake: crate::voice_engine::FrameWake = Arc::new(move || repaint_ctx.request_repaint());
        let pending_frames = crate::voice_engine::new_shared_frames(Some(wake));
        let config = config::load();
        crate::lang::set(&config.prefs.language);
        if config.prefs.start_with_windows {
            // Refresh the registry entry so it points at this executable.
            let _ = crate::tray::set_autostart(true);
        }
        let tray = crate::tray::Tray::new(&cc.egui_ctx).ok();
        let tray_start_hidden = crate::tray::start_hidden_requested();
        let window_hidden = tray_start_hidden && tray.is_some();
        crate::worker::spawn_worker(
            cmd_rx,
            cmd_tx.clone(),
            ev_tx,
            pending_frames.clone(),
            cc.egui_ctx.clone(),
        );
        let base_url = if config.base_url.is_empty() {
            "http://localhost:4991".to_string()
        } else {
            config.base_url.clone()
        };

        let mut app = SharkordApp {
            cmd_tx,
            ev_rx,
            pending_frames,
            config: config.clone(),
            base_url,
            identity: config.identity.clone(),
            password: String::new(),
            show_password: false,
            invite: String::new(),
            loading: false,
            auto_trying: false,
            reconnect_at: None,
            reconnect_attempts: 0,
            connect_error: None,
            server_prompt: None,
            server_password: String::new(),
            forgot_mode: false,
            reset_code: String::new(),
            reset_password: String::new(),
            reset_confirm: String::new(),
            recovery_notice: None,
            recovery_copied: false,
            state: None,
            admin: AdminPanel::new(),
            user_settings: UserSettingsPanel::new(),
            tray,
            tray_start_hidden,
            tray_pending_hide: false,
            tray_minimized_latched: false,
            quitting: false,
            window_hidden,
            window_focused: false,
            tray_unread_sent: 0,
            add_category_open: false,
            add_category_name: String::new(),
            images: ImageCache::new(),
            search_open: false,
            search_focus: false,
            search_query: String::new(),
            search_results: None,
            search_loading: false,
            search_error: None,
            update_check_started: false,
            update_notice: None,
            update_notice_dismissed: false,
        };

        if let Some(token) = config.token.as_ref().filter(|t| !t.is_empty()) {
            // Auto-login only with the server the token was issued for.
            let url_matches = !config.base_url.is_empty()
                && (config.token_base_url.is_empty()
                    || sharkord_core::url::normalize_base_url(&config.token_base_url)
                        == sharkord_core::url::normalize_base_url(&config.base_url));
            if url_matches {
                app.loading = true;
                app.auto_trying = true;
                let _ = app.cmd_tx.send(UiCommand::Connect {
                    base_url: config.base_url.clone(),
                    identity: String::new(),
                    password: String::new(),
                    invite: String::new(),
                    server_password: None,
                    saved_token: Some(token.clone()),
                });
            }
        }

        app
    }

    /// Try to connect again with the saved login token.
    fn retry_saved_login(&mut self) {
        let Some(token) = self.config.token.clone().filter(|t| !t.is_empty()) else {
            return;
        };
        if self.loading || self.state.is_some() {
            return;
        }
        // The saved token belongs only to the server it was issued for. Never
        // fall back to the address typed in the form, or the token would be
        // sent to a server the user has not logged in to.
        let base_url = self.config.base_url.trim().to_string();
        if base_url.is_empty() {
            return;
        }
        if !self.config.token_base_url.is_empty()
            && sharkord_core::url::normalize_base_url(&self.config.token_base_url)
                != sharkord_core::url::normalize_base_url(&base_url)
        {
            return;
        }
        self.loading = true;
        self.auto_trying = true;
        self.connect_error = None;
        let _ = self.cmd_tx.send(UiCommand::Connect {
            base_url,
            identity: String::new(),
            password: String::new(),
            invite: String::new(),
            server_password: None,
            saved_token: Some(token),
        });
    }

    fn submit_connect(&mut self) {
        if self.loading {
            return;
        }
        let identity = self.identity.trim().to_string();
        let password = self.password.clone();
        if identity.is_empty() || password.is_empty() {
            self.connect_error = Some(tr!("Skriv både brugernavn og adgangskode.", "Enter both username and password.").to_string());
            return;
        }
        self.loading = true;
        self.auto_trying = false;
        self.reconnect_at = None;
        self.reconnect_attempts = 0;
        self.connect_error = None;
        self.config.identity = identity.clone();
        self.config.base_url = self.base_url.trim().to_string();
        // A fresh login always replaces the old token; never reuse it for a
        // possibly different server URL.
        self.config.token = None;
        self.config.token_base_url.clear();
        config::save(&self.config);
        let _ = self.cmd_tx.send(UiCommand::Connect {
            base_url: self.base_url.clone(),
            identity,
            password,
            invite: self.invite.clone(),
            server_password: None,
            saved_token: None,
        });
    }

    /// Send the forgot-password form to the worker, which resets the password
    /// and signs in with the new one.
    fn submit_reset_password(&mut self) {
        if self.loading {
            return;
        }
        let identity = self.identity.trim().to_string();
        let code = self.reset_code.trim().to_string();
        if self.base_url.trim().is_empty()
            || identity.is_empty()
            || code.is_empty()
            || self.reset_password.is_empty()
        {
            self.connect_error = Some(
                tr!(
                    "Udfyld serveradresse, brugernavn, kode og ny adgangskode.",
                    "Fill in server address, username, code and new password."
                )
                .to_string(),
            );
            return;
        }
        if self.reset_password.len() < 4 {
            self.connect_error = Some(
                tr!(
                    "Adgangskoden skal være mindst 4 tegn.",
                    "The password must be at least 4 characters."
                )
                .to_string(),
            );
            return;
        }
        if self.reset_password != self.reset_confirm {
            self.connect_error = Some(
                tr!(
                    "De to adgangskoder matcher ikke.",
                    "The two passwords do not match."
                )
                .to_string(),
            );
            return;
        }
        self.loading = true;
        self.auto_trying = false;
        self.reconnect_at = None;
        self.reconnect_attempts = 0;
        self.connect_error = None;
        self.config.identity = identity.clone();
        self.config.base_url = self.base_url.trim().to_string();
        // A fresh login always replaces the old token.
        self.config.token = None;
        self.config.token_base_url.clear();
        config::save(&self.config);
        let _ = self.cmd_tx.send(UiCommand::ResetPassword {
            base_url: self.base_url.trim().to_string(),
            identity,
            code,
            password: self.reset_password.clone(),
        });
    }

    fn on_event(&mut self, ctx: &egui::Context, ev: UiEvent) {
        match ev {
            UiEvent::Connected {
                join,
                base_url,
                token,
                logo,
                recovery_code,
            } => {
                self.loading = false;
                self.auto_trying = false;
                self.reconnect_at = None;
                self.reconnect_attempts = 0;
                self.connect_error = None;
                self.server_prompt = None;
                self.forgot_mode = false;
                self.reset_code.clear();
                self.reset_password.clear();
                self.reset_confirm.clear();
                self.recovery_notice = recovery_code.filter(|c| !c.trim().is_empty());
                self.recovery_copied = false;
                self.admin.reset();
                self.user_settings.reset();
                self.images.clear();
                self.search_open = false;
                self.search_query.clear();
                self.search_results = None;
                self.search_loading = false;
                self.search_error = None;
                self.add_category_open = false;
                self.add_category_name.clear();
                self.password.clear();
                self.server_password.clear();
                self.config.base_url = base_url.clone();
                self.config.token = Some(token.clone());
                self.config.token_base_url =
                    sharkord_core::url::normalize_base_url(&base_url);
                config::save(&self.config);

                let prefs = self.config.prefs.clone();
                let mut state = SessionState::from_join(join, base_url, token, prefs.clone());
        state.screen_quality = screen_quality_from_prefs(&prefs);
        state.media.hardware_acceleration = prefs.hardware_acceleration;
        state.media.gpu_name = prefs.gpu_name.clone();
                state.server_logo = logo;
                let auto = if prefs.auto_join_last_channel {
                    prefs.last_channel_id.filter(|id| {
                        state
                            .channels
                            .iter()
                            .any(|c| c.id == *id && (c.is_text() || c.is_dm))
                    })
                } else {
                    None
                };
                if let Some(channel_id) = auto.or_else(|| state.first_text_channel()) {
                    state.select_channel(channel_id);
                    let _ = self.cmd_tx.send(UiCommand::SelectChannel { channel_id });
                }
                state.threads_loading = true;
                self.state = Some(state);
                if let Some(state) = self.state.as_ref() {
                    let _ = self.cmd_tx.send(UiCommand::FetchUrl {
                        key: "plugin.components".to_string(),
                        url: format!("{}/plugin-components", state.base_url.trim_end_matches('/')),
                    });
                }
                let _ = self.cmd_tx.send(UiCommand::RpcQuery {
                    key: "threads.followed".to_string(),
                    path: "threads.getFollowed".to_string(),
                    input: Some(serde_json::json!({})),
                });
            }
            UiEvent::ConnectError {
                message,
                auth_failed,
            } => {
                self.loading = false;
                if self.auto_trying {
                    self.auto_trying = false;
                    if auth_failed {
                        // The saved login is no longer valid; forget it.
                        self.config.token = None;
                        self.config.token_base_url.clear();
                        config::save(&self.config);
                        self.reconnect_at = None;
                        self.reconnect_attempts = 0;
                    } else if self.config.token.is_some() {
                        // Temporary network problem: keep the saved login and
                        // try again with exponential backoff (capped at 30 s).
                        self.reconnect_at =
                            Some(Instant::now() + next_reconnect_delay(self.reconnect_attempts));
                    }
                }
                self.connect_error = Some(friendly_connect_error(&message));
            }
            UiEvent::NeedsServerPassword {
                base_url,
                token,
                recovery_code,
            } => {
                self.loading = false;
                self.auto_trying = false;
                self.connect_error = None;
                self.server_password.clear();
                self.server_prompt = Some(ServerPrompt {
                    base_url,
                    token,
                    recovery_code,
                });
            }
            UiEvent::Messages {
                channel_id,
                messages,
            } => {
                if let Some(state) = self.state.as_mut() {
                    // Only clear unread and tell the server when the user can
                    // actually see this channel. A hidden startup must keep
                    // existing unread on the tray icon.
                    let active = !self.window_hidden
                        && self.window_focused
                        && state.voice_view.is_none();
                    let prev_unread = state.unread.get(&channel_id).copied().unwrap_or(0);
                    if state.set_messages(channel_id, messages) {
                        if active {
                            let _ = self.cmd_tx.send(UiCommand::MarkRead { channel_id });
                        } else if prev_unread > 0 {
                            state.unread.insert(channel_id, prev_unread);
                        }
                    }
                }
            }
            UiEvent::Session(event) => self.on_session_event(event),
            UiEvent::PluginActionResult {
                plugin_id,
                action_name,
                generation,
                result,
            } => {
                if let Some(state) = self.state.as_mut() {
                    state.plugin_ui.on_action_result(
                        &plugin_id,
                        &action_name,
                        generation,
                        result,
                    );
                }
            }
            UiEvent::VoiceJoined { channel_id } => {
                let plugin_cmd_tx = self.cmd_tx.clone();
                let mut saved_volumes: Vec<(i64, f32)> = Vec::new();
                if let Some(state) = self.state.as_mut() {
                    state.error = None;
                    state.local_voice_channel = Some(channel_id);
                    state.confirm_move_call = None;
                    if state.joining_voice.is_some_and(|(id, _)| id == channel_id) {
                        state.joining_voice = None;
                    }
                    state.set_own_in_voice(channel_id);
                    state.voice_view = Some(channel_id);
                    state.voice_joined_at = Some(Instant::now());
                    state.voice_frames.clear();
                    state.voice_stats = None;
                    state.voice_reactions.clear();
                    state.voice_reaction_picker_open = false;
                    state.voice_reaction_full_open = false;
                    state.voice_reaction_anchor = None;
                    saved_volumes = state
                        .prefs
                        .user_volumes
                        .iter()
                        .filter_map(|(id, volume)| id.parse::<i64>().ok().map(|id| (id, *volume)))
                        .collect();
                    state.plugin_ui.on_voice_joined(channel_id, &plugin_cmd_tx);
                    if state.plugin_ui.is_empty() {
                        let _ = plugin_cmd_tx.send(UiCommand::FetchUrl {
                            key: "plugin.components".to_string(),
                            url: format!(
                                "{}/plugin-components",
                                state.base_url.trim_end_matches('/')
                            ),
                        });
                    }
                }
                for (user_id, volume) in saved_volumes {
                    let _ = self
                        .cmd_tx
                        .send(UiCommand::SetUserVolume { user_id, volume });
                }
            }
            UiEvent::VoiceLeft => {
                if let Some(state) = self.state.as_mut() {
                    state.leave_own_voice();
                    state.confirm_move_call = None;
                    state.joining_voice = None;
                    state.local_voice_channel = None;
                    state.voice_view = None;
                    state.voice_joined_at = None;
                    state.voice_frames.clear();
                    state.voice_stats = None;
                    state.voice_stats_open = false;
                    state.voice_options_open = false;
                    state.audio_controls_open = false;
                    state.voice_reactions.clear();
                    state.voice_reaction_picker_open = false;
                    state.voice_reaction_full_open = false;
                    state.voice_reaction_anchor = None;
                    state.plugin_ui.on_voice_left();
                }
            }
            UiEvent::VoiceEngine(ev) => {
                if let Some(state) = self.state.as_mut() {
                    match ev {
                        EngineEvent::Error(msg) => state.error = Some(msg),
                        EngineEvent::ConnectionLost => {}
                        EngineEvent::Status(_) => {}
                        EngineEvent::State {
                            sharing_screen,
                            webcam,
                        } => {
                            if sharing_screen {
                                state.share_picker_open = false;
                            }
                            let own = state.own_user_id;
                            if let Some(vc) = state.local_voice_channel {
                                for (uid, st) in state
                                    .voice_users
                                    .get_mut(&vc)
                                    .into_iter()
                                    .flat_map(|m| m.iter_mut())
                                {
                                    if *uid == own {
                                        st.sharing_screen = sharing_screen;
                                        st.webcam_enabled = webcam;
                                    }
                                }
                            }
                        }
                        EngineEvent::VideoFrame {
                            key,
                            width,
                            height,
                            rgba,
                        } => {
                            set_voice_frame(&mut state.voice_frames, key, width, height, rgba);
                        }
                        EngineEvent::Stats(stats) => {
                            state.voice_stats = Some(stats);
                        }
                        EngineEvent::VideoClosed { key } => {
                            state.voice_frames.remove(&key);
                        }
                    }
                }
            }
            UiEvent::ActionError(message) => {
                if let Some(state) = self.state.as_mut() {
                    state.error = Some(message);
                }
            }
            UiEvent::UpdateCheck {
                automatic,
                result,
            } => {
                let available = matches!(&result, crate::worker::UpdateCheck::Available { .. });
                if let crate::worker::UpdateCheck::Available { latest, url, .. } = &result {
                    if !self.update_notice_dismissed {
                        self.update_notice = Some((latest.clone(), url.clone()));
                    }
                }
                // Automatic checks only speak up when a newer version exists.
                if available || !automatic {
                    self.user_settings.on_update_result(automatic, &result);
                }
            }
            UiEvent::MessageSent {
                channel_id,
                parent_message_id,
            } => {
                if let Some(state) = self.state.as_mut() {
                    if let Some(parent_id) = parent_message_id {
                        if state.thread_sending == Some(parent_id) {
                            state.thread_sending = None;
                        }
                        if state.thread_open == Some(parent_id) {
                            state.thread_input.clear();
                        }
                    } else if state.sending_message == Some(channel_id) {
                        state.sending_message = None;
                        state.pending_files_cache.remove(&channel_id);
                        if state.selected_channel == Some(channel_id) {
                            state.input.clear();
                            state.pending_files.clear();
                            state.reply_target = None;
                        }
                        state.drafts.remove(&channel_id);
                    }
                }
            }
            UiEvent::MessageSendFailed {
                channel_id,
                parent_message_id,
            } => {
                if let Some(state) = self.state.as_mut() {
                    if let Some(parent_id) = parent_message_id {
                        // Keep the reply text so the user can try again.
                        if state.thread_sending == Some(parent_id) {
                            state.thread_sending = None;
                        }
                    } else if state.sending_message == Some(channel_id) {
                        state.sending_message = None;
                    }
                }
            }
            UiEvent::VoiceJoinFailed(message) => {
                if let Some(state) = self.state.as_mut() {
                    state.error = Some(message);
                    state.joining_voice = None;
                }
            }
            UiEvent::Disconnected(reason) => {
                self.state = None;
                self.admin.reset();
                self.user_settings.reset();
                self.add_category_open = false;
                self.loading = false;
                if reason != "afbrudt" && reason != "disconnected" {
                    let lower = reason.to_lowercase();
                    if lower.contains("password") {
                        self.connect_error =
                            Some(tr!("Adgangskoden blev ændret – log ind igen.", "The password was changed – log in again.").to_string());
                        self.reconnect_at = None;
                    } else if lower.contains("deleted") {
                        self.config.token = None;
                        self.config.token_base_url.clear();
                        config::save(&self.config);
                        self.connect_error = Some(tr!("Kontoen blev slettet.", "The account was deleted.").to_string());
                        self.reconnect_at = None;
                    } else {
                        self.connect_error =
                            Some(tr!("Forbindelsen blev afbrudt. Prøver at genforbinde...", "The connection was lost. Trying to reconnect...").to_string());
                        if self.config.token.is_some() {
                            self.reconnect_attempts = 0;
                            self.reconnect_at =
                                Some(Instant::now() + next_reconnect_delay(0));
                        }
                    }
                }
            }
            UiEvent::ServerSettings(settings) => self.admin.on_settings(&settings),
            UiEvent::AdminDone(message) => {
                if self.admin.open {
                    self.admin.on_done(message);
                }
            }
            UiEvent::AdminError(message) => {
                if self.admin.open {
                    self.admin.on_error(message);
                } else if let Some(state) = self.state.as_mut() {
                    state.error = Some(message);
                }
            }
            UiEvent::RpcData { key, value } => {
                if key == "search.results" {
                    self.search_loading = false;
                    self.search_error = None;
                    self.search_results = Some(parse_search_results(&value));
                    return;
                }
                if let Some(parent) = key.strip_prefix("thread:").and_then(|s| s.parse::<i64>().ok()) {
                    if let Some(state) = self.state.as_mut() {
                        state.thread_loading = false;
                        if let Ok(page) = serde_json::from_value::<sharkord_core::model::MessagesPage>(value) {
                            state.set_thread_messages(parent, page.messages);
                        }
                    }
                    return;
                }
                if let Some(parent_id) = key.strip_prefix("parent:").and_then(|s| s.parse::<i64>().ok()) {
                    if let Some(state) = self.state.as_mut() {
                        state.thread_parent_loading = false;
                        if let Ok(message) = serde_json::from_value::<Message>(value) {
                            if state.thread_open == Some(parent_id) {
                                state.thread_parent = Some(message);
                            }
                        }
                    }
                    return;
                }
                if key == "threads.followed" || key == "threads.followed.more" {
                    if let Some(state) = self.state.as_mut() {
                        state.threads_loading = false;
                        state.threads_loaded = true;
                        let list: Vec<FollowedThread> = value
                            .get("threads")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(FollowedThread::from_value)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if key == "threads.followed" {
                            state.followed_threads = list;
                        } else {
                            for thread in list {
                                if let Some(existing) = state.followed_threads.iter_mut().find(|t| {
                                    t.parent_message_id == thread.parent_message_id
                                }) {
                                    *existing = thread;
                                } else {
                                    state.followed_threads.push(thread);
                                }
                            }
                        }
                        state.threads_next_cursor = value
                            .get("nextCursor")
                            .filter(|v| !v.is_null())
                            .cloned();
                    }
                    return;
                }
                if key == "admin.emojis" {
                    if let Some(state) = self.state.as_mut() {
                        if let Some(arr) = value.as_array() {
                            state.emojis = arr.clone();
                        }
                    }
                }
                self.admin.on_rpc_data(&key, value.clone());
                self.user_settings.on_rpc_data(&key, value);
            }
            UiEvent::RpcDone { key, message } => {
                self.admin.on_rpc_done(&key, message.clone(), &self.cmd_tx);
                self.user_settings.on_rpc_done(&key, message, &self.cmd_tx);
                if key == "admin.logo" {
                    if let Some(state) = self.state.as_ref() {
                        let url = format!("{}/info", state.base_url);
                        let _ = self.cmd_tx.send(UiCommand::FetchUrl {
                            key: "server.info".to_string(),
                            url,
                        });
                    }
                }
                if key == "user.password" {
                    self.config.token = None;
                    self.config.token_base_url.clear();
                    config::save(&self.config);
                    self.connect_error =
                        Some(tr!("Adgangskoden er opdateret – log ind igen.", "The password was updated – log in again.").to_string());
                    self.user_settings.reset();
                    self.state = None;
                    let _ = self.cmd_tx.send(UiCommand::Disconnect);
                } else if key == "user.deleteOwn" {
                    self.config.token = None;
                    self.config.token_base_url.clear();
                    config::save(&self.config);
                    self.connect_error = Some(tr!("Din konto er slettet.", "Your account was deleted.").to_string());
                    self.user_settings.reset();
                    self.state = None;
                    let _ = self.cmd_tx.send(UiCommand::Disconnect);
                }
            }
            UiEvent::PluginCommandResult { plugin_id, result } => {
                self.admin.on_plugin_command_result(&plugin_id, result);
            }
            UiEvent::RpcError { key, error } => {
                if key == "search.results" {
                    self.search_loading = false;
                    self.search_error = Some(error);
                    return;
                }
                if key.starts_with("thread:") {
                    if let Some(state) = self.state.as_mut() {
                        state.thread_loading = false;
                        state.error = Some(error);
                    }
                    return;
                }
                if key.starts_with("parent:") {
                    if let Some(state) = self.state.as_mut() {
                        state.thread_parent_loading = false;
                        state.error = Some(tr_fmt!("kunne ikke hente beskeden: {error}", "could not load the message: {error}"));
                    }
                    return;
                }
                if key == "threads.followed" || key == "threads.followed.more" {
                    if let Some(state) = self.state.as_mut() {
                        state.threads_loading = false;
                        state.threads_loaded = true;
                        state.error = Some(tr_fmt!("kunne ikke hente tråde: {error}", "could not load threads: {error}"));
                    }
                    return;
                }
                if matches!(key.as_str(), "dm.close" | "thread.follow" | "thread.read") {
                    if let Some(state) = self.state.as_mut() {
                        state.error = Some(error);
                    }
                    return;
                }
                self.admin.on_rpc_error(&key, error.clone());
                self.user_settings.on_rpc_error(&key, error);
            }
            UiEvent::DmOpened {
                channel_id,
                user_id,
            } => {
                if let Some(state) = self.state.as_mut() {
                    if state.is_deleted_user(user_id) || user_id == state.own_user_id {
                        return;
                    }
                    state.upsert_dm(DirectMessage {
                        channel_id,
                        user_id,
                        last_message_at: chrono::Utc::now().timestamp_millis(),
                        closed_at: None,
                    });
                    state.voice_view = None;
                    state.image_viewer = None;
                    state.switch_draft_to(channel_id);
                    state.select_channel(channel_id);
                    state.editing = None;
                    state.emoji_picker_for = None;
                    state.confirm_delete_message = None;
                    state.confirm_move_call = None;
                    state.pinned_messages = None;
                    state.reply_target = None;
                    state.thread_open = None;
                    state.thread_parent = None;
                    state.thread_input.clear();
                    state.thread_loading = false;
                    state.sidebar_mode = SidebarMode::DirectMessages;
                    state.dm_search_open = false;
                    state.dm_search_query.clear();
                    state.scroll_to_message = None;
                    state.input_focus = true;
                    state.error = None;
                    let _ = self.cmd_tx.send(UiCommand::SelectChannel { channel_id });
                }
            }
            UiEvent::PinnedMessages {
                channel_id,
                messages,
            } => {
                if let Some(state) = self.state.as_mut() {
                    if state.selected_channel == Some(channel_id)
                        || state.voice_view == Some(channel_id)
                    {
                        state.pinned_channel_id = Some(channel_id);
                        state.pinned_messages = Some(messages);
                    }
                }
            }
            UiEvent::AttachmentReady { url, path } => {
                if let Some(state) = self.state.as_mut() {
                    state.media.mark_ready(&url, path);
                }
            }
            UiEvent::AttachmentFailed { url, error } => {
                if let Some(state) = self.state.as_mut() {
                    state.media.mark_failed(&url, error);
                }
            }
            UiEvent::UrlData { key, bytes } => {
                if key == "server.info" {
                    if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                        if let Some(state) = self.state.as_mut() {
                            state.server_logo = value.get("logo").cloned().filter(|v| !v.is_null());
                        }
                    }
                } else if key == "marketplace" {
                    self.admin.on_marketplace_data(&bytes);
                } else if key == "plugin.components" {
                    let ids: Vec<String> =
                        serde_json::from_slice::<Vec<String>>(&bytes).unwrap_or_default();
                    let cmd_tx = self.cmd_tx.clone();
                    if let Some(state) = self.state.as_mut() {
                        state.plugin_ui.set_components(ids);
                        let vc = state.local_voice_channel;
                        state.plugin_ui.ensure_voice_state(vc, &cmd_tx);
                    }
                } else if !self.images.on_data(ctx, &key, &bytes) {
                    // Unknown URL payload; ignore.
                }
            }
            UiEvent::UrlError { key, error } => {
                if key == "marketplace" {
                    self.admin.on_marketplace_error(error);
                } else if !self.images.on_error(&key) {
                    // ignore
                }
            }
        }
    }

    fn on_session_event(&mut self, event: SessionEvent) {
        let cmd_tx = self.cmd_tx.clone();
        let window_active = !self.window_hidden && self.window_focused;
        let prefs = self.config.prefs.clone();
        let mut pending_notification: Option<crate::tray::TrayNotification> = None;
        let own_left = match &event {
            SessionEvent::VoiceUserLeft {
                channel_id,
                user_id,
            } => self.state.as_ref().is_some_and(|s| {
                s.voice_view == Some(*channel_id)
                    && s.local_voice_channel.is_none()
                    && s.own_voice_channel() == Some(*channel_id)
                    && s.own_user_id == *user_id
            }),
            _ => false,
        };
        let settings_updated = matches!(&event, SessionEvent::ServerSettingsUpdated(_));
        if let Some(state) = self.state.as_mut() {
            let mut mark_read: Option<i64> = None;
            let mut restore_open_channel_unread: Option<(i64, i64, bool)> = None;
            let mut untracked_thread_unread: Option<i64> = None;
            match &event {
                SessionEvent::NewMessage(message) => {
                    let own = state.own_user_id;
                    let from_own = message.user_id == Some(own);
                    let parent = message.parent_message_id;
                    let active_view = match parent {
                        Some(pid) => {
                            window_active
                                && (state.thread_open == Some(pid)
                                    || (state.selected_channel == Some(message.channel_id)
                                        && state.voice_view.is_none()))
                        }
                        None => {
                            window_active
                                && state.selected_channel == Some(message.channel_id)
                                && state.voice_view.is_none()
                        }
                    };
                    let duplicate = if let Some(pid) = parent {
                        let last = state.thread_last_id.get(&pid).copied().unwrap_or(0);
                        (message.id > 0 && message.id <= last)
                            || state.thread_messages.get(&pid).is_some_and(|l| l.iter().any(|m| m.id == message.id))
                    } else {
                        let last = state.unread_last_id.get(&message.channel_id).copied().unwrap_or(0);
                        (message.id > 0 && message.id <= last)
                            || (state.selected_channel == Some(message.channel_id)
                                && state.messages.iter().any(|m| m.id == message.id))
                    };
                    if let Some(pid) = parent {
                        if message.id > 0 {
                            let last = state.thread_last_id.entry(pid).or_insert(0);
                            if message.id > *last {
                                *last = message.id;
                            }
                        }
                    }
                    let thread_followed = parent.is_some_and(|pid| {
                        state.followed_threads.iter().any(|t| t.parent_message_id == pid)
                    });
                    if parent.is_none() && state.selected_channel == Some(message.channel_id) && !active_view {
                        let prev = state.unread.get(&message.channel_id).copied().unwrap_or(0);
                        restore_open_channel_unread = Some((message.channel_id, prev, !from_own && !duplicate));
                    }
                    if !from_own && !duplicate && !active_view {
                        pending_notification = message_notification(
                            &state.client, &prefs, &state.followed_threads, state.thread_parent.as_ref(), message,
                        );
                        if pending_notification.is_some() && parent.is_some() && !thread_followed {
                            untracked_thread_unread = Some(message.channel_id);
                        }
                    }
                    if let Some(parent) = message.parent_message_id {
                        if state.thread_open == Some(parent) {
                            state.upsert_thread_message(message.clone());
                            state.thread_loading = false;
                        }
                        let own = state.own_user_id;
                        let is_open = state.thread_open == Some(parent);
                        let followed = state
                            .followed_threads
                            .iter()
                            .any(|t| t.parent_message_id == parent);
                        if let Some(thread) = state
                            .followed_threads
                            .iter_mut()
                            .find(|t| t.parent_message_id == parent)
                        {
                            thread.last_reply_at = message.created_at;
                            thread.reply_count += 1;
                            if let Some(uid) = message.user_id {
                                if !thread.reply_user_ids.contains(&uid) {
                                    thread.reply_user_ids.push(uid);
                                }
                            }
                            if is_open && window_active && message.user_id != Some(own) {
                                thread.unread_count = 0;
                                thread.has_unread_mention = false;
                            } else if !duplicate && message.user_id != Some(own) {
                                thread.unread_count = thread.unread_count.saturating_add(1);
                            }
                        }
                        if is_open && followed && window_active && message.user_id != Some(own) {
                            mark_read = Some(parent);
                        }
                    }
                }
                SessionEvent::MessageUpdated(message) => {
                    if let Some(parent) = message.parent_message_id {
                        if state.thread_open == Some(parent) {
                            state.upsert_thread_message(message.clone());
                        }
                    } else if state.thread_open == Some(message.id) {
                        state.thread_parent = Some(message.clone());
                    }
                }
                SessionEvent::MessageDeleted {
                    message_id,
                    parent_message_id: Some(parent),
                    ..
                } => {
                    if state.thread_open == Some(*parent) {
                        if let Some(list) = state.thread_messages.get_mut(parent) {
                            list.retain(|m| m.id != *message_id);
                        }
                        if let Some(thread) = state
                            .followed_threads
                            .iter_mut()
                            .find(|t| t.parent_message_id == *parent)
                        {
                            thread.reply_count = (thread.reply_count - 1).max(0);
                        }
                    }
                }
                SessionEvent::VoiceReaction {
                    channel_id,
                    user_id,
                    emoji,
                } => {
                    if state.voice_view == Some(*channel_id) {
                        let same_user = state
                            .voice_reactions
                            .iter()
                            .filter(|r| r.user_id == *user_id)
                            .count();
                        if same_user >= 5 {
                            if let Some(pos) = state
                                .voice_reactions
                                .iter()
                                .position(|r| r.user_id == *user_id)
                            {
                                state.voice_reactions.remove(pos);
                            }
                        }
                        state.voice_reactions.push(VoiceReactionBurst {
                            user_id: *user_id,
                            emoji: emoji.clone(),
                            started: Instant::now(),
                        });
                    }
                }
                SessionEvent::ThreadFollowUpdated {
                    parent_message_id,
                    channel_id,
                    unread_count,
                    has_unread_mention,
                    thread,
                } => {
                    if let Some(value) = thread {
                        if let Some(mut parsed) = FollowedThread::from_value(value) {
                            parsed.channel_id = *channel_id;
                            parsed.unread_count = *unread_count;
                            parsed.has_unread_mention = *has_unread_mention;
                            if let Some(existing) = state
                                .followed_threads
                                .iter_mut()
                                .find(|t| t.parent_message_id == parsed.parent_message_id)
                            {
                                *existing = parsed;
                            } else {
                                state.followed_threads.insert(0, parsed);
                            }
                        }
                    } else {
                        state
                            .followed_threads
                            .retain(|t| t.parent_message_id != *parent_message_id);
                    }
                }
                SessionEvent::PluginPush { plugin_id, data } => {
                    let vc = state.local_voice_channel;
                    state.plugin_ui.on_push(plugin_id, data, vc, &cmd_tx);
                }
                SessionEvent::PluginComponentsChanged(ids) => {
                    state.plugin_ui.set_components(ids.clone());
                    let vc = state.local_voice_channel;
                    state.plugin_ui.ensure_voice_state(vc, &cmd_tx);
                }
                _ => {}
            }
            match &event {
                SessionEvent::VoiceUserJoined {
                    user_id,
                    state: voice_state,
                    ..
                }
                | SessionEvent::VoiceUserStateUpdated {
                    user_id,
                    state: voice_state,
                    ..
                } if *user_id == state.own_user_id => {
                    // Keep the pre-join choices in step with the server state
                    // (including a rolled-back update); after a call in another
                    // tab or device ends the icons keep showing the last state.
                    state.pending_mic_muted =
                        voice_state.mic_muted || voice_state.server_muted;
                    state.pending_sound_muted = voice_state.sound_muted;
                    if state.local_voice_channel.is_none() {
                        state.deafen_restores_mic = false;
                    }
                }
                _ => {}
            }
            state.apply(event);
            if let Some((cid, prev, add)) = restore_open_channel_unread {
                if state.selected_channel == Some(cid) {
                    state.unread.insert(cid, prev.saturating_add(if add { 1 } else { 0 }));
                }
            }
            if let Some(cid) = untracked_thread_unread {
                let count = state.unread.get(&cid).copied().unwrap_or(0).saturating_add(1);
                state.unread.insert(cid, count);
            }
            if let Some(parent) = mark_read {
                let _ = cmd_tx.send(UiCommand::RpcMutate {
                    key: "thread.read".to_string(),
                    path: "threads.markAsRead".to_string(),
                    input: Some(serde_json::json!({ "parentMessageId": parent })),
                    ok: String::new(),
                });
            }
            if own_left {
                state.confirm_move_call = None;
                state.voice_view = None;
                state.voice_joined_at = None;
                state.voice_frames.clear();
                state.voice_stats = None;
                state.voice_stats_open = false;
                state.voice_reactions.clear();
                state.voice_reaction_picker_open = false;
                state.voice_reaction_full_open = false;
                state.voice_reaction_anchor = None;
            }
        }
        if settings_updated {
            // The settings event has no logo; reload /info so a changed logo
            // shows up at once.
            if let Some(state) = self.state.as_ref() {
                let _ = cmd_tx.send(UiCommand::FetchUrl {
                    key: "server.info".to_string(),
                    url: format!("{}/info", state.base_url.trim_end_matches('/')),
                });
            }
        }
        self.sync_tray_unread();
        if let Some(n) = pending_notification {
            if let Some(tray) = self.tray.as_ref() {
                tray.notify(n);
            }
        }
    }

    fn ui_connect(&mut self, ui: &mut egui::Ui) {
        let mut submit = false;
        let mut retry_saved = false;
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.add_space(48.0);
            egui::Frame::NONE
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .corner_radius(12.0)
                .inner_margin(egui::Margin::symmetric(24, 24))
                .show(ui, |ui| {
                    ui.set_width(340.0);
                    ui.vertical_centered(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(72.0, 72.0), egui::Sense::hover());
                        crate::branding::paint_logo(ui.painter(), rect);
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("Sharkord")
                                .strong()
                                .size(22.0)
                                .color(TEXT),
                        );
                        ui.label(
                            egui::RichText::new(if self.server_prompt.is_some() {
                                tr!("Serveren kræver en adgangskode.", "The server requires a password.")
                            } else if self.forgot_mode {
                                tr!("Nulstil din adgangskode med en gendannelseskode eller en kode fra en administrator.", "Reset your password with a recovery code or a code from an admin.")
                            } else {
                                tr!("Velkommen tilbage! Log ind for at fortsætte.", "Welcome back! Log in to continue.")
                            })
                            .color(MUTED)
                            .size(13.0),
                        );
                    });
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        if self.server_prompt.is_some() {
                            field_label(ui, tr!("Serveradgangskode", "Server password"));
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.server_password)
                                    .password(!self.show_password)
                                    .desired_width(f32::INFINITY),
                            );
                            crate::widgets::switch_row(
                                ui,
                                tr!("Vis adgangskode", "Show password"),
                                &mut self.show_password,
                            );
                            if resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit = true;
                            }
                            ui.add_space(12.0);
                            if ui
                                .add_enabled(
                                    !self.loading && !self.server_password.is_empty(),
                                    egui::Button::new(
                                        egui::RichText::new(tr!("Fortsæt", "Continue")).color(WHITE).strong(),
                                    )
                                    .fill(BLURPLE)
                                    .min_size(egui::vec2(ui.available_width(), 38.0)),
                                )
                                .clicked()
                            {
                                submit = true;
                            }
                        } else if self.forgot_mode {
                            field_label(ui, tr!("Serveradresse", "Server address"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.base_url)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(tr!("fx https://chat.eksempel.dk", "e.g. https://chat.example.com")),
                            );
                            if sharkord_core::url::is_insecure_remote(&self.base_url) {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        tr!("Advarsel: Forbindelsen er ikke krypteret (http). Brug https, så adgangskode og nøgle ikke sendes i klartekst.", "Warning: The connection is not encrypted (http). Use https so passwords and keys are not sent in clear text."),
                                    )
                                    .color(egui::Color32::from_rgb(230, 160, 60))
                                    .size(11.5),
                                );
                            }
                            ui.add_space(10.0);
                            field_label(ui, tr!("Brugernavn", "Username"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.identity)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(10.0);
                            field_label(ui, tr!("Gendannelseskode", "Recovery code"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.reset_code)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(tr!("Koden du fik ved oprettelsen eller af en administrator", "The code you got at signup or from an admin")),
                            );
                            ui.add_space(10.0);
                            field_label(ui, tr!("Ny adgangskode", "New password"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.reset_password)
                                    .password(!self.show_password)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(10.0);
                            field_label(ui, tr!("Bekræft ny adgangskode", "Confirm new password"));
                            let pw = ui.add(
                                egui::TextEdit::singleline(&mut self.reset_confirm)
                                    .password(!self.show_password)
                                    .desired_width(f32::INFINITY),
                            );
                            crate::widgets::switch_row(
                                ui,
                                tr!("Vis adgangskode", "Show password"),
                                &mut self.show_password,
                            );
                            if pw.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit = true;
                            }
                            ui.add_space(14.0);
                            if ui
                                .add_enabled(
                                    !self.loading
                                        && !self.base_url.trim().is_empty()
                                        && !self.identity.trim().is_empty()
                                        && !self.reset_code.trim().is_empty()
                                        && !self.reset_password.is_empty()
                                        && !self.reset_confirm.is_empty(),
                                    egui::Button::new(
                                        egui::RichText::new(tr!("Nulstil adgangskode", "Reset password")).color(WHITE).strong(),
                                    )
                                    .fill(BLURPLE)
                                    .min_size(egui::vec2(ui.available_width(), 38.0)),
                                )
                                .clicked()
                            {
                                submit = true;
                            }
                            ui.add_space(8.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(tr!("Tilbage til login", "Back to login")).color(TEXT),
                                    )
                                    .min_size(egui::vec2(ui.available_width(), 32.0)),
                                )
                                .clicked()
                            {
                                self.forgot_mode = false;
                                self.connect_error = None;
                                self.reset_code.clear();
                                self.reset_password.clear();
                                self.reset_confirm.clear();
                            }
                        } else {
                            field_label(ui, tr!("Serveradresse", "Server address"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.base_url)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(tr!("fx https://chat.eksempel.dk", "e.g. https://chat.example.com")),
                            );
                            if sharkord_core::url::is_insecure_remote(&self.base_url) {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        tr!("Advarsel: Forbindelsen er ikke krypteret (http). Brug https, så adgangskode og nøgle ikke sendes i klartekst.", "Warning: The connection is not encrypted (http). Use https so passwords and keys are not sent in clear text."),
                                    )
                                    .color(egui::Color32::from_rgb(230, 160, 60))
                                    .size(11.5),
                                );
                            }
                            ui.add_space(10.0);
                            field_label(ui, tr!("Brugernavn", "Username"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.identity)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(10.0);
                            field_label(ui, tr!("Adgangskode", "Password"));
                            let pw = ui.add(
                                egui::TextEdit::singleline(&mut self.password)
                                    .password(!self.show_password)
                                    .desired_width(f32::INFINITY),
                            );
                            crate::widgets::switch_row(
                                ui,
                                tr!("Vis adgangskode", "Show password"),
                                &mut self.show_password,
                            );
                            if pw.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit = true;
                            }
                            ui.add_space(10.0);
                            field_label(ui, tr!("Invitation (valgfri)", "Invite (optional)"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.invite)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(14.0);
                            if ui
                                .add_enabled(
                                    !self.loading
                                        && !self.identity.trim().is_empty()
                                        && !self.password.is_empty(),
                                    egui::Button::new(
                                        egui::RichText::new(tr!("Log ind", "Log in")).color(WHITE).strong(),
                                    )
                                    .fill(BLURPLE)
                                    .min_size(egui::vec2(ui.available_width(), 38.0)),
                                )
                                .clicked()
                            {
                                submit = true;
                            }
                            if self.config.token.is_some() && !self.loading {
                                ui.add_space(8.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(tr!("Genforbind med gemt login", "Reconnect with saved login"))
                                                .color(TEXT),
                                        )
                                        .min_size(egui::vec2(ui.available_width(), 32.0)),
                                    )
                                    .clicked()
                                {
                                    retry_saved = true;
                                }
                            }
                            ui.add_space(4.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(tr!("Glemt adgangskode?", "Forgot password?"))
                                            .color(MUTED),
                                    )
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::NONE),
                                )
                                .clicked()
                            {
                                self.forgot_mode = true;
                                self.connect_error = None;
                                self.reset_code.clear();
                                self.reset_password.clear();
                                self.reset_confirm.clear();
                                if self.base_url.trim().is_empty() {
                                    self.base_url = "http://localhost:4991".to_string();
                                }
                            }
                        }
                    });
                    if self.loading {
                        ui.add_space(12.0);
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(if self.forgot_mode {
                                    tr!("Nulstiller...", "Resetting...")
                                } else {
                                    tr!("Forbinder...", "Connecting...")
                                })
                                .color(MUTED)
                                .size(12.0),
                            );
                        });
                    }
                    if let Some(err) = self.connect_error.clone() {
                        ui.add_space(10.0);
                        egui::Frame::NONE
                            .fill(RED_BG)
                            .corner_radius(6.0)
                            .inner_margin(8.0)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.colored_label(
                                    egui::Color32::from_rgb(248, 160, 160),
                                    tr_fmt!("Fejl: {err}", "Error: {err}"),
                                );
                            });
                    }
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(tr_fmt!(
                                "Version {} · ikke tilknyttet Sharkord", "Version {} · not affiliated with Sharkord",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .color(MUTED)
                            .size(11.0),
                        );
                    });
                });
        });

        if retry_saved {
            self.reconnect_attempts = 0;
            self.reconnect_at = None;
            self.retry_saved_login();
        }
        if submit && !self.loading {
            if let Some((base_url, token, recovery_code)) = self
                .server_prompt
                .as_ref()
                .map(|p| (p.base_url.clone(), p.token.clone(), p.recovery_code.clone()))
            {
                if !self.server_password.is_empty() {
                    let server_password = self.server_password.clone();
                    self.loading = true;
                    self.connect_error = None;
                    let _ = self.cmd_tx.send(UiCommand::ConnectWithToken {
                        base_url,
                        token,
                        server_password: Some(server_password),
                        recovery_code,
                    });
                }
            } else if self.forgot_mode {
                self.submit_reset_password();
            } else {
                self.submit_connect();
            }
        }
    }

    fn ui_thread_panel(&mut self, ui: &mut egui::Ui, images: &mut ImageCache) {
        let ctx_owned = ui.ctx().clone();
        let ctx: &egui::Context = &ctx_owned;
        let Some(parent_id) = self.state.as_ref().and_then(|s| s.thread_open) else {
            return;
        };
        let cmd_tx = self.cmd_tx.clone();
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let parent = state
            .thread_parent
            .clone()
            .filter(|p| p.id == parent_id)
            .or_else(|| state.messages.iter().find(|m| m.id == parent_id).cloned());
        let Some(parent) = parent else {
            let loading = state.thread_parent_loading;
            let mut close = false;
            egui::Panel::right("thread_panel")
                .resizable(false)
                .exact_size(380.0)
                .frame(egui::Frame::NONE.fill(SIDEBAR))
                .show(ui, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(egui::RichText::new("🧵").size(15.0));
                        ui.label(
                            egui::RichText::new(tr!("Tråd", "Thread"))
                                .strong()
                                .size(15.0)
                                .color(TEXT),
                        );
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.add_space(8.0);
                                if ui.small_button(tr!("Luk", "Close")).clicked() {
                                    close = true;
                                }
                            },
                        );
                    });
                    ui.separator();
                    ui.add_space(20.0);
                    if loading {
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(tr!("Henter besked...", "Loading message..."))
                                    .color(MUTED)
                                    .size(12.5),
                            );
                        });
                    } else {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(tr!("Kunne ikke hente beskeden.", "Could not load the message."))
                                    .color(MUTED)
                                    .size(12.5),
                            );
                        });
                    }
                });
            if close {
                state.thread_open = None;
                state.thread_parent = None;
                state.thread_parent_loading = false;
                state.thread_input.clear();
                state.thread_loading = false;
            }
            return;
        };
        if state.thread_parent.as_ref().map(|p| p.id) != Some(parent_id) {
            state.thread_parent = Some(parent.clone());
        }
        let channel_id = parent.channel_id;
        let channel_label = channel_title(state, channel_id);
        let replies = state.thread_messages_for(parent_id).to_vec();
        let users_by_id: HashMap<i64, User> =
            state.users.iter().map(|u| (u.id, u.clone())).collect();
        let is_followed = state
            .followed_threads
            .iter()
            .any(|t| t.parent_message_id == parent_id);
        let ctx_clone = ctx.clone();
        let mut close = false;
        let mut toggle_follow: Option<bool> = None;
        egui::Panel::right("thread_panel")
            .resizable(false)
            .exact_size(380.0)
            .frame(egui::Frame::NONE.fill(SIDEBAR))
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("🧵").size(15.0));
                    ui.label(
                        egui::RichText::new(tr!("Tråd", "Thread"))
                            .strong()
                            .size(15.0)
                            .color(TEXT),
                    );
                    ui.label(
                        egui::RichText::new(truncate_chars(&channel_label, 18))
                            .color(MUTED)
                            .size(12.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(8.0);
                        if ui.small_button(tr!("Luk", "Close")).clicked() {
                            close = true;
                        }
                        let follow_label = if is_followed { tr!("Følger", "Following") } else { tr!("Følg", "Follow") };
                        if ui
                            .small_button(follow_label)
                            .on_hover_text(if is_followed {
                                tr!("Slå følge fra", "Unfollow")
                            } else {
                                tr!("Følg tråden og få nye svar vist i sidebaren", "Follow the thread and see new replies in the sidebar")
                            })
                            .clicked()
                        {
                            toggle_follow = Some(!is_followed);
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .fill(CARD_DARK)
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let author = parent
                                    .user_id
                                    .map(|id| state.user_name(id))
                                    .unwrap_or_else(|| {
                                        if parent.plugin_id.is_some() {
                                            tr!("Udvidelse", "Extension").to_string()
                                        } else {
                                            tr!("Ukendt", "Unknown").to_string()
                                        }
                                    });
                                let user = parent.user_id.and_then(|id| users_by_id.get(&id));
                                let color = user
                                    .map(|u| user_color(u.id, u.profile_color.as_deref()))
                                    .unwrap_or(egui::Color32::from_rgb(90, 100, 120));
                                let online = user.is_some_and(|u| u.is_online());
                                let tex = user
                                    .and_then(|u| images::user_avatar_url(&state.base_url, u))
                                    .and_then(|url| images.texture(&ctx_clone, &cmd_tx, &url));
                                ui.horizontal(|ui| {
                                    let _ = avatar_tex(ui, &author, Some(color), 12.0, online, tex);
                                    ui.label(
                                        egui::RichText::new(author)
                                            .strong()
                                            .size(13.5)
                                            .color(color),
                                    );
                                    let time = Local
                                        .timestamp_millis_opt(parent.created_at)
                                        .single()
                                        .map(|t| t.format("%d-%m-%Y %H:%M").to_string())
                                        .unwrap_or_default();
                                    ui.label(egui::RichText::new(time).color(MUTED).size(10.5));
                                });
                                ui.add_space(4.0);
                                render_message_content(
                                    ui,
                                    &parent,
                                    state,
                                    &ctx_clone,
                                    &cmd_tx,
                                    images,
                                );
                            });
                        ui.add_space(6.0);
                        if state.thread_loading {
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.spinner();
                                ui.label(egui::RichText::new(tr!("Henter svar...", "Loading replies...")).color(MUTED));
                            });
                        } else if replies.is_empty() {
                            ui.add_space(18.0);
                            ui.vertical_centered(|ui| {
                                ui.label(egui::RichText::new("💬").size(24.0).color(MUTED));
                                ui.label(
                                    egui::RichText::new(tr!("Ingen svar endnu.", "No replies yet."))
                                        .color(TEXT_SOFT)
                                        .size(13.0),
                                );
                                ui.label(
                                    egui::RichText::new(tr!("Vær den første til at svare.", "Be the first to reply."))
                                        .color(MUTED)
                                        .size(11.5),
                                );
                            });
                        }
                        for reply in &replies {
                            render_message_ex(
                                ui,
                                reply,
                                &users_by_id,
                                state,
                                &ctx_clone,
                                &cmd_tx,
                                images,
                                true,
                            );
                        }
                    });
                ui.separator();
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 78.0).max(80.0);
                            let thread_sending = state.thread_sending == Some(parent_id);
                            let resp = ui.add_enabled(
                                !thread_sending,
                                egui::TextEdit::singleline(&mut state.thread_input)
                                    .hint_text(tr!("Svar i tråden...", "Reply in thread..."))
                                    .desired_width(width)
                                    .text_color(TEXT),
                            );
                            let enter = resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let locked =
                                thread_sending || state.sending_message == Some(channel_id);
                            let ready = !state.thread_input.trim().is_empty() && !locked;
                            let clicked = ui
                                .add_enabled(
                                    ready,
                                    egui::Button::new(
                                        egui::RichText::new(if thread_sending {
                                            tr!("Sender...", "Sending...")
                                        } else {
                                            "Send"
                                        })
                                        .color(WHITE)
                                        .strong(),
                                    )
                                    .fill(if ready { BLURPLE } else { SEL_BG }),
                                )
                                .clicked();
                            if (enter || clicked) && ready {
                                // Keep the reply text until the worker confirms
                                // that the message was sent.
                                let mut content = state.thread_input.clone();
                                if state.prefs.convert_ascii_emoji {
                                    content = convert_ascii_emoji(&content);
                                }
                                state.error = None;
                                state.thread_sending = Some(parent_id);
                                let _ = cmd_tx.send(UiCommand::SendMessage {
                                    channel_id,
                                    content,
                                    reply_to: None,
                                    parent_message_id: Some(parent_id),
                                    files: Vec::new(),
                                });
                                resp.request_focus();
                            }
                        });
                    });
            });
        if close {
            state.thread_open = None;
            state.thread_parent = None;
            state.thread_parent_loading = false;
            state.thread_input.clear();
            state.thread_loading = false;
        }
        if let Some(follow) = toggle_follow {
            let _ = cmd_tx.send(UiCommand::RpcMutate {
                key: "thread.follow".to_string(),
                path: "threads.setFollow".to_string(),
                input: Some(serde_json::json!({
                    "parentMessageId": parent_id,
                    "follow": follow
                })),
                ok: String::new(),
            });
            if follow {
                if !state
                    .followed_threads
                    .iter()
                    .any(|t| t.parent_message_id == parent_id)
                {
                    let mut reply_user_ids = Vec::new();
                    for reply in &replies {
                        if let Some(uid) = reply.user_id {
                            if !reply_user_ids.contains(&uid) {
                                reply_user_ids.push(uid);
                            }
                        }
                    }
                    state.followed_threads.insert(
                        0,
                        FollowedThread {
                            parent_message_id: parent_id,
                            channel_id: parent.channel_id,
                            user_id: parent.user_id,
                            plugin_id: parent.plugin_id.clone(),
                            content: parent.content.clone(),
                            last_reply_at: replies
                                .last()
                                .map(|m| m.created_at)
                                .unwrap_or(parent.created_at),
                            reply_count: replies.len() as i64,
                            reply_user_ids,
                            unread_count: 0,
                            has_unread_mention: false,
                        },
                    );
                }
            } else {
                state
                    .followed_threads
                    .retain(|t| t.parent_message_id != parent_id);
            }
        }
    }

    fn ui_search_dialog(&mut self, ctx: &egui::Context) {
        if !self.search_open {
            return;
        }
        if self.state.is_none() {
            self.search_open = false;
            return;
        }
        let users: HashMap<i64, String> = self
            .state
            .as_ref()
            .map(|s| s.users.iter().map(|u| (u.id, u.name.clone())).collect())
            .unwrap_or_default();
        let open = self.search_open;
        let mut do_search = false;
        let mut jump: Option<(i64, Option<i64>, Option<i64>)> = None;
        let mut close = false;
        egui::Window::new(tr!("Søg i beskeder", "Search messages"))
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .default_height(460.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr!("Søg i beskeder", "Search messages"))
                            .strong()
                            .color(TEXT)
                            .size(15.0),
                    );
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if close_x_button(ui) {
                                close = true;
                            }
                        },
                    );
                });
                ui.label(
                    egui::RichText::new(tr!("Søg i beskeder og filer (2-24 tegn). Ctrl+K åbner denne dialog.", "Search messages and files (2-24 characters). Ctrl+K opens this dialog."))
                        .color(MUTED)
                        .size(12.0),
                );
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text(tr!("Søg efter indhold...", "Search for content..."))
                            .desired_width(400.0)
                            .text_color(TEXT),
                    );
                    if self.search_focus {
                        resp.request_focus();
                        self.search_focus = false;
                    }
                    let enter = resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(
                            !self.search_loading,
                            egui::Button::new(egui::RichText::new(tr!("Søg", "Search")).color(WHITE).strong())
                                .fill(BLURPLE),
                        )
                        .clicked()
                        || enter
                    {
                        do_search = true;
                    }
                    if self.search_loading {
                        ui.spinner();
                    }
                });
                if let Some(error) = self.search_error.as_ref() {
                    ui.label(
                        egui::RichText::new(error)
                            .color(egui::Color32::from_rgb(230, 90, 90))
                            .size(12.0),
                    );
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(340.0)
                    .show(ui, |ui| {
                        let Some(results) = self.search_results.as_ref() else {
                            ui.label(
                                egui::RichText::new(tr!("Skriv mindst 2 tegn og tryk Enter for at søge.", "Type at least 2 characters and press Enter to search."))
                                    .color(MUTED)
                                    .size(12.0),
                            );
                            return;
                        };
                        let messages = &results.messages;
                        let files = &results.files;
                        if messages.is_empty() && files.is_empty() {
                            ui.label(
                                egui::RichText::new(tr!("Ingen resultater.", "No results.")).color(MUTED),
                            );
                        }
                        if !messages.is_empty() {
                            ui.label(
                                egui::RichText::new(tr_fmt!("BESKEDER ({})", "MESSAGES ({})", messages.len()))
                                    .color(MUTED)
                                    .size(11.0)
                                    .strong(),
                            );
                        }
                        for m in messages {
                            let author = m
                                .user_id
                                .and_then(|id| users.get(&id))
                                .map(String::as_str)
                                .unwrap_or(tr!("Ukendt", "Unknown"));
                            let time = m
                                .created_at
                                .and_then(|ms| Local.timestamp_millis_opt(ms).single())
                                .map(|t| t.format("%d-%m-%Y %H:%M").to_string())
                                .unwrap_or_default();
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("#{}", m.channel_name))
                                        .color(BLURPLE)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    egui::RichText::new(author)
                                        .color(TEXT)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    egui::RichText::new(&time).color(MUTED).size(11.0),
                                );
                            });
                            ui.label(
                                egui::RichText::new(truncate_chars(&m.plain_content, 180))
                                    .color(TEXT_SOFT)
                                    .size(13.0),
                            );
                            if ui.small_button(tr!("Gå til besked", "Go to message")).clicked() {
                                jump = Some((m.channel_id, m.id, m.parent_id));
                            }
                            ui.separator();
                        }
                        if !files.is_empty() {
                            ui.label(
                                egui::RichText::new(tr_fmt!("FILER ({})", "FILES ({})", files.len()))
                                    .color(MUTED)
                                    .size(11.0)
                                    .strong(),
                            );
                        }
                        for f in files {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("#{}", f.channel_name))
                                        .color(BLURPLE)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    egui::RichText::new(format!("📎 {}", f.name))
                                        .color(TEXT)
                                        .size(12.5),
                                );
                            });
                            if !f.snippet.is_empty() {
                                ui.label(
                                    egui::RichText::new(truncate_chars(&f.snippet, 140))
                                        .color(MUTED)
                                        .size(12.0),
                                );
                            }
                            if ui.small_button(tr!("Gå til fil", "Go to file")).clicked() {
                                jump = Some((f.channel_id, f.message_id, None));
                            }
                            ui.separator();
                        }
                        if results.truncated {
                            ui.label(
                                egui::RichText::new(
                                    tr!("Resultatet er afkortet – skriv en mere præcis søgning.", "The result is truncated – write a more specific search."),
                                )
                                .color(MUTED)
                                .size(11.5),
                            );
                        }
                    });
                if ui.button(tr!("Luk", "Close")).clicked() {
                    close = true;
                }
            });
        if do_search {
            let query = self.search_query.trim().to_lowercase();
            if query.chars().count() < 2 || query.chars().count() > 24 {
                self.search_error =
                    Some(tr!("Søgningen skal være på 2 til 24 tegn.", "The search must be 2 to 24 characters.").to_string());
            } else {
                self.search_loading = true;
                self.search_error = None;
                self.search_results = None;
                let _ = self.cmd_tx.send(UiCommand::RpcQuery {
                    key: "search.results".to_string(),
                    path: "messages.search".to_string(),
                    input: Some(serde_json::json!({ "query": query })),
                });
            }
        }
        if let Some((channel_id, message_id, parent_id)) = jump {
            if let Some(state) = self.state.as_mut() {
                state.voice_view = None;
                state.confirm_move_call = None;
                state.switch_draft_to(channel_id);
                state.select_channel(channel_id);
                state.thread_open = None;
                state.thread_parent = None;
                state.thread_parent_loading = false;
                state.thread_loading = false;
                state.thread_input.clear();
                state.reply_target = None;
                state.editing = None;
                state.emoji_picker_for = None;
                state.scroll_to_message = message_id;
                state.input_focus = true;
            }
            let _ = self.cmd_tx.send(UiCommand::SelectChannel { channel_id });
            if let Some(parent_id) = parent_id {
                if let Some(state) = self.state.as_mut() {
                    open_thread_by_id(state, &self.cmd_tx, parent_id);
                }
            }
            self.search_open = false;
        } else if close || !open {
            self.search_open = false;
        }
    }

    fn ui_session(&mut self, ui: &mut egui::Ui) {
        let ctx_owned = ui.ctx().clone();
        let ctx: &egui::Context = &ctx_owned;
        let cmd_tx = self.cmd_tx.clone();
        let mut images = std::mem::take(&mut self.images);
        let mut open_user_settings = false;

        // Banner across the top when the update check found a newer release.
        if let Some((latest, url)) = self.update_notice.clone() {
            egui::Panel::top("update_notice")
                .resizable(false)
                .frame(
                    egui::Frame::NONE
                        .fill(egui::Color32::from_rgb(32, 64, 48))
                        .inner_margin(egui::Margin::symmetric(12, 6)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(tr_fmt!(
                                "Ny version {latest} findes. Du bruger {}.",
                                "New version {latest} is available. You are using {}.",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .color(egui::Color32::from_rgb(205, 240, 215))
                            .size(12.5),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr!(
                                        "Åbn downloadside",
                                        "Open download page"
                                    ))
                                    .color(egui::Color32::WHITE)
                                    .strong(),
                                )
                                .fill(egui::Color32::from_rgb(60, 130, 85)),
                            )
                            .clicked()
                        {
                            crate::admin::open_url(&url);
                        }
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .button(tr!("Luk", "Close"))
                                    .on_hover_text(tr!(
                                        "Skjul beskeden indtil næste gang, du åbner appen.",
                                        "Hide the message until you open the app again."
                                    ))
                                    .clicked()
                                {
                                    self.update_notice = None;
                                    self.update_notice_dismissed = true;
                                }
                            },
                        );
                    });
                });
        }

        if let Some(state) = self.state.as_mut() {
            if state.sidebar_mode == SidebarMode::Threads
                && !state.threads_loaded
                && !state.threads_loading
            {
                state.threads_loading = true;
                let _ = cmd_tx.send(UiCommand::RpcQuery {
                    key: "threads.followed".to_string(),
                    path: "threads.getFollowed".to_string(),
                    input: Some(serde_json::json!({})),
                });
            }
        }

        // Channel sidebar: server menu, DMs, threads, channels, voice status and user panel.
        egui::Panel::left("channel_panel")
            .resizable(false)
            .exact_size(240.0)
            .frame(egui::Frame::NONE.fill(SIDEBAR))
            .show(ui, |ui| {
                let Some(state) = self.state.as_mut() else {
                    return;
                };
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);

                egui::Frame::NONE
                    .fill(SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(12, 0))
                    .show(ui, |ui| {
                        ui.set_height(48.0);
                        ui.horizontal_centered(|ui| {
                            let logo_tex = state
                                .server_logo
                                .as_ref()
                                .and_then(|logo| images::file_url(&state.base_url, logo))
                                .and_then(|url| images.texture(ui.ctx(), &cmd_tx, &url));
                            if let Some(tex) = logo_tex {
                                ui.add(
                                    egui::Image::new(egui::load::SizedTexture::new(
                                        tex,
                                        egui::vec2(24.0, 24.0),
                                    ))
                                    .corner_radius(6.0),
                                );
                                ui.add_space(2.0);
                            }
                            let can_admin = can_open_admin(&state.permissions);
                            let server_btn = egui::Button::new(
                                egui::RichText::new(truncate_chars(&state.server_name, 20))
                                    .strong()
                                    .size(15.0)
                                    .color(TEXT),
                            )
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::NONE);
                            let resp = ui.add(server_btn);
                            let resp = if can_admin {
                                resp.on_hover_text(tr!("Serverindstillinger", "Server settings"))
                            } else {
                                resp
                            };
                            if can_admin && resp.clicked() {
                                self.user_settings.close();
                                self.admin.open_and_load(&cmd_tx);
                            }
                            chevron_down(ui, MUTED);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.scope(|ui| {
                                        let visuals = ui.visuals_mut();
                                        visuals.widgets.inactive.bg_fill =
                                            egui::Color32::TRANSPARENT;
                                        visuals.widgets.inactive.weak_bg_fill =
                                            egui::Color32::TRANSPARENT;
                                        visuals.widgets.inactive.bg_stroke =
                                            egui::Stroke::NONE;
                                        visuals.widgets.hovered.bg_fill = HOVER;
                                        visuals.widgets.hovered.weak_bg_fill = HOVER;
                                        visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
                                        visuals.widgets.open.bg_fill = SEL_BG;
                                        visuals.widgets.open.weak_bg_fill = SEL_BG;
                                        visuals.widgets.open.bg_stroke = egui::Stroke::NONE;
                                        ui.menu_button("☰", |ui| {
                                            let can_add_category = has_permission(
                                                &state.permissions,
                                                "MANAGE_CATEGORIES",
                                            );
                                            if ui
                                                .add_enabled(
                                                    can_add_category,
                                                    egui::Button::new(tr!("Tilføj kategori", "Add category")),
                                                )
                                                .clicked()
                                            {
                                                self.add_category_open = true;
                                                self.add_category_name.clear();
                                                ui.close();
                                            }
                                            if can_open_admin(&state.permissions)
                                                && ui.button(tr!("Serverindstillinger", "Server settings")).clicked()
                                            {
                                                self.user_settings.close();
                                                self.admin.open_and_load(&cmd_tx);
                                                ui.close();
                                            }
                                            let can_manage_channels = has_permission(
                                                &state.permissions,
                                                "MANAGE_CHANNELS",
                                            ) || has_permission(
                                                &state.permissions,
                                                "MANAGE_CATEGORIES",
                                            ) || has_permission(
                                                &state.permissions,
                                                "MANAGE_CHANNEL_PERMISSIONS",
                                            );
                                            if can_manage_channels
                                                && ui.button(tr!("Kanaler & kategorier", "Channels & categories")).clicked()
                                            {
                                                self.user_settings.close();
                                                self.admin.open_channels();
                                                ui.close();
                                            }
                                            ui.separator();
                                            if ui
                                                .button(
                                                    egui::RichText::new(tr!("Log ud / skift server", "Log out / switch server"))
                                                        .color(egui::Color32::from_rgb(
                                                            230, 90, 90,
                                                        )),
                                                )
                                                .on_hover_text(
                                                    tr!("Log ud til login-skærmen, hvor du kan skrive en anden serveradresse", "Log out to the login screen, where you can enter another server address"),
                                                )
                                                .clicked()
                                            {
                                                let _ = cmd_tx.send(UiCommand::Disconnect);
                                                ui.close();
                                            }
                                        });
                                    });
                                },
                            );
                        });
                    });
                let (top_line, _) = ui
                    .allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(top_line, 0.0, egui::Color32::from_rgb(30, 31, 34));

                // Direct Messages / Threads toggles, like the web client.
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let dm_enabled = state
                            .public_settings
                            .get("directMessagesEnabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        if dm_enabled {
                            let dm_unread: u64 = state
                                .direct_messages
                                .iter()
                                .filter(|dm| !state.is_deleted_user(dm.user_id))
                                .filter(|dm| {
                                    dm.closed_at
                                        .map_or(true, |closed| dm.last_message_at > closed)
                                })
                                .map(|dm| {
                                    state
                                        .unread
                                        .get(&dm.channel_id)
                                        .copied()
                                        .unwrap_or(0)
                                        .max(0) as u64
                                })
                                .sum();
                            let selected = state.sidebar_mode == SidebarMode::DirectMessages;
                            if sidebar_row(
                                ui,
                                selected,
                                false,
                                "💬",
                                tr!("Direkte beskeder", "Direct messages"),
                                Some(dm_unread),
                            )
                            .on_hover_text(if selected {
                                tr!("Luk direkte beskeder", "Close direct messages")
                            } else {
                                tr!("Åbn direkte beskeder", "Open direct messages")
                            })
                            .clicked()
                            {
                                state.sidebar_mode = if selected {
                                    SidebarMode::Channels
                                } else {
                                    SidebarMode::DirectMessages
                                };
                                state.dm_search_open = false;
                                state.dm_search_query.clear();
                            }
                        }
                        let threads_unread: u64 = state
                            .followed_threads
                            .iter()
                            .map(|t| t.unread_count.max(0) as u64)
                            .sum();
                        let selected = state.sidebar_mode == SidebarMode::Threads;
                        if sidebar_row(
                            ui,
                            selected,
                            false,
                            "🧵",
                            tr!("Tråde", "Threads"),
                            Some(threads_unread),
                        )
                        .on_hover_text(if selected {
                            tr!("Luk tråde", "Close threads")
                        } else {
                            tr!("Åbn tråde", "Open threads")
                        })
                        .clicked()
                        {
                            state.sidebar_mode = if selected {
                                SidebarMode::Channels
                            } else {
                                state.threads_loaded = false;
                                SidebarMode::Threads
                            };
                        }
                    });
                let (toggle_line, _) = ui
                    .allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(toggle_line, 0.0, egui::Color32::from_rgb(30, 31, 34));

                // Bottom: voice connection status and the user panel.
                egui::Panel::bottom("sidebar_bottom")
                    .resizable(false)
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        if let Some(vc) = state.local_voice_channel {
                            let name = state
                                .channels
                                .iter()
                                .find(|c| c.id == vc)
                                .map(|c| c.name.clone())
                                .unwrap_or_else(|| tr_fmt!("Kanal {vc}", "Channel {vc}"));
                            let own_voice = state
                                .voice_users
                                .get(&vc)
                                .and_then(|m| m.get(&state.own_user_id))
                                .cloned()
                                .unwrap_or_default();
                            let mut leave_clicked = false;
                            let mut cam_clicked = false;
                            let mut screen_clicked = false;
                            egui::Frame::NONE
                                .fill(CARD_DARK)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    // Green status row like the web client; click it to show transport stats.
                                    let (row_rect, row_resp) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 28.0),
                                        egui::Sense::click(),
                                    );
                                    if row_resp.hovered() {
                                        ui.painter().rect_filled(
                                            row_rect,
                                            0.0,
                                            egui::Color32::from_rgb(40, 42, 46),
                                        );
                                        ui.ctx()
                                            .set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    ui.painter().circle_filled(
                                        egui::pos2(row_rect.left() + 13.0, row_rect.center().y),
                                        3.5,
                                        VOICE_ON,
                                    );
                                    ui.painter().text(
                                        egui::pos2(row_rect.left() + 23.0, row_rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        tr!("Stemme forbundet", "Voice connected"),
                                        egui::FontId::proportional(12.0),
                                        VOICE_ON,
                                    );
                                    let stats_hint = if state.voice_stats_open {
                                        tr_fmt!("Skjul transport-statistik for {name}", "Hide transport statistics for {name}")
                                    } else {
                                        tr_fmt!("Vis transport-statistik for {name}", "Show transport statistics for {name}")
                                    };
                                    if row_resp.on_hover_text(stats_hint).clicked() {
                                        state.voice_stats_open = !state.voice_stats_open;
                                    }
                                    // Disconnect and quick camera/screen buttons, like the web client.
                                    egui::Frame::NONE
                                        .inner_margin(egui::Margin::symmetric(8, 7))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                if voice_disconnect_button(ui, tr!("Afbryd", "Disconnect")) {
                                                    leave_clicked = true;
                                                }
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if voice_side_button(
                                                            ui,
                                                            if own_voice.sharing_screen {
                                                                CallIcon::Monitor
                                                            } else {
                                                                CallIcon::MonitorOff
                                                            },
                                                            own_voice.sharing_screen,
                                                            WEB_ACTIVE_BLUE_SOFT,
                                                            if own_voice.sharing_screen {
                                                                tr!("Stop skærmdelingen", "Stop screen sharing")
                                                            } else {
                                                                tr!("Del din skærm", "Share your screen")
                                                            },
                                                        ) {
                                                            screen_clicked = true;
                                                        }
                                                        if voice_side_button(
                                                            ui,
                                                            if own_voice.webcam_enabled {
                                                                CallIcon::Video
                                                            } else {
                                                                CallIcon::VideoOff
                                                            },
                                                            own_voice.webcam_enabled,
                                                            WEB_ACTIVE_GREEN_SOFT,
                                                            if own_voice.webcam_enabled {
                                                                tr!("Slå kameraet fra", "Turn camera off")
                                                            } else {
                                                                tr!("Slå kameraet til", "Turn camera on")
                                                            },
                                                        ) {
                                                            cam_clicked = true;
                                                        }
                                                    },
                                                );
                                            });
                                        });
                                });
                            if leave_clicked {
                                let _ = cmd_tx.send(UiCommand::LeaveVoice);
                            }
                            if cam_clicked {
                                toggle_my_camera(state, &cmd_tx);
                            }
                            if screen_clicked {
                                toggle_my_screen_share(state, &cmd_tx, own_voice.sharing_screen);
                            }
                        }

                        let own_name = state.user_name(state.own_user_id);
                        let own_id = state.own_user_id;
                        let local_voice_channel = state.local_voice_channel;
                        let panel = own_voice_panel(state);
                        let own_state = panel.state.clone();
                        let in_voice = panel.channel_id.is_some();
                        let display_mic_muted = panel.mic_muted;
                        let display_sound_muted = panel.sound_muted;
                        let own_status_label = state
                            .users
                            .iter()
                            .find(|u| u.id == state.own_user_id)
                            .and_then(|u| u.status.as_deref())
                            .map(|s| match s {
                                "idle" => tr!("Fraværende", "Away"),
                                "offline" => "Offline",
                                _ => "Online",
                            })
                            .unwrap_or("Online");
                        let mut toggle: Option<(bool, bool)> = None;
                        egui::Frame::NONE
                            .fill(CARD_DARK)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let own_tex = state
                                        .users
                                        .iter()
                                        .find(|u| u.id == state.own_user_id)
                                        .and_then(|u| images::user_avatar_url(&state.base_url, u))
                                        .and_then(|url| images.texture(ui.ctx(), &cmd_tx, &url));
                                    let avatar_resp = avatar_tex(ui, &own_name, None, 14.0, true, own_tex)
                                        .on_hover_text(tr!("Vis profil", "View profile"));
                                    if avatar_resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if avatar_resp.clicked() {
                                        let pos = egui::pos2(
                                            avatar_resp.rect.right() + 8.0,
                                            avatar_resp.rect.bottom(),
                                        );
                                        open_user_popover(
                                            state,
                                            own_id,
                                            pos,
                                            egui::Align2::LEFT_BOTTOM,
                                        );
                                    }
                                    ui.vertical(|ui| {
                                        let name_resp = ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(truncate_chars(
                                                        &own_name, 15,
                                                    ))
                                                    .strong()
                                                    .size(13.5)
                                                    .color(TEXT),
                                                )
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE),
                                            )
                                            .on_hover_text(tr!("Vis profil", "View profile"));
                                        if name_resp.clicked() {
                                            let pos = egui::pos2(
                                                name_resp.rect.right() + 8.0,
                                                name_resp.rect.bottom(),
                                            );
                                            open_user_popover(
                                                state,
                                                own_id,
                                                pos,
                                                egui::Align2::LEFT_BOTTOM,
                                            );
                                        }
                                        ui.label(
                                            egui::RichText::new(own_status_label)
                                                .color(MUTED)
                                                .size(11.0),
                                        )
                                        .on_hover_text(
                                            tr!("Sharkord viser status automatisk (online/offline). Der findes ikke en statusmenu i Sharkord.", "Sharkord shows status automatically (online/offline). Sharkord has no status menu."),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 3.0;
                                            if ui_icon_button(
                                                ui,
                                                UiIcon::Gear,
                                                true,
                                                false,
                                                tr!("Brugerindstillinger", "User settings"),
                                            )
                                            .clicked()
                                            {
                                                self.admin.close();
                                                open_user_settings = true;
                                            }
                                            let sound_tip = if in_voice && !panel.local {
                                                tr!(
                                                    "Opkaldet kører i en anden fane eller på en anden enhed. Skift lyd der.",
                                                    "The call is running in another tab or on another device. Change sound there."
                                                )
                                            } else if display_sound_muted {
                                                tr!("Slå lyd til", "Unmute sound")
                                            } else {
                                                tr!("Slå lyd fra", "Mute sound")
                                            };
                                            if ui_icon_button(
                                                ui,
                                                UiIcon::Headphones,
                                                panel.can_toggle,
                                                display_sound_muted,
                                                sound_tip,
                                            )
                                            .clicked()
                                            {
                                                if panel.local {
                                                    toggle = Some(toggle_sound_state(
                                                        own_state.mic_muted,
                                                        own_state.sound_muted,
                                                        own_state.server_muted,
                                                        &mut state.deafen_restores_mic,
                                                        &state.prefs,
                                                    ));
                                                } else if !in_voice {
                                                    let (mic, sound) = toggle_sound_state(
                                                        state.pending_mic_muted,
                                                        state.pending_sound_muted,
                                                        false,
                                                        &mut state.deafen_restores_mic,
                                                        &state.prefs,
                                                    );
                                                    state.pending_mic_muted = mic;
                                                    state.pending_sound_muted = sound;
                                                }
                                            }
                                            // The mic button stays usable while deafened: one
                                            // click then turns both the microphone and the
                                            // sound back on. Only a moderator mute locks it.
                                            let (mic_enabled, mic_tip) =
                                                if in_voice && !panel.local {
                                                    (
                                                        panel.can_toggle,
                                                        tr!(
                                                            "Opkaldet kører i en anden fane eller på en anden enhed. Skift mikrofon der.",
                                                            "The call is running in another tab or on another device. Change microphone there."
                                                        ),
                                                    )
                                                } else {
                                                    let (enabled, tip) = mic_button_policy(
                                                        panel.mic_muted,
                                                        panel.sound_muted,
                                                        panel.server_muted,
                                                    );
                                                    (panel.can_toggle && enabled, tip)
                                                };
                                            if ui_icon_button(
                                                ui,
                                                UiIcon::Mic,
                                                mic_enabled,
                                                display_mic_muted,
                                                mic_tip,
                                            )
                                            .clicked()
                                            {
                                                if panel.local {
                                                    if let Some(next) = toggle_mic_state(
                                                        own_state.mic_muted,
                                                        own_state.sound_muted,
                                                        own_state.server_muted,
                                                        &mut state.deafen_restores_mic,
                                                        &state.prefs,
                                                    ) {
                                                        toggle = Some(next);
                                                    }
                                                } else if !in_voice {
                                                    if let Some(next) = toggle_mic_state(
                                                        state.pending_mic_muted,
                                                        state.pending_sound_muted,
                                                        false,
                                                        &mut state.deafen_restores_mic,
                                                        &state.prefs,
                                                    ) {
                                                        state.pending_mic_muted = next.0;
                                                        state.pending_sound_muted = next.1;
                                                    }
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                        if let (Some(vc), Some((mic_muted, sound_muted))) =
                            (local_voice_channel, toggle)
                        {
                            state.pending_mic_muted = mic_muted;
                            state.pending_sound_muted = sound_muted;
                            let _ = cmd_tx.send(UiCommand::UpdateVoiceState {
                                channel_id: vc,
                                mic_muted,
                                sound_muted,
                                webcam_enabled: own_state.webcam_enabled,
                                sharing_screen: own_state.sharing_screen,
                            });
                        }
                    });

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());

                                match state.sidebar_mode {
                                    SidebarMode::Channels => {
                                // Channels grouped by category.
                                let categories = state.sorted_categories();
                                let channels: Vec<Channel> = state
                                    .sorted_channels()
                                    .into_iter()
                                    .filter(|c| !c.is_dm)
                                    .collect();
                                let can_manage_channels =
                                    has_permission(&state.permissions, "MANAGE_CHANNELS");

                                for category in &categories {
                                    let in_cat: Vec<&Channel> = channels
                                        .iter()
                                        .filter(|c| c.category_id == Some(category.id))
                                        .collect();
                                    if in_cat.is_empty() {
                                        continue;
                                    }
                                    ui.add_space(12.0);
                                    ui.horizontal(|ui| {
                                        chevron_down(ui, MUTED);
                                        ui.label(
                                            egui::RichText::new(&category.name)
                                                .color(MUTED)
                                                .size(12.0),
                                        );
                                        if can_manage_channels {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(
                                                    egui::Align::Center,
                                                ),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("+")
                                                                    .color(MUTED)
                                                                    .size(16.0),
                                                            )
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE),
                                                        )
                                                        .on_hover_text(tr!("Tilføj kanal", "Add channel"))
                                                        .clicked()
                                                    {
                                                        self.user_settings.close();
                                                        self.admin.open_channels();
                                                    }
                                                },
                                            );
                                        }
                                    });
                                    ui.add_space(2.0);
                                    for channel in in_cat {
                                        channel_row(ui, state, channel, &cmd_tx, &mut images);
                                    }
                                }

                                let uncategorized: Vec<&Channel> = channels
                                    .iter()
                                    .filter(|c| c.category_id.is_none())
                                    .collect();
                                if !uncategorized.is_empty() {
                                    ui.add_space(12.0);
                                    ui.horizontal(|ui| {
                                        chevron_down(ui, MUTED);
                                        ui.label(
                                            egui::RichText::new(tr!("ANDRE", "OTHERS"))
                                                .color(MUTED)
                                                .size(11.0)
                                                .strong(),
                                        );
                                    });
                                    ui.add_space(2.0);
                                    for channel in uncategorized {
                                        channel_row(ui, state, channel, &cmd_tx, &mut images);
                                    }
                                }

                                if channels.is_empty() && categories.is_empty() {
                                    ui.label(
                                        egui::RichText::new(tr!("Ingen kanaler", "No channels"))
                                            .color(MUTED)
                                            .size(12.0),
                                    );
                                }
                                ui.add_space(10.0);
                                    }
                                    SidebarMode::DirectMessages => {
                                        ui.add_space(8.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(tr!("DIREKTE BESKEDER", "DIRECT MESSAGES"))
                                                    .color(MUTED)
                                                    .size(11.0)
                                                    .strong(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let label = if state.dm_search_open { "×" } else { "+" };
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new(label)
                                                                    .color(MUTED)
                                                                    .size(16.0),
                                                            )
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE),
                                                        )
                                                        .on_hover_text(if state.dm_search_open {
                                                            tr!("Luk søgning", "Close search")
                                                        } else {
                                                            tr!("Start ny samtale", "Start new conversation")
                                                        })
                                                        .clicked()
                                                    {
                                                        state.dm_search_open = !state.dm_search_open;
                                                        state.dm_search_query.clear();
                                                    }
                                                },
                                            );
                                        });
                                        if state.dm_search_open {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut state.dm_search_query)
                                                    .hint_text(tr!("Søg bruger...", "Search user..."))
                                                    .desired_width(f32::INFINITY)
                                                    .text_color(TEXT),
                                            );
                                            ui.add_space(3.0);
                                            let query = state.dm_search_query.trim().to_lowercase();
                                            let existing: Vec<i64> = state
                                                .direct_messages
                                                .iter()
                                                .filter(|dm| {
                                                    dm.closed_at.map_or(true, |closed| {
                                                        dm.last_message_at > closed
                                                    })
                                                })
                                                .map(|dm| dm.user_id)
                                                .collect();
                                            let candidates: Vec<User> = state
                                                .sorted_users()
                                                .into_iter()
                                                .filter(|u| {
                                                    u.id != state.own_user_id
                                                        && !u.banned
                                                        && !existing.contains(&u.id)
                                                        && u.name.to_lowercase().contains(&query)
                                                })
                                                .take(30)
                                                .collect();
                                            if candidates.is_empty() {
                                                ui.label(
                                                    egui::RichText::new(tr!("Ingen brugere tilgængelige", "No users available"))
                                                        .color(MUTED)
                                                        .size(11.5),
                                                );
                                            }
                                            let mut start_dm: Option<i64> = None;
                                            for user in &candidates {
                                                let color = user_color(
                                                    user.id,
                                                    user.profile_color.as_deref(),
                                                );
                                                let tex = images::user_avatar_url(
                                                    &state.base_url,
                                                    user,
                                                )
                                                .and_then(|url| {
                                                    images.texture(ui.ctx(), &cmd_tx, &url)
                                                });
                                                ui.horizontal(|ui| {
                                                    let _ = avatar_tex(
                                                        ui,
                                                        &user.name,
                                                        Some(color),
                                                        9.0,
                                                        user.is_online(),
                                                        tex,
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new(
                                                                    truncate_chars(&user.name, 20),
                                                                )
                                                                .color(TEXT)
                                                                .size(13.0),
                                                            )
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE),
                                                        )
                                                        .clicked()
                                                    {
                                                        start_dm = Some(user.id);
                                                    }
                                                });
                                            }
                                            if let Some(uid) = start_dm {
                                                state.dm_search_open = false;
                                                state.dm_search_query.clear();
                                                let _ = cmd_tx.send(UiCommand::OpenDm {
                                                    user_id: uid,
                                                });
                                            }
                                            ui.separator();
                                        }
                                        let mut dms = state.direct_messages.clone();
                                        dms.retain(|dm| {
                                            !state.is_deleted_user(dm.user_id)
                                                && dm.closed_at.map_or(true, |closed| {
                                                    dm.last_message_at > closed
                                                })
                                        });
                                        dms.sort_by(|a, b| {
                                            b.last_message_at.cmp(&a.last_message_at)
                                        });
                                        if dms.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(tr!("Ingen direkte beskeder endnu", "No direct messages yet"))
                                                    .color(MUTED)
                                                    .size(12.0),
                                            );
                                        }
                                        for dm in &dms {
                                            let other = state.user_name(dm.user_id);
                                            let color = user_profile_color(state, dm.user_id);
                                            let online = state
                                                .users
                                                .iter()
                                                .find(|u| u.id == dm.user_id)
                                                .is_some_and(|u| u.is_online());
                                            let unread = state
                                                .unread
                                                .get(&dm.channel_id)
                                                .copied()
                                                .unwrap_or(0)
                                                .max(0) as u64;
                                            let selected = state.selected_channel
                                                == Some(dm.channel_id)
                                                && state.voice_view.is_none();
                                            let dm_tex = state
                                                .users
                                                .iter()
                                                .find(|u| u.id == dm.user_id)
                                                .and_then(|u| {
                                                    images::user_avatar_url(&state.base_url, u)
                                                })
                                                .and_then(|url| {
                                                    images.texture(ui.ctx(), &cmd_tx, &url)
                                                });
                                            let (resp, closed) = dm_row(
                                                ui,
                                                dm.channel_id,
                                                &other,
                                                color,
                                                online,
                                                selected,
                                                unread,
                                                dm_tex,
                                                true,
                                            );
                                            if closed {
                                                let now = chrono::Utc::now().timestamp_millis();
                                                if let Some(d) = state
                                                    .direct_messages
                                                    .iter_mut()
                                                    .find(|d| d.channel_id == dm.channel_id)
                                                {
                                                    d.closed_at = Some(now);
                                                }
                                                if state.selected_channel == Some(dm.channel_id) {
                                                    state.selected_channel = None;
                                                    state.messages.clear();
                                                    state.messages_loading = false;
                                                }
                                                let _ = cmd_tx.send(UiCommand::RpcMutate {
                                                    key: "dm.close".to_string(),
                                                    path: "dms.close".to_string(),
                                                    input: Some(serde_json::json!({
                                                        "channelId": dm.channel_id
                                                    })),
                                                    ok: String::new(),
                                                });
                                            } else if resp.clicked() && !selected {
                                                state.voice_view = None;
                                                state.switch_draft_to(dm.channel_id);
                                                state.select_channel(dm.channel_id);
                                                state.editing = None;
                                                state.emoji_picker_for = None;
                                                state.reply_target = None;
                                                state.thread_open = None;
                                                state.thread_parent = None;
                                                state.thread_input.clear();
                                                state.thread_loading = false;
                                                state.scroll_to_message = None;
                                                state.confirm_delete_message = None;
                                                state.confirm_move_call = None;
                                                state.pinned_messages = None;
                                                state.input_focus = true;
                                                state.error = None;
                                                let _ = cmd_tx.send(UiCommand::SelectChannel {
                                                    channel_id: dm.channel_id,
                                                });
                                            }
                                        }
                                        ui.add_space(10.0);
                                    }
                                    SidebarMode::Threads => {
                                        ui.add_space(8.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(tr!("TRÅDE", "THREADS"))
                                                    .color(MUTED)
                                                    .size(11.0)
                                                    .strong(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("↻")
                                                                    .color(MUTED)
                                                                    .size(14.0),
                                                            )
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE),
                                                        )
                                                        .on_hover_text(tr!("Opdatér tråde", "Refresh threads"))
                                                        .clicked()
                                                    {
                                                        state.threads_loaded = false;
                                                        state.threads_loading = false;
                                                    }
                                                },
                                            );
                                        });
                                        if state.threads_loading {
                                            ui.add_space(10.0);
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.label(
                                                    egui::RichText::new(tr!("Henter tråde...", "Loading threads..."))
                                                        .color(MUTED)
                                                        .size(12.0),
                                                );
                                            });
                                        } else if state.followed_threads.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    tr!("Tråde, du følger, vises her", "Threads you follow appear here"),
                                                )
                                                .color(MUTED)
                                                .size(12.0),
                                            );
                                        } else {
                                            let threads = state.followed_threads.clone();
                                            let mut open_parent_id: Option<i64> = None;
                                            for thread in &threads {
                                                let selected = state.thread_open
                                                    == Some(thread.parent_message_id);
                                                let resp = thread_row(
                                                    ui,
                                                    state,
                                                    thread,
                                                    selected,
                                                    &mut images,
                                                    &cmd_tx,
                                                );
                                                if resp.clicked() {
                                                    open_parent_id =
                                                        Some(thread.parent_message_id);
                                                }
                                            }
                                            if let Some(parent_id) = open_parent_id {
                                                open_thread_by_id(state, &cmd_tx, parent_id);
                                            }
                                        }
                                        if let Some(cursor) =
                                            state.threads_next_cursor.clone()
                                        {
                                            if !state.threads_loading {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new(tr!("Hent flere", "Load more"))
                                                                .color(TEXT_SOFT)
                                                                .size(12.0),
                                                        )
                                                        .fill(CARD_DARK)
                                                        .min_size(egui::vec2(
                                                            ui.available_width(),
                                                            28.0,
                                                        )),
                                                    )
                                                    .clicked()
                                                {
                                                    state.threads_loading = true;
                                                    let _ = cmd_tx.send(
                                                        UiCommand::RpcQuery {
                                                            key: "threads.followed.more"
                                                                .to_string(),
                                                            path: "threads.getFollowed"
                                                                .to_string(),
                                                            input: Some(
                                                                serde_json::json!({
                                                                    "cursor": cursor
                                                                }),
                                                            ),
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                        ui.add_space(10.0);
                                    }
                                }
                            });
                        });
                    });
            });

        // Thread sidebar (rightmost) when a thread is open.
        self.ui_thread_panel(ui, &mut images);

        // Member list on the right, grouped like Discord.
        let show_members = self.state.as_ref().map_or(false, |s| s.show_members);
        if show_members {
        egui::Panel::right("member_panel")
            .resizable(false)
            .exact_size(220.0)
            .frame(egui::Frame::NONE.fill(SIDEBAR))
            .show(ui, |ui| {
                let Some(state) = self.state.as_mut() else {
                    return;
                };
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(10.0);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                let users = state.sorted_users();
                                let online: Vec<&User> =
                                    users.iter().filter(|u| u.is_online()).collect();
                                let offline: Vec<&User> =
                                    users.iter().filter(|u| !u.is_online()).collect();
                                let sections: [(&str, Vec<&User>); 2] =
                                    [("ONLINE", online), ("OFFLINE", offline)];
                                for (title, list) in sections {
                                    if list.is_empty() {
                                        continue;
                                    }
                                    ui.add_space(12.0);
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{title} — {}",
                                            list.len()
                                        ))
                                        .color(MUTED)
                                        .size(11.0)
                                        .strong(),
                                    );
                                    ui.add_space(2.0);
                                    for user in list {
                                        let (rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), 38.0),
                                            egui::Sense::click(),
                                        );
                                        let painter = ui.painter();
                                        if resp.hovered() {
                                            painter.rect_filled(rect, 4.0, HOVER);
                                        }
                                        let color =
                                            user_color(user.id, user.profile_color.as_deref());
                                        let center =
                                            egui::pos2(rect.left() + 24.0, rect.center().y);
                                        let tex = images::user_avatar_url(&state.base_url, user)
                                            .and_then(|url| {
                                                images.texture(ui.ctx(), &cmd_tx, &url)
                                            });
                                        images::paint_avatar(
                                            painter,
                                            center,
                                            14.0,
                                            &user.name,
                                            color,
                                            user.is_online(),
                                            true,
                                            tex,
                                            SIDEBAR,
                                        );
                                        let suffix = if user.id == state.own_user_id {
                                            tr!(" (dig)", " (you)")
                                        } else {
                                            ""
                                        };
                                        painter.text(
                                            egui::pos2(rect.left() + 46.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            truncate_chars(
                                                &format!("{}{}", user.name, suffix),
                                                22,
                                            ),
                                            egui::FontId::proportional(14.0),
                                            if user.is_online() { color } else { MUTED },
                                        );
                                        let resp = resp.on_hover_text(tr!("Vis profil", "View profile"));
                                        if resp.hovered() {
                                            ui.ctx().set_cursor_icon(
                                                egui::CursorIcon::PointingHand,
                                            );
                                        }
                                        if resp.clicked() {
                                            let pos = egui::pos2(rect.left() - 8.0, rect.top());
                                            open_user_popover(
                                                state,
                                                user.id,
                                                pos,
                                                egui::Align2::RIGHT_TOP,
                                            );
                                        }
                                    }
                                }
                                ui.add_space(10.0);
                            });
                        });
                    });
            });
        }

        // Chat / voice area.
        let mut open_search = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ui, |ui| {
                let Some(state) = self.state.as_mut() else {
                    return;
                };

                if let Some(vc) = state.voice_view {
                    if state.channels.iter().any(|c| c.id == vc) {
                        let channel_name = state
                            .channels
                            .iter()
                            .find(|c| c.id == vc)
                            .map(|c| c.name.clone())
                            .unwrap_or_default();
                        egui::Panel::top("chat_header")
                            .resizable(false)
                            .exact_size(48.0)
                            .frame(
                                egui::Frame::NONE
                                    .fill(WEB_CARD)
                                    .inner_margin(egui::Margin::symmetric(16, 3)),
                            )
                            .show(ui, |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (icon_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(18.0, 18.0),
                                        egui::Sense::hover(),
                                    );
                                    paint_call_icon(
                                        ui.painter(),
                                        icon_rect.center(),
                                        17.0,
                                        CallIcon::Speaker,
                                        WEB_TEXT,
                                    );
                                    ui.label(
                                        egui::RichText::new(&channel_name)
                                            .strong()
                                            .size(15.5)
                                            .color(WEB_TEXT),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            // Members sidebar toggle.
                                            let members_resp = voice_header_button(
                                                ui,
                                                CallIcon::PanelRight,
                                                state.show_members,
                                                if state.show_members {
                                                    tr!("Skjul medlemslisten", "Hide member list")
                                                } else {
                                                    tr!("Vis medlemslisten", "Show member list")
                                                },
                                            );
                                            if members_resp.clicked() {
                                                state.show_members = !state.show_members;
                                            }
                                            plugin_topbar_buttons(ui, state, &cmd_tx);
                                            // Transport statistics.
                                            let stats_resp = voice_header_button(
                                                ui,
                                                CallIcon::Activity,
                                                state.voice_stats_open,
                                                if state.voice_stats_open {
                                                    tr!("Skjul transport-statistik", "Hide transport statistics")
                                                } else {
                                                    tr!("Vis transport-statistik", "Show transport statistics")
                                                },
                                            );
                                            if stats_resp.clicked() {
                                                state.voice_stats_open =
                                                    !state.voice_stats_open;
                                            }
                                            // Search.
                                            let search_resp = voice_header_button(
                                                ui,
                                                CallIcon::Search,
                                                false,
                                                tr!("Søg i beskeder og filer (Ctrl+K)", "Search messages and files (Ctrl+K)"),
                                            );
                                            if search_resp.clicked() {
                                                open_search = true;
                                            }
                                            // Pinned messages for this channel.
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("📌").size(15.0),
                                                    )
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke(egui::Stroke::NONE),
                                                )
                                                .on_hover_text(tr!(
                                                    "Vis pinnede beskeder",
                                                    "Show pinned messages"
                                                ))
                                                .clicked()
                                            {
                                                let _ = cmd_tx.send(UiCommand::GetPinned {
                                                    channel_id: vc,
                                                });
                                            }
                                            // Open voice chat for this channel.
                                            let chat_resp = voice_header_button(
                                                ui,
                                                CallIcon::MessageSquare,
                                                false,
                                                tr!("Åbn stemme-chat", "Open voice chat"),
                                            );
                                            let voice_unread =
                                                state.unread.get(&vc).copied().unwrap_or(0);
                                            if voice_unread > 0 {
                                                let center = egui::pos2(
                                                    chat_resp.rect.right() - 7.0,
                                                    chat_resp.rect.top() + 7.0,
                                                );
                                                ui.painter().circle_filled(center, 7.5, RED);
                                                let label = if voice_unread > 9 {
                                                    "9+".to_string()
                                                } else {
                                                    voice_unread.to_string()
                                                };
                                                ui.painter().text(
                                                    center,
                                                    egui::Align2::CENTER_CENTER,
                                                    label,
                                                    egui::FontId::proportional(9.0),
                                                    WHITE,
                                                );
                                            }
                                            if chat_resp.clicked() {
                                                state.voice_view = None;
                                                state.switch_draft_to(vc);
                                                state.select_channel(vc);
                                                state.editing = None;
                                                state.emoji_picker_for = None;
                                                state.reply_target = None;
                                                state.thread_open = None;
                                                state.thread_input.clear();
                                                state.thread_loading = false;
                                                state.scroll_to_message = None;
                                                state.confirm_delete_message = None;
                                                state.confirm_move_call = None;
                                                state.pinned_messages = None;
                                                state.input_focus = true;
                                                state.error = None;
                                                state.voice_options_open = false;
                                                state.audio_controls_open = false;
                                                let _ = cmd_tx.send(UiCommand::SelectChannel {
                                                    channel_id: vc,
                                                });
                                            }
                                            // Per-user volume controls.
                                            let volume_resp = voice_header_button(
                                                ui,
                                                CallIcon::Speaker,
                                                state.audio_controls_open,
                                                tr!("Lydstyrke pr. deltager", "Volume per participant"),
                                            );
                                            if volume_resp.clicked() {
                                                state.audio_controls_open =
                                                    !state.audio_controls_open;
                                                state.audio_controls_anchor =
                                                    Some(volume_resp.rect);
                                                state.voice_options_open = false;
                                            }
                                            // Voice options.
                                            let options_resp = voice_header_button(
                                                ui,
                                                CallIcon::Gear,
                                                state.voice_options_open,
                                                tr!("Stemmeindstillinger", "Voice settings"),
                                            );
                                            if options_resp.clicked() {
                                                state.voice_options_open =
                                                    !state.voice_options_open;
                                                state.voice_options_anchor =
                                                    Some(options_resp.rect);
                                                state.audio_controls_open = false;
                                            }
                                        },
                                    );
                                });
                            });
                        let (line, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().rect_filled(line, 0.0, WEB_LINE);
                        render_voice_view(ui, state, vc, &cmd_tx, &mut images);
                        return;
                    }
                    state.voice_view = None;
                }

                let Some(selected_id) = state.selected_channel else {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new(tr!("Vælg en kanal eller samtale til venstre", "Choose a channel or conversation on the left"))
                                .color(MUTED),
                        );
                    });
                    return;
                };

                // Attachments belong to the channel they were picked in. Stash
                // them on switch so they are not lost by accident.
                if state.pending_files_channel != Some(selected_id) {
                    if let Some(old) = state.pending_files_channel.take() {
                        if state.pending_files.is_empty() {
                            state.pending_files_cache.remove(&old);
                        } else {
                            state
                                .pending_files_cache
                                .insert(old, std::mem::take(&mut state.pending_files));
                        }
                    }
                    state.pending_files = state
                        .pending_files_cache
                        .remove(&selected_id)
                        .unwrap_or_default();
                    state.pending_files_channel = Some(selected_id);
                }

                let title = channel_title(state, selected_id);
                let is_dm = state.dm_for_channel(selected_id).is_some();
                let is_voice_channel = state
                    .channels
                    .iter()
                    .any(|c| c.id == selected_id && c.is_voice());
                let topic = state
                    .channels
                    .iter()
                    .find(|c| c.id == selected_id)
                    .and_then(|c| c.topic.clone())
                    .filter(|t| !t.is_empty());
                let display_name = title
                    .trim_start_matches("# ")
                    .trim_start_matches("@ ")
                    .to_string();

                egui::Panel::top("chat_header")
                    .resizable(false)
                    .exact_size(48.0)
                    .frame(
                        egui::Frame::NONE
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(16, 0)),
                    )
                    .show(ui, |ui| {
                        let wide_header = ui.ctx().content_rect().width() >= 1160.0;
                        ui.horizontal_centered(|ui| {
                            if is_voice_channel {
                                let (icon_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(20.0, 20.0),
                                    egui::Sense::hover(),
                                );
                                paint_call_icon(
                                    ui.painter(),
                                    icon_rect.center(),
                                    18.0,
                                    CallIcon::Speaker,
                                    WEB_MUTED,
                                );
                            } else {
                                ui.label(
                                    egui::RichText::new(if is_dm { "@" } else { "#" })
                                        .size(20.0)
                                        .color(MUTED),
                                );
                            }
                            ui.label(
                                egui::RichText::new(truncate_chars(&display_name, 28))
                                    .strong()
                                    .size(15.5)
                                    .color(TEXT),
                            );
                            if let Some(topic) = topic {
                                if wide_header {
                                    ui.label(egui::RichText::new("|").color(BORDER).size(16.0));
                                    ui.label(
                                        egui::RichText::new(truncate_chars(&topic, 48))
                                            .color(MUTED)
                                            .size(12.5),
                                    );
                                }
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if voice_header_button(
                                        ui,
                                        CallIcon::PanelRight,
                                        state.show_members,
                                        if state.show_members {
                                            tr!("Skjul medlemslisten", "Hide member list")
                                        } else {
                                            tr!("Vis medlemslisten", "Show member list")
                                        },
                                    )
                                    .clicked()
                                    {
                                        state.show_members = !state.show_members;
                                    }
                                    plugin_topbar_buttons(ui, state, &cmd_tx);
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("📌").size(15.0),
                                            )
                                            .fill(egui::Color32::TRANSPARENT)
                                            .stroke(egui::Stroke::NONE),
                                        )
                                        .on_hover_text(tr!("Vis pinnede beskeder", "Show pinned messages"))
                                        .clicked()
                                    {
                                        let _ = cmd_tx.send(UiCommand::GetPinned {
                                            channel_id: selected_id,
                                        });
                                    }
                                    let (search_label, search_w) = if wide_header {
                                        (tr!("🔍  Søg   Ctrl+K", "🔍  Search   Ctrl+K"), 182.0)
                                    } else {
                                        (tr!("🔍  Søg", "🔍  Search"), 104.0)
                                    };
                                    if ui
                                        .add_sized(
                                            [search_w, 28.0],
                                            egui::Button::new(
                                                egui::RichText::new(search_label)
                                                    .size(12.0)
                                                    .color(MUTED),
                                            )
                                            .fill(CARD_DARK)
                                            .stroke(egui::Stroke::new(1.0, BORDER)),
                                        )
                                        .on_hover_text(tr!("Søg i beskeder og filer (Ctrl+K)", "Search messages and files (Ctrl+K)"))
                                        .clicked()
                                    {
                                        open_search = true;
                                    }
                                    if is_voice_channel
                                        && state.local_voice_channel == Some(selected_id)
                                    {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(tr!("Tilbage til opkaldet", "Back to the call"))
                                                        .size(12.0)
                                                        .color(WEB_TEXT),
                                                )
                                                .fill(WEB_CARD)
                                                .stroke(egui::Stroke::new(1.0, WEB_BORDER)),
                                            )
                                            .on_hover_text(tr!("Vis opkaldet igen", "Show the call again"))
                                            .clicked()
                                        {
                                            state.voice_view = Some(selected_id);
                                        }
                                    }
                                },
                            );
                        });
                    });
                let (line, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 1.0),
                    egui::Sense::hover(),
                );
                ui.painter()
                    .rect_filled(line, 0.0, egui::Color32::from_rgb(30, 31, 34));

                if let Some(message_id) = state.confirm_delete_message {
                    let mut confirmed = false;
                    let mut cancelled = false;
                    egui::Window::new(tr!("Slet besked", "Delete message"))
                        .collapsible(false)
                        .resizable(false)
                        .pivot(egui::Align2::CENTER_CENTER)
                        .default_pos(ui.ctx().content_rect().center())
                        .show(ui.ctx(), |ui| {
                            ui.label(tr!("Er du sikker på, at du vil slette denne besked?", "Are you sure you want to delete this message?"));
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(tr!("Ja, slet", "Yes, delete")).color(WHITE),
                                        )
                                        .fill(RED),
                                    )
                                    .clicked()
                                {
                                    confirmed = true;
                                }
                                if ui.button(tr!("Annuller", "Cancel")).clicked() {
                                    cancelled = true;
                                }
                            });
                        });
                    if confirmed {
                        state.confirm_delete_message = None;
                        let _ = cmd_tx.send(UiCommand::DeleteMessage { message_id });
                    } else if cancelled {
                        state.confirm_delete_message = None;
                    }
                }

                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 0,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        if let Some(err) = state.error.clone() {
                            ui.add_space(8.0);
                            egui::Frame::NONE
                                .fill(RED_BG)
                                .corner_radius(6.0)
                                .inner_margin(8.0)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.colored_label(
                                        egui::Color32::from_rgb(248, 160, 160),
                                        err,
                                    );
                                });
                        }

                        // Message input bar at the bottom.
                        let hint = if is_dm {
                            tr_fmt!("Send en besked til @{display_name}", "Send a message to @{display_name}")
                        } else if is_voice_channel {
                            tr_fmt!("Send en besked til {display_name}", "Send a message to {display_name}")
                        } else {
                            tr_fmt!("Send en besked til #{display_name}", "Send a message to #{display_name}")
                        };
                        egui::Panel::bottom("chat_input")
                            .resizable(false)
                            .frame(
                                egui::Frame::NONE
                                    .inner_margin(egui::Margin::symmetric(0, 14)),
                            )
                            .show(ui, |ui| {
                                egui::Frame::NONE
                                    .fill(CARD)
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        let sending = state.sending_message == Some(selected_id);
                                        let reply_target = state.reply_target;
                                        if let Some(target) = reply_target {
                                            let target_name = state
                                                .messages
                                                .iter()
                                                .find(|m| m.id == target)
                                                .and_then(|m| m.user_id)
                                                .map(|id| state.user_name(id))
                                                .unwrap_or_else(|| "besked".to_string());
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new(tr_fmt!(
                                                        "↪ Svar til {target_name}", "↪ Reply to {target_name}"
                                                    ))
                                                    .color(MUTED)
                                                    .size(11.5),
                                                );
                                                if ui.small_button(tr!("Annuller", "Cancel")).clicked() {
                                                    state.reply_target = None;
                                                }
                                            });
                                        }
                                        if !state.pending_files.is_empty() {
                                            let mut remove_index: Option<usize> = None;
                                            ui.horizontal_wrapped(|ui| {
                                                for (index, path) in state.pending_files.iter().enumerate() {
                                                    let name = std::path::Path::new(path)
                                                        .file_name()
                                                        .and_then(|n| n.to_str())
                                                        .unwrap_or(path.as_str());
                                                    egui::Frame::NONE
                                                        .fill(BG)
                                                        .corner_radius(5.0)
                                                        .inner_margin(egui::Margin::symmetric(6, 3))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.label(
                                                                    egui::RichText::new(format!("📎 {}", truncate_chars(name, 28)))
                                                                        .color(TEXT_SOFT)
                                                                        .size(11.5),
                                                                );
                                                                if ui
                                                                    .small_button("✕")
                                                                    .on_hover_text(tr!("Fjern filen", "Remove the file"))
                                                                    .clicked()
                                                                {
                                                                    remove_index = Some(index);
                                                                }
                                                            });
                                                        });
                                                }
                                            });
                                            if let Some(index) = remove_index {
                                                state.pending_files.remove(index);
                                            }
                                            ui.add_space(4.0);
                                        }
                                        ui.horizontal(|ui| {
                                            let width = (ui.available_width() - 138.0).max(60.0);
                                            // Center the text line in the 28 px high row. A bare
                                            // TextEdit is only about 18 px high and would sit at
                                            // the top of the bar, above the icons and Send button.
                                            let resp = ui
                                                .allocate_ui_with_layout(
                                                    egui::vec2(width, 28.0),
                                                    egui::Layout::left_to_right(egui::Align::Center),
                                                    |ui| {
                                                        ui.add_enabled(
                                                            !sending,
                                                            egui::TextEdit::singleline(&mut state.input)
                                                                .frame(egui::Frame::NONE)
                                                                .hint_text(hint)
                                                                .desired_width(width)
                                                                .text_color(TEXT),
                                                        )
                                                    },
                                                )
                                                .inner;
                                            if state.input_focus {
                                                resp.request_focus();
                                                state.input_focus = false;
                                            }
                                            let enter = resp.lost_focus()
                                                && ui.input(|i| {
                                                    i.key_pressed(egui::Key::Enter)
                                                });
                                            let (emoji_rect, emoji_resp) =
                                                ui.allocate_exact_size(
                                                    egui::vec2(30.0, 28.0),
                                                    egui::Sense::click(),
                                                );
                                            state.composer_emoji_anchor =
                                                Some(emoji_resp.rect);
                                            if emoji_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    emoji_rect,
                                                    5.0,
                                                    HOVER,
                                                );
                                            }
                                            crate::icons::paint_line_icon(
                                                ui.painter(),
                                                emoji_rect.center(),
                                                17.0,
                                                crate::icons::LineIcon::Smiley,
                                                if emoji_resp.hovered() {
                                                    WHITE
                                                } else {
                                                    MUTED
                                                },
                                            );
                                            if !sending
                                                && emoji_resp
                                                    .on_hover_text(tr!("Vælg emoji", "Choose emoji"))
                                                    .clicked()
                                            {
                                                let opening = !state.composer_emoji_open;
                                                state.composer_emoji_open = opening;
                                                if opening {
                                                    state.emoji_ignore_outside_click = true;
                                                }
                                                state.emoji_search.clear();
                                                if state.emoji_category == 0
                                                    && state.recent_emojis.is_empty()
                                                {
                                                    state.emoji_category = 1;
                                                }
                                            }
                                            let (attach_rect, attach_resp) = ui.allocate_exact_size(
                                                egui::vec2(30.0, 28.0),
                                                egui::Sense::click(),
                                            );
                                            if attach_resp.hovered() {
                                                ui.painter().rect_filled(attach_rect, 5.0, HOVER);
                                            }
                                            crate::icons::paint_line_icon(
                                                ui.painter(),
                                                attach_rect.center(),
                                                17.0,
                                                crate::icons::LineIcon::Paperclip,
                                                if attach_resp.hovered() { WHITE } else { MUTED },
                                            );
                                            if !sending
                                                && attach_resp
                                                    .on_hover_text(tr!("Vedhæft filer", "Attach files"))
                                                    .clicked()
                                            {
                                                match crate::file_dialog::pick_files(tr!(
                                                    "Vælg filer",
                                                    "Choose files"
                                                )) {
                                                    Ok(paths) => {
                                                        for path in paths {
                                                            let path = path.to_string_lossy().to_string();
                                                            if !state.pending_files.contains(&path) {
                                                                state.pending_files.push(path);
                                                            }
                                                        }
                                                    }
                                                    Err(e) => {
                                                        state.error = Some(tr_fmt!(
                                                            "kunne ikke åbne filvælgeren: {e}",
                                                            "could not open the file picker: {e}"
                                                        ));
                                                    }
                                                }
                                                state.input_focus = true;
                                            }
                                            let ready = (!state.input.trim().is_empty()
                                                || !state.pending_files.is_empty())
                                                && !sending;
                                            let clicked = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new(if sending {
                                                            tr!("Sender...", "Sending...")
                                                        } else {
                                                            "Send"
                                                        })
                                                        .color(WHITE)
                                                        .strong(),
                                                    )
                                                    .fill(if ready { BLURPLE } else { SEL_BG }),
                                                )
                                                .clicked();

                                            if (enter || clicked) && ready {
                                                // Keep the text and files until the worker
                                                // reports that the message was sent.
                                                let mut content = state.input.clone();
                                                if state.prefs.convert_ascii_emoji {
                                                    content = convert_ascii_emoji(&content);
                                                }
                                                state.error = None;
                                                state.sending_message = Some(selected_id);
                                                let _ = cmd_tx.send(UiCommand::SendMessage {
                                                    channel_id: selected_id,
                                                    content,
                                                    reply_to: state.reply_target,
                                                    parent_message_id: None,
                                                    files: state.pending_files.clone(),
                                                });
                                                resp.request_focus();
                                            }
                                        });
                                    });
                            });

                        let messages = state.messages.clone();
                        let users_by_id: HashMap<i64, User> =
                            state.users.iter().map(|u| (u.id, u.clone())).collect();
                        let ctx_clone = ui.ctx().clone();

                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.add_space(8.0);
                                if state.messages_loading {
                                    ui.label(
                                        egui::RichText::new(tr!("Henter beskeder...", "Loading messages..."))
                                            .color(MUTED),
                                    );
                                } else if messages.is_empty() {
                                    ui.label(
                                        egui::RichText::new(
                                            tr!("Ingen beskeder endnu. Skriv den første besked herunder.", "No messages yet. Write the first message below."),
                                        )
                                        .color(MUTED),
                                    );
                                }
                                for message in &messages {
                                    render_message(
                                        ui,
                                        message,
                                        &users_by_id,
                                        state,
                                        &ctx_clone,
                                        &cmd_tx,
                                        &mut images,
                                    );
                                }
                            });
                    });
            });

        if open_search {
            self.search_open = true;
            self.search_focus = true;
            self.search_error = None;
        }

        // Share picker dialog.
        let share_prefs = if let Some(state) = self.state.as_mut() {
            render_share_picker(ctx, state, &cmd_tx)
        } else {
            None
        };
        if let Some(prefs) = share_prefs {
            self.config.prefs = prefs;
            crate::lang::set(&self.config.prefs.language);
            config::save(&self.config);
        }

        // Pinned messages window.
        if let Some(state) = self.state.as_mut() {
            if let Some(pinned) = state.pinned_messages.clone() {
                let mut keep_open = true;
                let mut close_clicked = false;
                let mut unpin: Option<i64> = None;
                let mut goto_message: Option<i64> = None;
                let pinned_channel = state
                    .pinned_channel_id
                    .or(state.voice_view)
                    .or(state.selected_channel);
                egui::Window::new(tr_fmt!("Pinnede beskeder ({})", "Pinned messages ({})", pinned.len()))
                    .title_bar(false)
                    .default_width(420.0)
                    .collapsible(false)
                    .pivot(egui::Align2::CENTER_CENTER)
                    .default_pos(ctx.content_rect().center())
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(tr_fmt!(
                                    "Pinnede beskeder ({})", "Pinned messages ({})",
                                    pinned.len()
                                ))
                                .strong()
                                .color(TEXT)
                                .size(15.0),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if close_x_button(ui) {
                                        keep_open = false;
                                    }
                                },
                            );
                        });
                        ui.separator();
                        if pinned.is_empty() {
                            ui.weak(tr!("Ingen pinnede beskeder i denne kanal.", "No pinned messages in this channel."));
                        }
                        let can_pin = has_permission(&state.permissions, "PIN_MESSAGES");
                        for m in &pinned {
                            let author = state.user_name(m.user_id.unwrap_or(0));
                            let text = m.plain_text();
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(author);
                                ui.label(":");
                                if text.is_empty() && !m.files.is_empty() {
                                    ui.label(egui::RichText::new(tr!("(vedhæftet fil)", "(attachment)")).italics());
                                } else {
                                    ui.label(text);
                                }
                            });
                            ui.horizontal(|ui| {
                                if ui
                                    .small_button(tr!("Gå til besked", "Go to message"))
                                    .clicked()
                                {
                                    goto_message = Some(m.id);
                                }
                                if can_pin
                                    && ui.small_button(tr!("Fjern pin", "Unpin")).clicked()
                                {
                                    unpin = Some(m.id);
                                }
                            });
                            ui.separator();
                        }
                        if ui.button(tr!("Luk", "Close")).clicked() {
                            close_clicked = true;
                        }
                    });
                if let Some(message_id) = unpin {
                    let _ = cmd_tx.send(UiCommand::TogglePin { message_id });
                }
                if let Some(message_id) = goto_message {
                    if let Some(channel_id) = pinned_channel {
                        state.voice_view = None;
                        state.confirm_move_call = None;
                        state.thread_open = None;
                        state.thread_parent = None;
                        state.thread_parent_loading = false;
                        state.thread_loading = false;
                        state.thread_input.clear();
                        state.reply_target = None;
                        state.editing = None;
                        state.emoji_picker_for = None;
                        state.input_focus = true;
                        if state.selected_channel != Some(channel_id) {
                            state.switch_draft_to(channel_id);
                            state.select_channel(channel_id);
                            let _ = cmd_tx.send(UiCommand::SelectChannel { channel_id });
                        }
                        state.scroll_to_message = Some(message_id);
                        state.pinned_messages = None;
                    }
                }
                if !keep_open || close_clicked {
                    state.pinned_messages = None;
                }
            }
        }

        // Add category dialog.
        if self.add_category_open {
            let mut keep_open = true;
            egui::Window::new(tr!("Tilføj kategori", "Add category"))
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .pivot(egui::Align2::CENTER_CENTER)
                .default_pos(ctx.content_rect().center())
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(tr!("Tilføj kategori", "Add category"))
                                .strong()
                                .color(TEXT)
                                .size(15.0),
                        );
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if close_x_button(ui) {
                                    keep_open = false;
                                }
                            },
                        );
                    });
                    ui.separator();
                    ui.label(tr!("Navn på kategori", "Category name"));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.add_category_name)
                            .desired_width(240.0)
                            .char_limit(32),
                    );
                    let enter =
                        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(8.0);
                    let clicked = ui
                        .add_enabled(
                            !self.add_category_name.trim().is_empty(),
                            egui::Button::new(tr!("Opret", "Create")),
                        )
                        .clicked();
                    if clicked || enter {
                        let name = self.add_category_name.trim().to_string();
                        if !name.is_empty() {
                            self.add_category_name.clear();
                            self.add_category_open = false;
                            if let Some(state) = self.state.as_mut() {
                                state.error = None;
                            }
                            let _ = cmd_tx.send(UiCommand::AddCategory { name });
                        }
                    }
                });
            if !keep_open {
                self.add_category_open = false;
            }
        }

        if let Some(state) = self.state.as_ref() {
            self.admin.ui(
                ctx,
                &state.client,
                &state.permissions,
                &state.base_url,
                &cmd_tx,
                &mut images,
            );
        }
        let mut saved_prefs: Option<Prefs> = None;
        if let Some(state) = self.state.as_ref() {
            saved_prefs = self.user_settings.ui(ctx, &state.client, &cmd_tx, &state.base_url, &mut images);
        }
        if open_user_settings {
            if let Some(state) = self.state.as_ref() {
                let prefs = self.config.prefs.clone();
                self.user_settings.open(&state.client, &prefs);
            }
        }
        if let Some(prefs) = saved_prefs {
            self.config.prefs = prefs.clone();
            crate::lang::set(&prefs.language);
            ctx.request_repaint();
            config::save(&self.config);
            // Apply microphone filter and adaptive bitrate changes to an active voice call at once.
            let _ = self.cmd_tx.send(UiCommand::SetMicFilters(mic_filters_from_prefs(&prefs)));
            let _ = self
                .cmd_tx
                .send(UiCommand::SetAdaptiveBitrate(prefs.adaptive_bitrate));
            if let Some(state) = self.state.as_mut() {
                state.screen_quality = screen_quality_from_prefs(&prefs);
                state.media.hardware_acceleration = prefs.hardware_acceleration;
                state.media.gpu_name = prefs.gpu_name.clone();
                state.prefs = prefs;
            }
        }
        if let Some(state) = self.state.as_ref() {
            if self.config.prefs != state.prefs {
                let prefs = state.prefs.clone();
                self.config.prefs = prefs.clone();
                crate::lang::set(&prefs.language);
                ctx.request_repaint();
                config::save(&self.config);
                let _ = self.cmd_tx.send(UiCommand::SetMicFilters(mic_filters_from_prefs(&prefs)));
                let _ = self
                    .cmd_tx
                    .send(UiCommand::SetAdaptiveBitrate(prefs.adaptive_bitrate));
                if let Some(state) = self.state.as_mut() {
                    state.screen_quality = screen_quality_from_prefs(&prefs);
                    state.media.hardware_acceleration = prefs.hardware_acceleration;
                    state.media.gpu_name = prefs.gpu_name.clone();
                }
            }
        }
        if let Some(state) = self.state.as_mut() {
            if state.composer_emoji_open
                && state
                    .selected_channel
                    .is_some_and(|c| state.sending_message == Some(c))
            {
                state.composer_emoji_open = false;
            }
            if state.composer_emoji_open {
                let screen = ctx.content_rect();
                let pos = state
                    .composer_emoji_anchor
                    .map(|r| egui::pos2(r.right(), r.top() - 8.0))
                    .unwrap_or_else(|| {
                        egui::pos2(screen.right() - 252.0, screen.bottom() - 84.0)
                    });
                let (picked, close_req) = emoji_picker_ui(
                    ctx,
                    state,
                    &cmd_tx,
                    &mut images,
                    "composer_emoji_picker",
                    pos,
                    egui::Align2::RIGHT_BOTTOM,
                );
                if let Some(code) = picked {
                    if let Some(glyph) = crate::emojis::glyph_for_shortcode(&code) {
                        state.input.push_str(glyph);
                    } else {
                        state.input.push_str(&format!(":{code}:"));
                    }
                    state.composer_emoji_open = false;
                    state.input_focus = true;
                } else if close_req {
                    state.composer_emoji_open = false;
                }
            }
            if state.voice_reaction_full_open {
                let screen = ctx.content_rect();
                let pos = state
                    .voice_reaction_anchor
                    .map(|r| egui::pos2(r.center().x, r.top() - 8.0))
                    .unwrap_or_else(|| {
                        egui::pos2(screen.center().x, screen.bottom() - 84.0)
                    });
                let (picked, close_req) = emoji_picker_ui(
                    ctx,
                    state,
                    &cmd_tx,
                    &mut images,
                    "voice_reaction_emoji_picker",
                    pos,
                    egui::Align2::CENTER_BOTTOM,
                );
                if let Some(code) = picked {
                    state.voice_reaction_full_open = false;
                    let _ = cmd_tx.send(UiCommand::SendVoiceReaction { emoji: code });
                } else if close_req {
                    state.voice_reaction_full_open = false;
                }
            }
        }
        let mut moderate_user: Option<i64> = None;
        if let Some(state) = self.state.as_mut() {
            moderate_user = user_popover_ui(ctx, state, &cmd_tx, &mut images);
        }
        if let Some(user_id) = moderate_user {
            self.user_settings.close();
            self.admin.open_user(user_id);
        }
        self.images = images;
        self.ui_search_dialog(ctx);
        if let Some(state) = self.state.as_mut() {
            voice_stats_window(ctx, state);
        }
        if let Some(state) = self.state.as_mut() {
            move_call_confirm_window(ctx, state, &cmd_tx);
        }
        if let Some(state) = self.state.as_mut() {
            if let Some(viewer) = state.image_viewer.take() {
                if !state.media.render_image_viewer(ctx, &viewer) {
                    state.image_viewer = Some(viewer);
                }
            }
        }
    }
}

fn open_user_popover(
    state: &mut SessionState,
    user_id: i64,
    pos: egui::Pos2,
    pivot: egui::Align2,
) {
    let same = state
        .user_popover
        .as_ref()
        .is_some_and(|p| p.user_id == user_id);
    state.user_popover = if same {
        None
    } else {
        Some(UserPopoverState {
            user_id,
            pos,
            pivot,
            ignore_outside_click: true,
        })
    };
}

fn user_popover_ui(
    ctx: &egui::Context,
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
) -> Option<i64> {
    let Some(pop) = state.user_popover.as_ref() else {
        return None;
    };
    let user_id = pop.user_id;
    let pos = pop.pos;
    let pivot = pop.pivot;
    let ignore_outside = pop.ignore_outside_click;
    let Some(user) = state.users.iter().find(|u| u.id == user_id).cloned() else {
        state.user_popover = None;
        return None;
    };
    let base_url = state.base_url.clone();
    let own_user_id = state.own_user_id;
    let is_deleted = state.is_deleted_user(user_id) || user.is_deleted();
    let can_moderate = has_permission(&state.permissions, "MANAGE_USERS");
    let dm_enabled = state
        .public_settings
        .get("directMessagesEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let show_dm = dm_enabled && !is_deleted && user_id != own_user_id;
    let roles: Vec<(String, egui::Color32)> = state
        .roles
        .iter()
        .filter_map(|r| {
            let id = r.get("id").and_then(Value::as_i64)?;
            if !user.role_ids.contains(&id) {
                return None;
            }
            let name = r.get("name").and_then(Value::as_str)?.to_string();
            let color = r
                .get("color")
                .and_then(Value::as_str)
                .and_then(parse_hex_color)
                .unwrap_or(MUTED);
            Some((name, color))
        })
        .collect();
    let status_raw = user.status.as_deref().unwrap_or("offline");
    let (status_text, status_color) = match status_raw {
        "online" => ("Online", GREEN),
        "idle" => (tr!("Fraværende", "Away"), egui::Color32::from_rgb(240, 180, 60)),
        _ => ("Offline", MUTED),
    };
    let member_since = Local
        .timestamp_millis_opt(user.created_at)
        .single()
        .map(|t| t.format("%d-%m-%Y").to_string())
        .unwrap_or_else(|| "ukendt".to_string());
    let profile_color = user
        .profile_color
        .as_deref()
        .and_then(parse_hex_color)
        .unwrap_or(egui::Color32::from_rgb(88, 101, 242));
    let mut close = false;
    let mut dm_clicked = false;
    let mut moderate_clicked = false;
    let area = egui::Area::new(egui::Id::new("user_profile_popover"))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(pos)
        .constrain_to(ctx.content_rect())
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.set_width(320.0);
                    let banner_tex = images::user_banner_url(&base_url, &user)
                        .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                    let avatar_tex = images::user_avatar_url(&base_url, &user)
                        .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(320.0, 96.0),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter().clone();
                    let top_round = egui::CornerRadius {
                        nw: 8,
                        ne: 8,
                        sw: 0,
                        se: 0,
                    };
                    if let Some(tex) = banner_tex {
                        painter.image(
                            tex,
                            rect,
                            egui::Rect::from_min_max(
                                egui::pos2(0.0, 0.0),
                                egui::pos2(1.0, 1.0),
                            ),
                            egui::Color32::WHITE,
                        );
                    } else {
                        painter.rect_filled(rect, top_round, profile_color);
                    }
                    let badge = if user.banned {
                        Some((tr!("Bannet", "Banned"), RED))
                    } else if is_deleted {
                        Some((tr!("Slettet", "Deleted"), MUTED))
                    } else {
                        None
                    };
                    if let Some((label, bg)) = badge {
                        let w = 16.0 + label.chars().count() as f32 * 7.0;
                        let r = egui::Rect::from_min_size(
                            egui::pos2(rect.right() - w - 8.0, rect.top() + 8.0),
                            egui::vec2(w, 20.0),
                        );
                        painter.rect_filled(r, 4.0, bg);
                        painter.text(
                            r.center(),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::proportional(11.0),
                            WHITE,
                        );
                    }
                    let avatar_center =
                        egui::pos2(rect.left() + 48.0, rect.bottom());
                    painter.circle_filled(avatar_center, 36.0, SIDEBAR);
                    images::paint_avatar(
                        &painter,
                        avatar_center,
                        32.0,
                        &user.name,
                        profile_color,
                        user.is_online(),
                        false,
                        avatar_tex,
                        SIDEBAR,
                    );
                    ui.add_space(48.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(&user.name)
                                    .strong()
                                    .size(18.0)
                                    .color(TEXT),
                            );
                            ui.horizontal(|ui| {
                                let (dot, _) = ui.allocate_exact_size(
                                    egui::vec2(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(dot.center(), 4.0, status_color);
                                ui.label(
                                    egui::RichText::new(status_text)
                                        .color(MUTED)
                                        .size(12.0),
                                );
                            });
                        });
                    });
                    if !roles.is_empty() {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.vertical(|ui| {
                                ui.set_width(288.0);
                                ui.horizontal_wrapped(|ui| {
                                    for (name, color) in &roles {
                                        let bg = egui::Color32::from_rgba_unmultiplied(
                                            color.r(),
                                            color.g(),
                                            color.b(),
                                            32,
                                        );
                                        egui::Frame::NONE
                                            .fill(bg)
                                            .stroke(egui::Stroke::new(1.0, *color))
                                            .corner_radius(4.0)
                                            .inner_margin(egui::Margin::symmetric(6, 2))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    egui::RichText::new(name)
                                                        .color(*color)
                                                        .size(11.0),
                                                );
                                            });
                                    }
                                });
                            });
                        });
                    }
                    if let Some(bio) = user
                        .bio
                        .as_deref()
                        .map(str::trim)
                        .filter(|b| !b.is_empty())
                    {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.vertical(|ui| {
                                ui.set_width(288.0);
                                ui.label(
                                    egui::RichText::new(bio)
                                        .color(TEXT_SOFT)
                                        .size(13.0),
                                );
                            });
                        });
                    }
                    ui.add_space(10.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(
                            egui::RichText::new(tr_fmt!("Medlem siden {member_since}", "Member since {member_since}"))
                                .color(MUTED)
                                .size(11.0),
                        );
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.add_space(16.0);
                                if can_moderate
                                    && popover_icon_button(
                                        ui,
                                        crate::icons::LineIcon::UserCog,
                                        tr!("Moderér", "Moderate"),
                                    )
                                {
                                    moderate_clicked = true;
                                }
                                if show_dm
                                    && popover_icon_button(
                                        ui,
                                        crate::icons::LineIcon::MessageSquare,
                                        tr!("Send privat besked", "Send direct message"),
                                    )
                                {
                                    dm_clicked = true;
                                }
                            },
                        );
                    });
                    ui.add_space(12.0);
                });
        });
    if area.response.clicked_elsewhere() && !ignore_outside {
        close = true;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if dm_clicked {
        let _ = cmd_tx.send(UiCommand::OpenDm { user_id });
        close = true;
    }
    if moderate_clicked {
        state.user_popover = None;
        return Some(user_id);
    }
    if close {
        state.user_popover = None;
    }
    None
}

fn format_data_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.2} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_bitrate_bps(bps: u64) -> String {
    if bps >= 1_000_000 {
        format!("{:.2} Mbit/s", bps as f64 / 1_000_000.0)
    } else if bps >= 1_000 {
        format!("{:.0} kbit/s", bps as f64 / 1_000.0)
    } else {
        format!("{bps} bit/s")
    }
}

fn format_opt_ms(ms: Option<f32>) -> String {
    match ms {
        Some(v) => format!("{v:.0} ms"),
        None => "–".to_string(),
    }
}

fn format_opt_pct(pct: Option<f32>) -> String {
    match pct {
        Some(v) => format!("{v:.1} %"),
        None => "–".to_string(),
    }
}

/// Translate the engine's Danish transport state labels when English is active.
fn transport_state_label(value: &str) -> String {
    if !crate::lang::is_en() {
        return value.to_string();
    }
    let en = match value {
        "ny" => "new",
        "tjekker" => "checking",
        "forbundet" => "connected",
        "afbrudt" => "disconnected",
        "fejlet" => "failed",
        "lukket" => "closed",
        "ukendt" => "unknown",
        _ => return value.to_string(),
    };
    en.to_string()
}

/// Translate the engine's Danish media stream labels when English is active.
fn stream_label(label: &str) -> String {
    if !crate::lang::is_en() {
        return label.to_string();
    }
    let en = match label {
        "Mikrofon" => "Microphone".to_string(),
        "Skærmdeling" => "Screen share".to_string(),
        "Kamera" => "Camera".to_string(),
        "Skærmlyd" => "Screen audio".to_string(),
        "Modtaget lyd" => "Received audio".to_string(),
        "Modtaget video" => "Received video".to_string(),
        other if other.starts_with("Medie ") => {
            format!("Media {}", &other["Medie ".len()..])
        }
        other if other.starts_with("Modtaget medie ") => {
            format!("Received media {}", &other["Modtaget medie ".len()..])
        }
        _ => return label.to_string(),
    };
    en
}

fn transport_tone(value: &str) -> egui::Color32 {
    match value {
        "forbundet" => GREEN,
        "fejlet" | "lukket" | "afbrudt" => RED,
        _ => TEXT,
    }
}

fn loss_tone(pct: Option<f32>) -> egui::Color32 {
    match pct {
        Some(v) if v >= 2.0 => RED,
        Some(v) if v >= 0.5 => egui::Color32::from_rgb(240, 180, 60),
        _ => TEXT,
    }
}

fn stat_pill(ui: &mut egui::Ui, label: &str, value: &str, tooltip: &str, tone: egui::Color32) {
    let resp = egui::Frame::NONE
        .fill(egui::Color32::from_rgb(30, 31, 34))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(
                    egui::RichText::new(label)
                        .color(MUTED)
                        .size(10.5),
                );
                ui.label(egui::RichText::new(value).color(tone).size(11.0).strong());
            });
        })
        .response;
    resp.on_hover_text(tooltip);
}

fn stream_stats_row(ui: &mut egui::Ui, stream: &VoiceStreamStats) {
    egui::Frame::NONE
        .fill(egui::Color32::from_rgb(30, 31, 34))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(stream_label(&stream.label))
                        .color(TEXT)
                        .size(11.5)
                        .strong(),
                );
                stat_pill(
                    ui,
                    tr!("Hastighed", "Rate"),
                    &format_bitrate_bps(stream.bitrate_bps),
                    tr!("Hvor meget data denne strøm sender eller modtager lige nu.", "How much data this stream sends or receives right now."),
                    TEXT,
                );
                stat_pill(
                    ui,
                    "Data",
                    &format_data_bytes(stream.bytes),
                    tr!("Samlet datamængde for denne strøm.", "Total amount of data for this stream."),
                    TEXT,
                );
                stat_pill(
                    ui,
                    tr!("Pakker", "Packets"),
                    &stream.packets.to_string(),
                    tr!("Samlet antal RTP-pakker for denne strøm.", "Total number of RTP packets for this stream."),
                    TEXT,
                );
                if let Some(loss) = stream.loss_pct {
                    stat_pill(
                        ui,
                        tr!("Tab", "Loss"),
                        &format_opt_pct(Some(loss)),
                        tr!("Hvor stor en del af pakkerne i denne strøm der er tabt.", "How much of the packets in this stream are lost."),
                        loss_tone(Some(loss)),
                    );
                }
                if let Some(rtt) = stream.rtt_ms {
                    stat_pill(
                        ui,
                        "RTT",
                        &format_opt_ms(Some(rtt)),
                        tr!("Tid for en pakke frem og tilbage på denne strøm.", "Round-trip time for a packet on this stream."),
                        TEXT,
                    );
                }
                if stream.nacks > 0 {
                    stat_pill(
                        ui,
                        "NACK",
                        &stream.nacks.to_string(),
                        tr!("Antal anmodninger om at sende tabte pakker igen.", "Number of requests to resend lost packets."),
                        MUTED,
                    );
                }
                if stream.plis > 0 {
                    stat_pill(
                        ui,
                        "PLI",
                        &stream.plis.to_string(),
                        tr!("Antal anmodninger om et nyt nøglebillede i videoen.", "Number of requests for a new video keyframe."),
                        MUTED,
                    );
                }
                if stream.firs > 0 {
                    stat_pill(
                        ui,
                        "FIR",
                        &stream.firs.to_string(),
                        tr!("Antal anmodninger om at genstarte videobilledet.", "Number of requests to restart the video picture."),
                        MUTED,
                    );
                }
            });
        });
}

fn transport_stats_section(ui: &mut egui::Ui, stats: &VoiceTransportStats) {
    egui::Frame::NONE
        .fill(CARD_DARK)
        .stroke(egui::Stroke::new(1.0, BORDER))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(&stats.role)
                        .color(TEXT)
                        .size(12.5)
                        .strong(),
                );
                stat_pill(
                    ui,
                    "Status",
                    &transport_state_label(&stats.state),
                    tr!("Om forbindelsen til denne transport er sat op.", "Whether the connection for this transport is established."),
                    transport_tone(&stats.state),
                );
                stat_pill(
                    ui,
                    "ICE",
                    &transport_state_label(&stats.ice),
                    tr!("ICE finder den netværksrute, som lyd og video skal bruge.", "ICE finds the network route that audio and video use."),
                    transport_tone(&stats.ice),
                );
                stat_pill(
                    ui,
                    "DTLS",
                    &transport_state_label(&stats.dtls),
                    tr!("DTLS krypterer forbindelsen mellem dig og serveren.", "DTLS encrypts the connection between you and the server."),
                    transport_tone(&stats.dtls),
                );
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                stat_pill(
                    ui,
                    tr!("Sendt nu", "Sent now"),
                    &format_bitrate_bps(stats.bitrate_sent_bps),
                    tr!("Hvor meget data du sender lige nu over denne transport.", "How much data you are sending over this transport right now."),
                    TEXT,
                );
                stat_pill(
                    ui,
                    tr!("Modtaget nu", "Received now"),
                    &format_bitrate_bps(stats.bitrate_received_bps),
                    tr!("Hvor meget data du modtager lige nu over denne transport.", "How much data you are receiving over this transport right now."),
                    TEXT,
                );
                stat_pill(
                    ui,
                    "RTT",
                    &format_opt_ms(stats.rtt_ms),
                    tr!("Hvor lang tid en pakke tager frem og tilbage (rundtur-tid).", "How long a packet takes to go there and back (round-trip time)."),
                    TEXT,
                );
                if let Some(bps) = stats.available_out_bps {
                    stat_pill(
                        ui,
                        tr!("Ledig ud", "Available out"),
                        &format_bitrate_bps(bps),
                        tr!("Skøn over hvor meget båndbredde du kan sende med.", "Estimate of how much bandwidth you can send with."),
                        TEXT,
                    );
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                stat_pill(
                    ui,
                    tr!("Sendt", "Sent"),
                    &format_data_bytes(stats.bytes_sent),
                    tr!("Samlet datamængde sendt over denne transport.", "Total amount of data sent over this transport."),
                    TEXT,
                );
                stat_pill(
                    ui,
                    tr!("Modtaget", "Received"),
                    &format_data_bytes(stats.bytes_received),
                    tr!("Samlet datamængde modtaget over denne transport.", "Total amount of data received over this transport."),
                    TEXT,
                );
                stat_pill(
                    ui,
                    tr!("Tab sendt", "Loss sent"),
                    &format_opt_pct(stats.loss_sent_pct),
                    tr!("Hvor stor en del af de sendte pakker der er tabt.", "How much of the sent packets are lost."),
                    loss_tone(stats.loss_sent_pct),
                );
                stat_pill(
                    ui,
                    tr!("Tab modtaget", "Loss received"),
                    &format_opt_pct(stats.loss_received_pct),
                    tr!("Hvor stor en del af de modtagne pakker der er tabt.", "How much of the received packets are lost."),
                    loss_tone(stats.loss_received_pct),
                );
            });
            ui.add_space(4.0);
            let route = match (&stats.local_addr, &stats.remote_addr) {
                (Some(local), Some(remote)) => format!(
                    "{local}  →  {remote}{}",
                    stats
                        .protocol
                        .as_deref()
                        .map(|p| format!(" ({p})"))
                        .unwrap_or_default()
                ),
                _ => tr!("Ingen valgt netværksrute endnu (ICE er ikke færdig).", "No network route selected yet (ICE is not done).").to_string(),
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(route)
                        .monospace()
                        .size(10.5)
                        .color(MUTED),
                ),
            )
            .on_hover_text(tr!("Den valgte netværksrute: din adresse → serverens adresse.", "The selected network route: your address → the server address."));
            if stats.streams.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(tr!("Ingen mediestrømme rapporteret endnu.", "No media streams reported yet."))
                        .color(MUTED)
                        .size(11.0),
                );
            } else {
                ui.add_space(6.0);
                ui.separator();
                for stream in &stats.streams {
                    stream_stats_row(ui, stream);
                    ui.add_space(4.0);
                }
            }
        });
}

/// Show a recovery code issued at login or after a password reset. It is shown
/// only in this run; the user is asked to store it safely.
fn recovery_code_window(ctx: &egui::Context, notice: &mut Option<String>, copied: &mut bool) {
    let Some(code) = notice.clone() else {
        return;
    };
    let width = 420.0_f32.min((ctx.content_rect().width() - 80.0).max(260.0));
    let mut close = false;
    egui::Modal::new(egui::Id::new("recovery_code"))
        .frame(
            egui::Frame::new()
                .fill(SIDEBAR)
                .corner_radius(12.0)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .inner_margin(egui::Margin::symmetric(20, 18)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.label(
                egui::RichText::new(tr!("Gem din gendannelseskode", "Save your recovery code"))
                    .strong()
                    .size(17.0)
                    .color(TEXT),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(tr!(
                    "Hvis du glemmer din adgangskode, kan du nulstille den med denne kode. Den vises kun nu. Opbevar den et sikkert sted.",
                    "If you forget your password, you can reset it with this code. It is shown only now. Keep it in a safe place."
                ))
                .color(MUTED)
                .size(13.0),
            );
            ui.add_space(12.0);
            egui::Frame::NONE
                .fill(BG)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&code)
                                .monospace()
                                .strong()
                                .size(18.0)
                                .color(TEXT),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(if *copied {
                                tr!("Kopieret", "Copied")
                            } else {
                                tr!("Kopiér kode", "Copy code")
                            })
                            .color(WHITE)
                            .strong(),
                        )
                        .fill(BLURPLE),
                    )
                    .clicked()
                {
                    ctx.copy_text(code.clone());
                    *copied = true;
                }
                if ui.button(tr!("Jeg har gemt den", "I have saved it")).clicked() {
                    close = true;
                }
            });
        });
    // Only the explicit button closes the modal, so Escape or a stray click
    // cannot discard a code that is shown only now.
    if close {
        *notice = None;
        *copied = false;
    }
}

/// "Move call here?" confirmation, like the web client shows when the own
/// user is already in a voice call on another tab or device. Confirming joins
/// the target channel, which ends the call elsewhere. The modal blocks the rest
/// of the app until the user answers.
fn move_call_confirm_window(
    ctx: &egui::Context,
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) {
    let Some(prompt) = state.confirm_move_call else {
        return;
    };
    let elsewhere_name = state
        .channel(prompt.elsewhere_channel_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| tr!("en anden samtale", "another call").to_string());
    let width = 420.0_f32.min((ctx.content_rect().width() - 80.0).max(260.0));
    let mut confirmed = false;
    let mut cancelled = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let modal = egui::Modal::new(egui::Id::new("move_call_confirm"))
        .frame(
            egui::Frame::new()
                .fill(SIDEBAR)
                .corner_radius(12.0)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .inner_margin(egui::Margin::symmetric(20, 18)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.label(
                egui::RichText::new(tr!("Flyt opkald hertil?", "Move call here?"))
                    .strong()
                    .size(17.0)
                    .color(TEXT),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(tr_fmt!(
                    "Du er allerede i {elsewhere_name} i en anden fane eller på en anden enhed. Hvis du deltager her, slutter opkaldet der.",
                    "You are already in {elsewhere_name} in another tab or on another device. Joining here will end the call there."
                ))
                .color(MUTED)
                .size(13.0),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(tr!("Flyt hertil", "Move here"))
                                .color(WHITE)
                                .strong(),
                        )
                        .fill(BLURPLE),
                    )
                    .clicked()
                {
                    confirmed = true;
                }
                if ui.button(tr!("Annuller", "Cancel")).clicked() {
                    cancelled = true;
                }
            });
        });
    // A double-click on a voice channel row opens this prompt on the first
    // click; the second click lands on the backdrop. Ignore backdrop clicks
    // for the double-click window so the prompt is not dismissed at once.
    let double_click_delay =
        Duration::from_secs_f64(ctx.options(|o| o.input_options.max_double_click_delay));
    let backdrop_clicked = modal.backdrop_response.clicked()
        && state.confirm_move_call_at.elapsed() >= double_click_delay;
    if confirmed {
        confirm_move_call(state, cmd_tx);
    } else if cancelled || backdrop_clicked {
        cancel_move_call(state);
    }
}

fn voice_stats_window(ctx: &egui::Context, state: &mut SessionState) {
    if !state.voice_stats_open {
        return;
    }
    if state.local_voice_channel.is_none() {
        state.voice_stats_open = false;
        return;
    }
    let mut open = true;
    let mut close_clicked = false;
    egui::Window::new(tr!("Transport-statistik", "Transport statistics"))
        .id(egui::Id::new("voice_transport_stats"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .default_width(460.0)
        .show(ctx, |ui| {
            ui.set_width(460.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(tr!("Transport-statistik", "Transport statistics"))
                        .color(TEXT)
                        .size(16.0)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if close_x_button(ui) {
                        close_clicked = true;
                    }
                });
            });
            ui.label(
                egui::RichText::new(tr!("Live tal fra lyd- og videoforbindelsen. Opdateres ca. hvert sekund.", "Live numbers from the audio and video connection. Updated about once per second."))
                    .color(MUTED)
                    .size(11.0),
            );
            ui.separator();
            if let Some(stats) = &state.voice_stats {
                transport_stats_section(ui, &stats.producer);
                ui.add_space(8.0);
                transport_stats_section(ui, &stats.consumer);
            } else {
                ui.label(
                    egui::RichText::new(tr!("Venter på første måling fra motoren ...", "Waiting for the first measurement from the engine ..."))
                        .color(MUTED)
                        .size(12.0),
                );
            }
        });
    if !open || close_clicked {
        state.voice_stats_open = false;
    }
}

fn screen_quality_from_prefs(prefs: &Prefs) -> ScreenQuality {
    ScreenQuality::Custom {
        width: prefs.screen_width.clamp(320, 3840),
        height: prefs.screen_height.clamp(180, 2160),
        fps: prefs.screen_fps.clamp(1, 60),
        bitrate: prefs.screen_bitrate_kbps.clamp(100, 50_000).saturating_mul(1000),
    }
}

/// Resolution / frame rate / bitrate selectors shared by the voice view and
/// the share dialog. Returns true when the preference changed.
fn screen_quality_controls(ui: &mut egui::Ui, prefs: &mut Prefs, id_prefix: &str) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tr!("Opløsning", "Resolution")).color(MUTED).size(12.0));
        let res_label = format!("{}x{}", prefs.screen_width, prefs.screen_height);
        crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt((id_prefix, "res"))
            .selected_text(res_label)
            .width(106.0)
            .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                for (w, h) in [
                    (1280u32, 720u32),
                    (1920, 1080),
                    (2560, 1440),
                    (3840, 2160),
                ] {
                    let selected = prefs.screen_width == w && prefs.screen_height == h;
                    if ui
                        .selectable_label(selected, format!("{w}x{h}"))
                        .clicked()
                        && !selected
                    {
                        prefs.screen_width = w;
                        prefs.screen_height = h;
                        changed = true;
                    }
                }
            }) })
            .response
            .on_hover_text(
                tr!("Hvor skarpt skærmbilledet er. Vælg 2560x1440 (1440p) for 1440p.", "How sharp the picture is. Choose 2560x1440 (1440p) for 1440p."),
            );
        ui.label(egui::RichText::new("FPS").color(MUTED).size(12.0));
        crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt((id_prefix, "fps"))
            .selected_text(prefs.screen_fps.to_string())
            .width(62.0)
            .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                for fps in [15u32, 30, 60] {
                    let selected = prefs.screen_fps == fps;
                    if ui
                        .selectable_label(selected, fps.to_string())
                        .clicked()
                        && !selected
                    {
                        prefs.screen_fps = fps;
                        changed = true;
                    }
                }
            }) })
            .response
            .on_hover_text(tr!("Hvor mange billeder i sekundet. 60 giver mere flydende video.", "How many frames per second. 60 gives smoother video."));
        ui.label(egui::RichText::new(tr!("Internetbrug", "Internet usage")).color(MUTED).size(12.0));
        let bitrate = crate::widgets::with_combo_style(ui, |ui| {
            ui.add(
                egui::DragValue::new(&mut prefs.screen_bitrate_kbps)
                    .range(500..=50_000)
                    .speed(250.0)
                    .suffix(" kbit/s"),
            )
        })
        .on_hover_text(tr!("Højere tal giver skarpere video, men bruger mere internet.", "Higher numbers give sharper video but use more internet."));
        if bitrate.changed() {
            changed = true;
        }
    });
    changed
}

fn begin_open_thread(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    parent_id: i64,
    parent: Option<Message>,
    fetch_parent: bool,
) {
    state.thread_parent = parent;
    state.thread_parent_loading = fetch_parent;
    state.thread_open = Some(parent_id);
    state.thread_loading = true;
    state.thread_input.clear();
    state.reply_target = None;
    state.editing = None;
    state.emoji_picker_for = None;
    if let Some(thread) = state
        .followed_threads
        .iter_mut()
        .find(|t| t.parent_message_id == parent_id)
    {
        if thread.unread_count > 0 || thread.has_unread_mention {
            thread.unread_count = 0;
            thread.has_unread_mention = false;
            let _ = cmd_tx.send(UiCommand::RpcMutate {
                key: "thread.read".to_string(),
                path: "threads.markAsRead".to_string(),
                input: Some(serde_json::json!({ "parentMessageId": parent_id })),
                ok: String::new(),
            });
        }
    }
    if fetch_parent {
        let _ = cmd_tx.send(UiCommand::RpcQuery {
            key: format!("parent:{parent_id}"),
            path: "messages.getOne".to_string(),
            input: Some(serde_json::json!({ "messageId": parent_id })),
        });
    }
    let _ = cmd_tx.send(UiCommand::RpcQuery {
        key: format!("thread:{parent_id}"),
        path: "messages.getThread".to_string(),
        input: Some(serde_json::json!({ "parentMessageId": parent_id })),
    });
}

fn open_thread_with_parent(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    parent: Message,
) {
    let parent_id = parent.id;
    begin_open_thread(state, cmd_tx, parent_id, Some(parent), false);
}

fn open_thread_by_id(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    parent_id: i64,
) {
    begin_open_thread(state, cmd_tx, parent_id, None, true);
}

fn channel_title(state: &SessionState, channel_id: i64) -> String {
    if let Some(dm) = state.dm_for_channel(channel_id) {
        format!("@ {}", state.user_name(dm.user_id))
    } else {
        state
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| format!("# {}", c.name))
            .unwrap_or_else(|| tr!("# Kanal", "# Channel").to_string())
    }
}

/// Small drawn chevron that works with the default egui font (which lacks ▾/⌄ glyphs).
fn chevron_down(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(11.0, 14.0), egui::Sense::hover());
    let c = rect.center();
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 3.5, c.y - 2.0),
            egui::pos2(c.x + 3.5, c.y - 2.0),
            egui::pos2(c.x, c.y + 2.5),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .color(MUTED)
            .size(12.0)
            .strong(),
    );
    ui.add_space(3.0);
}

fn user_profile_color(state: &SessionState, id: i64) -> egui::Color32 {
    user_color(
        id,
        state
            .users
            .iter()
            .find(|u| u.id == id)
            .and_then(|u| u.profile_color.as_deref()),
    )
}

fn open_share_picker(state: &mut SessionState) {
    state.share_targets = crate::video_codec::list_capture_targets();
    state.share_previews.clear();
    state.share_selected = None;
    state.share_tab = 0;
    state.share_audio_apps = crate::screen_audio::list_audio_apps();
    state.share_audio_apps_at = Some(Instant::now());
    if let Some(pid) = state.share_audio_pid {
        if !state.share_audio_apps.iter().any(|a| a.pid == pid) {
            state.share_audio_pid = None;
        }
    }
    for info in state.share_targets.iter().take(18) {
        if let Ok((rgba, w, h)) =
            crate::video_codec::capture_target_rgba(info.target, 320, 180)
        {
            state.share_previews.insert(
                info.target.key(),
                VoiceFrame {
                    width: w,
                    height: h,
                    rgba: Arc::new(rgba),
                    texture: None,
                    dirty: true,
                },
            );
        }
    }
    let current = state.capture_target;
    if state.share_targets.iter().any(|t| t.target == current) {
        state.share_selected = Some(current);
    } else {
        state.share_selected = state.share_targets.first().map(|t| t.target);
    }
    state.share_picker_open = true;
}

/// One row in the channel sidebar (text channel, voice channel or DM section).
fn sidebar_row(
    ui: &mut egui::Ui,
    selected: bool,
    unread: bool,
    icon: &str,
    label: &str,
    badge: Option<u64>,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 4.0, SEL_BG);
    } else if resp.hovered() {
        painter.rect_filled(rect, 4.0, HOVER);
    }
    let text_color = if selected || unread { WHITE } else { MUTED };
    let center_y = rect.center().y;
    if unread && !selected {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.left() - 5.0, center_y - 8.0),
                egui::vec2(4.0, 16.0),
            ),
            2.0,
            WHITE,
        );
    }
    let mut x = rect.left() + 8.0;
    if !icon.is_empty() {
        painter.text(
            egui::pos2(x, center_y),
            egui::Align2::LEFT_CENTER,
            icon,
            egui::FontId::proportional(17.0),
            if selected || unread { TEXT_SOFT } else { MUTED },
        );
        x += 22.0;
        painter.text(
            egui::pos2(x, center_y),
            egui::Align2::LEFT_CENTER,
            truncate_chars(label, 22),
            egui::FontId::proportional(14.5),
            text_color,
        );
    } else {
        painter.text(
            egui::pos2(x, center_y),
            egui::Align2::LEFT_CENTER,
            truncate_chars(label, 24),
            egui::FontId::proportional(14.5),
            text_color,
        );
    }
    if let Some(count) = badge.filter(|c| *c > 0) {
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 32.0, center_y - 9.0),
            egui::vec2(26.0, 18.0),
        );
        painter.rect_filled(badge_rect, 9.0, RED);
        painter.text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            count.min(99).to_string(),
            egui::FontId::proportional(11.0),
            WHITE,
        );
    }
    resp
}

fn dm_row(
    ui: &mut egui::Ui,
    channel_id: i64,
    name: &str,
    color: egui::Color32,
    online: bool,
    selected: bool,
    unread: u64,
    tex: Option<egui::TextureId>,
    show_close: bool,
) -> (egui::Response, bool) {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), egui::Sense::click());
    let painter = ui.painter();
    let bg = if selected {
        SEL_BG
    } else if resp.hovered() {
        HOVER
    } else {
        SIDEBAR
    };
    if selected || resp.hovered() {
        painter.rect_filled(rect, 4.0, bg);
    }
    let center = egui::pos2(rect.left() + 24.0, rect.center().y);
    images::paint_avatar(painter, center, 12.0, name, color, online, true, tex, bg);
    let text_color = if selected || unread > 0 { WHITE } else { MUTED };
    painter.text(
        egui::pos2(rect.left() + 46.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        truncate_chars(name, if show_close { 15 } else { 19 }),
        egui::FontId::proportional(14.0),
        text_color,
    );
    let mut closed = false;
    if show_close {
        let close_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 15.0, rect.center().y),
            egui::vec2(22.0, 22.0),
        );
        let close_resp = ui
            .interact(
                close_rect,
                ui.id().with(("dm_close", channel_id)),
                egui::Sense::click(),
            )
            .on_hover_text(tr!("Luk samtale", "Close conversation"));
        let close_hovered = close_resp.hovered();
        closed = close_resp.clicked();
        if selected || resp.hovered() || close_hovered {
            if close_hovered {
                painter.rect_filled(close_rect, 4.0, HOVER);
                painter.rect_stroke(
                    close_rect,
                    4.0,
                    egui::Stroke::new(1.0, BORDER),
                    egui::StrokeKind::Inside,
                );
            }
            painter.text(
                close_rect.center(),
                egui::Align2::CENTER_CENTER,
                "×",
                egui::FontId::proportional(16.0),
                if close_hovered { WHITE } else { MUTED },
            );
        }
    }
    if unread > 0 {
        let badge_x = if show_close {
            rect.right() - 58.0
        } else {
            rect.right() - 32.0
        };
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(badge_x, rect.center().y - 9.0),
            egui::vec2(26.0, 18.0),
        );
        painter.rect_filled(badge_rect, 9.0, RED);
        painter.text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            unread.min(99).to_string(),
            egui::FontId::proportional(11.0),
            WHITE,
        );
    }
    let resp = resp.on_hover_text(tr_fmt!("Direkte besked med {name}", "Direct message with {name}"));
    (resp, closed)
}

fn relative_time(ms: i64) -> String {
    let now = Local::now().timestamp_millis();
    let secs = ((now - ms).max(0) / 1000) as i64;
    if secs < 60 {
        tr!("nu", "now").to_string()
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else if secs < 86_400 {
        tr_fmt!("{} t", "{} h", secs / 3600)
    } else {
        format!("{} d", secs / 86_400)
    }
}

fn thread_row(
    ui: &mut egui::Ui,
    state: &SessionState,
    thread: &FollowedThread,
    selected: bool,
    images: &mut ImageCache,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 78.0), egui::Sense::click());
    let painter = ui.painter();
    let bg = if selected {
        SEL_BG
    } else if resp.hovered() {
        HOVER
    } else {
        SIDEBAR
    };
    if selected || resp.hovered() {
        painter.rect_filled(rect, 4.0, bg);
    }
    let unread = thread.unread_count > 0;
    let author = thread
        .user_id
        .map(|id| state.user_name(id))
        .unwrap_or_else(|| {
            if thread.plugin_id.is_some() {
                tr!("Udvidelse", "Extension").to_string()
            } else {
                tr!("Ukendt", "Unknown").to_string()
            }
        });
    let user = thread.user_id.and_then(|id| state.users.iter().find(|u| u.id == id));
    let color = user
        .map(|u| user_color(u.id, u.profile_color.as_deref()))
        .unwrap_or(egui::Color32::from_rgb(90, 100, 120));
    let tex = user
        .and_then(|u| images::user_avatar_url(&state.base_url, u))
        .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
    let avatar_center = egui::pos2(rect.left() + 24.0, rect.top() + 26.0);
    images::paint_avatar(
        painter, avatar_center, 13.0, &author, color, false, false, tex, bg,
    );
    painter.text(
        egui::pos2(rect.left() + 46.0, rect.top() + 14.0),
        egui::Align2::LEFT_CENTER,
        truncate_chars(&author, 17),
        egui::FontId::proportional(13.5),
        if unread { WHITE } else { TEXT },
    );
    painter.text(
        egui::pos2(rect.right() - 8.0, rect.top() + 14.0),
        egui::Align2::RIGHT_CENTER,
        relative_time(thread.last_reply_at),
        egui::FontId::proportional(10.5),
        MUTED,
    );
    let snippet = thread
        .content
        .as_deref()
        .map(sharkord_core::html::html_to_text)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| tr!("Ingen tekst", "No text").to_string());
    painter.text(
        egui::pos2(rect.left() + 46.0, rect.top() + 35.0),
        egui::Align2::LEFT_CENTER,
        truncate_chars(snippet.trim(), 29),
        egui::FontId::proportional(12.5),
        if unread { TEXT_SOFT } else { MUTED },
    );
    let mut x = rect.left() + 47.0;
    for uid in thread.reply_user_ids.iter().take(3) {
        let c = egui::pos2(x + 5.0, rect.top() + 58.0);
        let reply_color = state
            .users
            .iter()
            .find(|u| u.id == *uid)
            .map(|u| user_color(u.id, u.profile_color.as_deref()))
            .unwrap_or(MUTED);
        painter.circle_filled(c, 5.5, reply_color);
        let initial = state
            .user_name(*uid)
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        painter.text(
            c,
            egui::Align2::CENTER_CENTER,
            initial,
            egui::FontId::proportional(7.5),
            WHITE,
        );
        x += 12.0;
    }
    painter.text(
        egui::pos2(x + 2.0, rect.top() + 58.0),
        egui::Align2::LEFT_CENTER,
        tr_fmt!("{} svar", "{} replies", thread.reply_count),
        egui::FontId::proportional(11.0),
        MUTED,
    );
    let channel_label = channel_title(state, thread.channel_id);
    painter.text(
        egui::pos2(x + 50.0, rect.top() + 58.0),
        egui::Align2::LEFT_CENTER,
        format!("· {}", truncate_chars(&channel_label, 10)),
        egui::FontId::proportional(11.0),
        MUTED,
    );
    if thread.unread_count > 0 {
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 32.0, rect.top() + 50.0),
            egui::vec2(26.0, 16.0),
        );
        painter.rect_filled(badge_rect, 8.0, RED);
        painter.text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            thread.unread_count.min(99).to_string(),
            egui::FontId::proportional(10.0),
            WHITE,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

#[derive(Clone, Copy)]
enum VoiceBadge {
    Mic,
    Headphones,
    Monitor,
    Camera,
    Volume,
}

fn paint_speaker_icon(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let c = center;
    let stroke = egui::Stroke::new(1.4, color);
    let px = |x: f32, y: f32| egui::pos2(c.x + x, c.y + y);
    painter.rect_stroke(
        egui::Rect::from_min_max(px(-7.0, -2.0), px(-3.8, 2.0)),
        0.8,
        stroke,
        egui::StrokeKind::Inside,
    );
    painter.add(egui::Shape::closed_line(
        vec![px(-3.8, -2.0), px(0.2, -4.8), px(0.2, 4.8), px(-3.8, 2.0)],
        stroke,
    ));
    for (r, span) in [(2.7f32, 0.72f32), (5.1f32, 0.66f32)] {
        let mut pts = Vec::new();
        for i in 0..=8 {
            let a = -span + 2.0 * span * i as f32 / 8.0;
            pts.push(px(0.4 + r * a.cos(), r * a.sin()));
        }
        painter.add(egui::Shape::line(pts, stroke));
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CallIcon {
    Mic,
    MicOff,
    Headphones,
    HeadphonesOff,
    Video,
    VideoOff,
    Monitor,
    MonitorOff,
    PhoneOff,
    Speaker,
    AudioLines,
    Gear,
    Search,
    PanelRight,
    Activity,
    MessageSquare,
    SpeakerOff,
    Smile,
    Plus,
    MusicNote,
    Tv,
}

const PHONE_OFF_LOWER_FILL: &[[(f32, f32); 3]] = &[
    [(7.27, 16.73), (10.1, 13.9), (11.24, 14.92)], [(7.27, 16.73), (11.24, 14.92), (12.49, 15.82)], [(7.27, 16.73), (12.49, 15.82), (13.83, 16.57)],
    [(7.27, 16.73), (13.83, 16.57), (13.95, 16.61)], [(7.27, 16.73), (13.95, 16.61), (14.07, 16.64)], [(7.27, 16.73), (14.07, 16.64), (14.19, 16.66)],
    [(7.27, 16.73), (14.19, 16.66), (14.31, 16.66)], [(15.05, 16.26), (15.4, 15.8), (15.55, 15.62)], [(15.05, 16.26), (15.55, 15.62), (15.72, 15.46)],
    [(15.05, 16.26), (15.72, 15.46), (15.9, 15.33)], [(14.96, 16.36), (15.05, 16.26), (15.9, 15.33)], [(14.96, 16.36), (15.9, 15.33), (16.11, 15.21)],
    [(14.96, 16.36), (16.11, 15.21), (16.32, 15.12)], [(14.96, 16.36), (16.32, 15.12), (16.54, 15.05)], [(14.87, 16.44), (14.96, 16.36), (16.54, 15.05)],
    [(14.87, 16.44), (16.54, 15.05), (16.77, 15.01)], [(14.87, 16.44), (16.77, 15.01), (17.0, 15.0)], [(14.77, 16.51), (14.87, 16.44), (17.0, 15.0)],
    [(14.77, 16.51), (17.0, 15.0), (20.0, 15.0)], [(14.67, 16.57), (14.77, 16.51), (20.0, 15.0)], [(14.55, 16.61), (14.67, 16.57), (20.0, 15.0)],
    [(14.55, 16.61), (20.0, 15.0), (20.26, 15.02)], [(14.55, 16.61), (20.26, 15.02), (20.52, 15.07)], [(14.55, 16.61), (20.52, 15.07), (20.77, 15.15)],
    [(14.43, 16.64), (14.55, 16.61), (20.77, 15.15)], [(14.43, 16.64), (20.77, 15.15), (21.0, 15.27)], [(14.43, 16.64), (21.0, 15.27), (21.22, 15.41)],
    [(14.43, 16.64), (21.22, 15.41), (21.41, 15.59)], [(14.43, 16.64), (21.41, 15.59), (21.59, 15.78)], [(14.31, 16.66), (14.43, 16.64), (21.59, 15.78)],
    [(14.31, 16.66), (21.59, 15.78), (21.73, 16.0)], [(14.31, 16.66), (21.73, 16.0), (21.85, 16.23)], [(14.31, 16.66), (21.85, 16.23), (21.93, 16.48)],
    [(14.31, 16.66), (21.93, 16.48), (21.98, 16.74)], [(7.27, 16.73), (14.31, 16.66), (21.98, 16.74)], [(7.27, 16.73), (21.98, 16.74), (22.0, 17.0)],
    [(7.27, 16.73), (22.0, 17.0), (22.0, 20.0)], [(7.27, 16.73), (22.0, 20.0), (21.98, 20.26)], [(7.27, 16.73), (21.98, 20.26), (21.93, 20.52)],
    [(7.27, 16.73), (21.93, 20.52), (21.85, 20.77)], [(7.27, 16.73), (21.85, 20.77), (21.73, 21.0)], [(7.27, 16.73), (21.73, 21.0), (21.59, 21.22)],
    [(7.27, 16.73), (21.59, 21.22), (21.41, 21.41)], [(7.27, 16.73), (21.41, 21.41), (21.22, 21.59)], [(7.27, 16.73), (21.22, 21.59), (21.0, 21.73)],
    [(7.27, 16.73), (21.0, 21.73), (20.77, 21.85)], [(7.27, 16.73), (20.77, 21.85), (20.52, 21.93)], [(7.27, 16.73), (20.52, 21.93), (20.26, 21.98)],
    [(7.27, 16.73), (20.26, 21.98), (20.0, 22.0)], [(7.27, 16.73), (20.0, 22.0), (17.98, 21.89)], [(7.27, 16.73), (17.98, 21.89), (15.99, 21.55)],
    [(7.27, 16.73), (15.99, 21.55), (14.05, 20.99)], [(7.27, 16.73), (14.05, 20.99), (12.19, 20.22)], [(7.27, 16.73), (12.19, 20.22), (10.42, 19.24)],
    [(10.42, 19.24), (8.78, 18.07), (7.27, 16.73)],
];
const PHONE_OFF_UPPER_FILL: &[[(f32, f32); 3]] = &[
    [(7.68, 10.66), (4.76, 13.58), (3.78, 11.81)], [(7.68, 10.66), (3.78, 11.81), (3.01, 9.95)], [(7.68, 10.66), (3.01, 9.95), (2.45, 8.01)],
    [(7.68, 10.66), (2.45, 8.01), (2.11, 6.02)], [(7.68, 10.66), (2.11, 6.02), (2.0, 4.0)], [(7.68, 10.66), (2.0, 4.0), (2.02, 3.74)],
    [(7.68, 10.66), (2.02, 3.74), (2.07, 3.48)], [(7.68, 10.66), (2.07, 3.48), (2.15, 3.23)], [(7.68, 10.66), (2.15, 3.23), (2.27, 3.0)],
    [(7.68, 10.66), (2.27, 3.0), (2.41, 2.78)], [(7.68, 10.66), (2.41, 2.78), (2.59, 2.59)], [(7.68, 10.66), (2.59, 2.59), (2.78, 2.41)],
    [(7.68, 10.66), (2.78, 2.41), (3.0, 2.27)], [(3.0, 2.27), (3.23, 2.15), (3.48, 2.07)], [(3.0, 2.27), (3.48, 2.07), (3.74, 2.02)],
    [(3.0, 2.27), (3.74, 2.02), (4.0, 2.0)], [(3.0, 2.27), (4.0, 2.0), (7.0, 2.0)], [(3.0, 2.27), (7.0, 2.0), (7.26, 2.02)],
    [(3.0, 2.27), (7.26, 2.02), (7.52, 2.07)], [(3.0, 2.27), (7.52, 2.07), (7.77, 2.15)], [(3.0, 2.27), (7.77, 2.15), (8.0, 2.27)],
    [(3.0, 2.27), (8.0, 2.27), (8.22, 2.41)], [(3.0, 2.27), (8.22, 2.41), (8.41, 2.59)], [(3.0, 2.27), (8.41, 2.59), (8.59, 2.78)],
    [(3.0, 2.27), (8.59, 2.78), (8.73, 3.0)], [(3.0, 2.27), (8.73, 3.0), (8.85, 3.23)], [(3.0, 2.27), (8.85, 3.23), (8.93, 3.48)],
    [(3.0, 2.27), (8.93, 3.48), (8.98, 3.74)], [(3.0, 2.27), (8.98, 3.74), (9.0, 4.0)], [(3.0, 2.27), (9.0, 4.0), (9.0, 7.0)],
    [(3.0, 2.27), (9.0, 7.0), (8.99, 7.23)], [(3.0, 2.27), (8.99, 7.23), (8.95, 7.46)], [(3.0, 2.27), (8.95, 7.46), (8.88, 7.68)],
    [(3.0, 2.27), (8.88, 7.68), (8.79, 7.89)], [(3.0, 2.27), (8.79, 7.89), (8.67, 8.1)], [(3.0, 2.27), (8.67, 8.1), (8.54, 8.28)],
    [(3.0, 2.27), (8.54, 8.28), (8.38, 8.45)], [(3.0, 2.27), (8.38, 8.45), (8.2, 8.6)], [(3.0, 2.27), (8.2, 8.6), (7.73, 8.95)],
    [(3.0, 2.27), (7.73, 8.95), (7.64, 9.03)], [(3.0, 2.27), (7.64, 9.03), (7.55, 9.13)], [(3.0, 2.27), (7.55, 9.13), (7.48, 9.23)],
    [(3.0, 2.27), (7.48, 9.23), (7.43, 9.34)], [(3.0, 2.27), (7.43, 9.34), (7.38, 9.46)], [(3.0, 2.27), (7.38, 9.46), (7.35, 9.58)],
    [(3.0, 2.27), (7.35, 9.58), (7.34, 9.7)], [(3.0, 2.27), (7.34, 9.7), (7.34, 9.83)], [(3.0, 2.27), (7.34, 9.83), (7.36, 9.95)],
    [(3.0, 2.27), (7.36, 9.95), (7.39, 10.07)], [(3.0, 2.27), (7.39, 10.07), (7.44, 10.18)], [(3.0, 2.27), (7.44, 10.18), (7.56, 10.42)],
    [(3.0, 2.27), (7.56, 10.42), (7.68, 10.66)],
];
const PHONE_OFF_LOWER_STROKE: &[(f32, f32)] = &[(10.1, 13.9), (11.24, 14.92), (12.49, 15.82), (13.83, 16.57), (13.95, 16.61), (14.07, 16.64), (14.19, 16.66), (14.31, 16.66), (14.43, 16.64), (14.55, 16.61), (14.67, 16.57), (14.77, 16.51), (14.87, 16.44), (14.96, 16.36), (15.05, 16.26), (15.4, 15.8), (15.55, 15.62), (15.72, 15.46), (15.9, 15.33), (16.11, 15.21), (16.32, 15.12), (16.54, 15.05), (16.77, 15.01), (17.0, 15.0), (20.0, 15.0), (20.26, 15.02), (20.52, 15.07), (20.77, 15.15), (21.0, 15.27), (21.22, 15.41), (21.41, 15.59), (21.59, 15.78), (21.73, 16.0), (21.85, 16.23), (21.93, 16.48), (21.98, 16.74), (22.0, 17.0), (22.0, 20.0), (21.98, 20.26), (21.93, 20.52), (21.85, 20.77), (21.73, 21.0), (21.59, 21.22), (21.41, 21.41), (21.22, 21.59), (21.0, 21.73), (20.77, 21.85), (20.52, 21.93), (20.26, 21.98), (20.0, 22.0), (17.98, 21.89), (15.99, 21.55), (14.05, 20.99), (12.19, 20.22), (10.42, 19.24), (8.78, 18.07), (7.27, 16.73)];
const PHONE_OFF_UPPER_STROKE: &[(f32, f32)] = &[(4.76, 13.58), (3.78, 11.81), (3.01, 9.95), (2.45, 8.01), (2.11, 6.02), (2.0, 4.0), (2.02, 3.74), (2.07, 3.48), (2.15, 3.23), (2.27, 3.0), (2.41, 2.78), (2.59, 2.59), (2.78, 2.41), (3.0, 2.27), (3.23, 2.15), (3.48, 2.07), (3.74, 2.02), (4.0, 2.0), (7.0, 2.0), (7.26, 2.02), (7.52, 2.07), (7.77, 2.15), (8.0, 2.27), (8.22, 2.41), (8.41, 2.59), (8.59, 2.78), (8.73, 3.0), (8.85, 3.23), (8.93, 3.48), (8.98, 3.74), (9.0, 4.0), (9.0, 7.0), (8.99, 7.23), (8.95, 7.46), (8.88, 7.68), (8.79, 7.89), (8.67, 8.1), (8.54, 8.28), (8.38, 8.45), (8.2, 8.6), (7.73, 8.95), (7.64, 9.03), (7.55, 9.13), (7.48, 9.23), (7.43, 9.34), (7.38, 9.46), (7.35, 9.58), (7.34, 9.7), (7.34, 9.83), (7.36, 9.95), (7.39, 10.07), (7.44, 10.18), (7.56, 10.42), (7.68, 10.66)];


/// Filled Lucide 1.70 `phone-off` icon, copied from the web client's
/// hang-up button (`<PhoneOff fill="currentColor" />` in ControlsBar).
/// The handset halves are filled triangles sampled from the SVG arcs, then
/// stroked, and the slash is drawn with round caps.
fn paint_phone_off(painter: &egui::Painter, center: egui::Pos2, s: f32, color: egui::Color32) {
    let pt = |x: f32, y: f32| egui::pos2(center.x + (x - 12.0) * s, center.y + (y - 12.0) * s);
    let mut mesh = egui::Mesh::default();
    for tris in [PHONE_OFF_LOWER_FILL, PHONE_OFF_UPPER_FILL] {
        for tri in tris {
            let base = mesh.vertices.len() as u32;
            for &(x, y) in tri {
                mesh.colored_vertex(pt(x, y), color);
            }
            mesh.add_triangle(base, base + 1, base + 2);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    let stroke = egui::Stroke::new((2.0 * s).max(1.25), color);
    for outline in [PHONE_OFF_LOWER_STROKE, PHONE_OFF_UPPER_STROKE] {
        let points: Vec<egui::Pos2> = outline.iter().map(|&(x, y)| pt(x, y)).collect();
        painter.add(egui::Shape::line(points, stroke));
    }
    let (a, b) = (pt(22.0, 2.0), pt(2.0, 22.0));
    painter.line_segment([a, b], stroke);
    let cap = (stroke.width * 0.5).max(0.6);
    painter.circle_filled(a, cap, color);
    painter.circle_filled(b, cap, color);
}

/// Draw a 24x24 Lucide icon (the icon set of the Sharkord web UI) centered at
/// `center`, scaled to `size` pixels. The line icons match Lucide's outline
/// set; `PhoneOff` uses the exact filled Lucide 1.70 shape the web hang-up
/// button renders.
fn paint_call_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    icon: CallIcon,
    color: egui::Color32,
) {
    let s = size / 24.0;
    let p = |x: f32, y: f32| egui::pos2(center.x + (x - 12.0) * s, center.y + (y - 12.0) * s);
    let stroke = egui::Stroke::new((2.0 * s).max(1.25), color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    let closed = |pts: &[(f32, f32)]| {
        let v: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::closed_line(v, stroke));
    };
    let poly = |pts: &[(f32, f32)]| {
        let v: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::line(v, stroke));
    };
    let circle_arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, steps: usize| {
        let v: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(v, stroke));
    };
    let rrect = |x: f32, y: f32, w: f32, h: f32, r: f32| {
        painter.rect_stroke(
            egui::Rect::from_min_max(p(x, y), p(x + w, y + h)),
            r * s,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    let slash = || line((2.6, 2.6), (21.4, 21.4));
    let mic = || {
        rrect(9.0, 2.0, 6.0, 13.0, 3.0);
        line((19.0, 10.0), (19.0, 12.0));
        line((5.0, 10.0), (5.0, 12.0));
        circle_arc(12.0, 12.0, 7.0, 0.0, std::f32::consts::PI, 14);
        line((12.0, 19.0), (12.0, 22.0));
    };
    let headphones = || {
        circle_arc(
            12.0,
            12.5,
            9.0,
            std::f32::consts::PI,
            std::f32::consts::TAU,
            16,
        );
        line((3.0, 12.5), (3.0, 14.0));
        line((21.0, 12.5), (21.0, 14.0));
        rrect(3.0, 14.0, 5.0, 7.0, 2.0);
        rrect(16.0, 14.0, 5.0, 7.0, 2.0);
    };
    let video = || {
        rrect(2.0, 6.0, 14.0, 12.0, 2.0);
        closed(&[(16.0, 10.5), (21.6, 7.2), (21.6, 16.8), (16.0, 13.5)]);
    };
    let monitor = || {
        rrect(2.0, 3.0, 20.0, 14.0, 2.0);
        line((8.0, 21.0), (16.0, 21.0));
        line((12.0, 17.0), (12.0, 21.0));
    };
    match icon {
        CallIcon::Mic => mic(),
        CallIcon::MicOff => {
            mic();
            slash();
        }
        CallIcon::Headphones => headphones(),
        CallIcon::HeadphonesOff => {
            headphones();
            slash();
        }
        CallIcon::Video => video(),
        CallIcon::VideoOff => {
            video();
            slash();
        }
        CallIcon::Monitor => monitor(),
        CallIcon::MonitorOff => {
            monitor();
            slash();
        }
        CallIcon::PhoneOff => paint_phone_off(painter, center, s, color),
        CallIcon::Speaker => {
            closed(&[
                (11.0, 4.6),
                (6.2, 7.8),
                (3.0, 7.8),
                (3.0, 16.2),
                (6.2, 16.2),
                (11.0, 19.4),
            ]);
            circle_arc(14.0, 12.0, 4.6, -0.72, 0.72, 10);
            circle_arc(14.5, 12.0, 8.6, -0.78, 0.78, 16);
        }
        CallIcon::AudioLines => {
            for (x, top, bottom) in [
                (2.5, 10.0, 14.0),
                (6.5, 6.0, 18.0),
                (10.5, 3.0, 21.0),
                (14.5, 7.0, 17.0),
                (18.5, 5.0, 19.0),
                (21.5, 10.0, 14.0),
            ] {
                painter.line_segment(
                    [p(x, top), p(x, bottom)],
                    egui::Stroke::new((2.2 * s).max(1.3), color),
                );
            }
        }
        CallIcon::Gear => {
            circle_arc(12.0, 12.0, 3.0, 0.0, std::f32::consts::TAU, 20);
            circle_arc(12.0, 12.0, 6.6, 0.0, std::f32::consts::TAU, 28);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0
                    + std::f32::consts::FRAC_PI_8;
                line(
                    (12.0 + 6.6 * a.cos(), 12.0 + 6.6 * a.sin()),
                    (12.0 + 9.6 * a.cos(), 12.0 + 9.6 * a.sin()),
                );
            }
        }
        CallIcon::Search => {
            circle_arc(11.0, 11.0, 7.0, 0.0, std::f32::consts::TAU, 24);
            line((16.2, 16.2), (21.0, 21.0));
        }
        CallIcon::PanelRight => {
            rrect(3.0, 3.0, 18.0, 18.0, 2.0);
            line((15.0, 3.0), (15.0, 21.0));
        }
        CallIcon::Activity => {
            poly(&[
                (22.0, 12.0),
                (18.0, 12.0),
                (15.0, 21.0),
                (9.0, 3.0),
                (6.0, 12.0),
                (2.0, 12.0),
            ]);
        }
        CallIcon::MessageSquare => {
            rrect(3.5, 4.0, 17.0, 13.0, 2.5);
            line((8.0, 17.0), (7.0, 21.0));
            line((7.0, 21.0), (12.5, 17.0));
            line((7.0, 9.0), (17.0, 9.0));
            line((7.0, 12.5), (14.0, 12.5));
        }
        CallIcon::SpeakerOff => {
            closed(&[
                (11.0, 4.6),
                (6.2, 7.8),
                (3.0, 7.8),
                (3.0, 16.2),
                (6.2, 16.2),
                (11.0, 19.4),
            ]);
            line((15.0, 9.0), (21.0, 15.0));
            line((21.0, 9.0), (15.0, 15.0));
        }
        CallIcon::Smile => {
            circle_arc(12.0, 12.0, 9.0, 0.0, std::f32::consts::TAU, 28);
            painter.circle_filled(p(8.5, 9.5), (1.1 * s).max(1.0), color);
            painter.circle_filled(p(15.5, 9.5), (1.1 * s).max(1.0), color);
            circle_arc(12.0, 12.0, 4.6, 0.35, std::f32::consts::PI - 0.35, 12);
        }
        CallIcon::Plus => {
            line((12.0, 5.0), (12.0, 19.0));
            line((5.0, 12.0), (19.0, 12.0));
        }
        CallIcon::MusicNote => {
            circle_arc(6.0, 18.0, 3.0, 0.0, std::f32::consts::TAU, 18);
            circle_arc(18.0, 16.0, 3.0, 0.0, std::f32::consts::TAU, 18);
            line((9.0, 18.0), (9.0, 5.0));
            line((9.0, 5.0), (21.0, 3.0));
            line((21.0, 3.0), (21.0, 16.0));
        }
        CallIcon::Tv => {
            rrect(2.0, 7.0, 20.0, 14.0, 2.0);
            poly(&[(17.0, 2.0), (12.0, 7.0), (7.0, 2.0)]);
        }
    }
}

/// 30x28 icon button in the voice call header (web client style).
fn voice_header_button(
    ui: &mut egui::Ui,
    icon: CallIcon,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), egui::Sense::click());
    let hovered = resp.hovered();
    if active || hovered {
        ui.painter().rect_filled(rect, 5.0, WEB_HOVER);
    }
    paint_call_icon(
        ui.painter(),
        rect.center(),
        16.0,
        icon,
        if active || hovered {
            WEB_TEXT
        } else {
            WEB_MUTED
        },
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

fn plugin_topbar_buttons(
    ui: &mut egui::Ui,
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) {
    if !has_permission(&state.permissions, "USE_PLUGINS") {
        state.plugin_ui.close();
        return;
    }
    let vc = state.local_voice_channel;
    let plugin_ui = &mut state.plugin_ui;
    crate::plugins::topbar_buttons(ui, plugin_ui, vc, cmd_tx, |ui, icon, active, tip| {
        voice_header_button(ui, icon, active, tip)
    });
}

/// 32x32 icon button in the floating call bar (web client style). When
/// `active` is set the button gets the web client's tinted active look
/// (red for muted audio, green for camera, blue for screen sharing).
fn call_bar_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: &str,
    icon: CallIcon,
    active: Option<egui::Color32>,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let resp = ui
        .interact(rect, ui.id().with(("voice_call_btn", id)), sense)
        .on_hover_text(tooltip);
    let hovered = enabled && resp.hovered();
    let (fill, icon_color) = if !enabled {
        match active {
            Some(color) => (tint(color, 26), tint(color, 140)),
            None => (egui::Color32::TRANSPARENT, WEB_MUTED),
        }
    } else {
        match active {
            Some(color) => (tint(color, if hovered { 77 } else { 51 }), color),
            None => (
                if hovered { WEB_HOVER } else { egui::Color32::TRANSPARENT },
                WEB_TEXT,
            ),
        }
    };
    if fill != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 5.0, fill);
    }
    paint_call_icon(ui.painter(), rect.center(), 16.0, icon, icon_color);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}

/// 32x32 quick button in the sidebar voice panel (camera / screen share),
/// styled like the web sidebar: dark secondary fill, tinted when active.
fn voice_side_button(
    ui: &mut egui::Ui,
    icon: CallIcon,
    active: bool,
    active_color: egui::Color32,
    tooltip: &str,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::click());
    let hovered = resp.hovered();
    let bg = if active {
        tint(active_color, if hovered { 64 } else { 38 })
    } else if hovered {
        egui::Color32::from_rgb(52, 52, 52)
    } else {
        WEB_SECONDARY
    };
    ui.painter().rect_filled(rect, 6.0, bg);
    let color = if active {
        active_color
    } else if hovered {
        WEB_TEXT
    } else {
        WEB_MUTED
    };
    paint_call_icon(ui.painter(), rect.center(), 16.0, icon, color);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip).clicked()
}

/// Outline "disconnect" button with a phone-off icon, like the web sidebar.
fn voice_disconnect_button(ui: &mut egui::Ui, label: &str) -> bool {
    let w = (48.0 + label.chars().count() as f32 * 7.8).max(96.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 32.0), egui::Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();
    let fill = if hovered { white_alpha(26) } else { white_alpha(12) };
    painter.rect_filled(rect, 8.0, fill);
    painter.rect_stroke(
        rect,
        8.0,
        egui::Stroke::new(1.0, white_alpha(38)),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    paint_call_icon(
        painter,
        egui::pos2(rect.left() + 17.0, cy),
        14.0,
        CallIcon::PhoneOff,
        WEB_TEXT,
    );
    painter.text(
        egui::pos2(rect.left() + 29.0, cy),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        WEB_TEXT,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tr!("Afbryd opkaldet", "Disconnect call")).clicked()
}

fn paint_voice_badge(
    painter: &egui::Painter,
    center: egui::Pos2,
    kind: VoiceBadge,
    color: egui::Color32,
    crossed: bool,
) {
    let icon = match (kind, crossed) {
        (VoiceBadge::Mic, false) => CallIcon::Mic,
        (VoiceBadge::Mic, true) => CallIcon::MicOff,
        (VoiceBadge::Headphones, false) => CallIcon::Headphones,
        (VoiceBadge::Headphones, true) => CallIcon::HeadphonesOff,
        (VoiceBadge::Monitor, false) => CallIcon::Monitor,
        (VoiceBadge::Monitor, true) => CallIcon::MonitorOff,
        (VoiceBadge::Camera, false) => CallIcon::Video,
        (VoiceBadge::Camera, true) => CallIcon::VideoOff,
        (VoiceBadge::Volume, _) => CallIcon::SpeakerOff,
    };
    paint_call_icon(painter, center, 15.0, icon, color);
}

/// Voice channel row like the web UI: green audio bars when joined, speaker
/// otherwise, with the call duration right-aligned.
fn voice_channel_row(
    ui: &mut egui::Ui,
    selected: bool,
    joined: bool,
    name: &str,
    elapsed: Option<&str>,
    unread: u64,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 6.0, SEL_BG);
    } else if resp.hovered() {
        painter.rect_filled(rect, 6.0, HOVER);
    }
    // Web client: a joined channel is green with an audio-bars icon; other
    // channels show the muted speaker icon.
    let color = if joined {
        WEB_GREEN
    } else if selected {
        WHITE
    } else {
        MUTED
    };
    let icon_center = egui::pos2(rect.left() + 15.0, rect.center().y);
    if joined {
        paint_call_icon(painter, icon_center, 15.0, CallIcon::AudioLines, color);
    } else {
        paint_speaker_icon(painter, icon_center, color);
    }
    let time_w = elapsed
        .map(|t| t.chars().count() as f32 * 7.2 + 10.0)
        .unwrap_or(0.0);
    let unread_label = if unread > 99 {
        "99+".to_string()
    } else {
        unread.to_string()
    };
    let unread_w = if unread > 0 {
        let label_chars = unread_label.chars().count() as f32;
        let w = (label_chars * 6.4 + 10.0).max(18.0);
        let badge = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - 8.0 - time_w - w,
                rect.center().y - 9.0,
            ),
            egui::vec2(w, 18.0),
        );
        painter.rect_filled(badge, 9.0, BLURPLE);
        painter.text(
            badge.center(),
            egui::Align2::CENTER_CENTER,
            &unread_label,
            egui::FontId::proportional(10.5),
            WHITE,
        );
        w + 6.0
    } else {
        0.0
    };
    let max_chars =
        ((rect.width() - 30.0 - time_w - unread_w - 8.0) / 7.4).max(4.0) as usize;
    painter.text(
        egui::pos2(rect.left() + 30.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        truncate_chars(name, max_chars),
        egui::FontId::proportional(14.0),
        color,
    );
    if let Some(t) = elapsed {
        painter.text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            t,
            egui::FontId::proportional(12.0),
            if joined { WEB_GREEN } else { MUTED },
        );
    }
    resp
}

/// Join a voice channel right away with the mute choices made before joining,
/// and show the call view.
fn join_voice_now(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    channel_id: i64,
) {
    state.confirm_move_call = None;
    state.error = None;
    state.voice_view = Some(channel_id);
    // Already in this channel, or a join for it is on the way: a second click
    // (for example the second half of a double-click) must not join twice.
    if state.local_voice_channel == Some(channel_id) || state.joining_voice_to(channel_id) {
        return;
    }
    state.joining_voice = Some((channel_id, Instant::now()));
    let _ = cmd_tx.send(UiCommand::JoinVoice {
        channel_id,
        mic_muted: state.pending_mic_muted,
        sound_muted: state.pending_sound_muted,
    });
}

/// Join a voice channel from a click. When the own user is already in a call
/// on another tab or device, ask first because joining here ends that call.
fn request_join_voice(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    channel_id: i64,
) {
    // In this channel, or already joining it from here: another click (or the
    // second click of a double-click) only makes sure the call view is shown.
    if state.local_voice_channel == Some(channel_id) || state.joining_voice_to(channel_id) {
        state.voice_view = Some(channel_id);
        return;
    }
    if state.local_voice_channel.is_none() {
        if let Some(elsewhere) = state.own_voice_channel() {
            state.confirm_move_call = Some(MoveCallPrompt {
                target_channel_id: channel_id,
                elsewhere_channel_id: elsewhere,
            });
            state.confirm_move_call_at = Instant::now();
            return;
        }
    }
    join_voice_now(state, cmd_tx, channel_id);
}

/// The user accepted "move call here": join the target channel.
fn confirm_move_call(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) {
    if let Some(prompt) = state.confirm_move_call.take() {
        join_voice_now(state, cmd_tx, prompt.target_channel_id);
    }
}

/// The user dismissed "move call here": stay where they are.
fn cancel_move_call(state: &mut SessionState) {
    state.confirm_move_call = None;
}

fn channel_row(
    ui: &mut egui::Ui,
    state: &mut SessionState,
    channel: &Channel,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
) {
    if channel.is_text() {
        let unread = state.unread.get(&channel.id).copied().unwrap_or(0).max(0) as u64;
        let selected = state.selected_channel == Some(channel.id) && state.voice_view.is_none();
        let resp = sidebar_row(
            ui,
            selected,
            unread > 0,
            "#",
            &channel.name,
            Some(unread),
        )
        .on_hover_text(format!("#{}", channel.name));
        if resp.clicked() && !selected {
            state.voice_view = None;
            state.switch_draft_to(channel.id);
            state.select_channel(channel.id);
            state.editing = None;
            state.emoji_picker_for = None;
            state.reply_target = None;
            state.thread_open = None;
            state.thread_input.clear();
            state.thread_loading = false;
            state.scroll_to_message = None;
            state.confirm_delete_message = None;
            state.confirm_move_call = None;
            state.pinned_messages = None;
            state.input_focus = true;
            state.error = None;
            let _ = cmd_tx.send(UiCommand::SelectChannel {
                channel_id: channel.id,
            });
        }
    } else if channel.is_voice() {
        let joined = state.local_voice_channel == Some(channel.id);
        let selected = state.voice_view == Some(channel.id)
            || state.selected_channel == Some(channel.id);
        let members: Vec<(i64, String, egui::Color32, bool, bool, bool, bool, bool)> = state
            .voice_members(channel.id)
            .into_iter()
            .map(|(user_id, st)| {
                (
                    user_id,
                    state.user_name(user_id),
                    user_profile_color(state, user_id),
                    st.mic_muted,
                    st.server_muted,
                    st.sound_muted,
                    st.webcam_enabled,
                    st.sharing_screen,
                )
            })
            .collect();
        let elapsed = if joined || !members.is_empty() {
            state.voice_elapsed(channel.id)
        } else {
            None
        };
        let unread = state.unread.get(&channel.id).copied().unwrap_or(0).max(0) as u64;
        let resp = voice_channel_row(
            ui,
            selected,
            joined,
            &channel.name,
            elapsed.as_deref(),
            unread,
        )
        .on_hover_text(if joined {
            tr!("Du er i denne stemmekanal", "You are in this voice channel")
        } else {
            tr!("Klik for at deltage", "Click to join")
        });
        // A single click joins. The second release of a double-click counts as
        // a click too; the join guard ignores the repeat.
        if resp.clicked() {
            if joined {
                state.voice_view = Some(channel.id);
            } else {
                request_join_voice(state, cmd_tx, channel.id);
            }
        }
        for (
            id,
            name,
            color,
            mic_muted,
            server_muted,
            sound_muted,
            webcam_enabled,
            sharing_screen,
        ) in members
        {
            let clickable = !state.is_deleted_user(id);
            let sense = if clickable {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let (rect, row_resp) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), sense);
            if row_resp.hovered() {
                ui.painter().rect_filled(rect, 4.0, HOVER);
            }
            let painter = ui.painter();
            let tex = state
                .users
                .iter()
                .find(|u| u.id == id)
                .and_then(|u| images::user_avatar_url(&state.base_url, u))
                .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
            let avatar_bg = if row_resp.hovered() { HOVER } else { SIDEBAR };
            images::paint_avatar(
                painter,
                egui::pos2(rect.left() + 22.0, rect.center().y),
                8.0,
                &name,
                color,
                true,
                false,
                tex,
                avatar_bg,
            );
            painter.text(
                egui::pos2(rect.left() + 36.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                truncate_chars(&name, 16),
                egui::FontId::proportional(13.5),
                if id == state.own_user_id {
                    TEXT_SOFT
                } else {
                    MUTED
                },
            );
            let locally_muted = state.local_voice_channel == Some(channel.id)
                && id != state.own_user_id
                && state
                    .prefs
                    .user_volumes
                    .get(&id.to_string())
                    .is_some_and(|v| *v <= 0.001);
            let mut badges: Vec<(VoiceBadge, egui::Color32, bool)> = Vec::new();
            if locally_muted {
                badges.push((VoiceBadge::Volume, RED, true));
            }
            badges.push((
                VoiceBadge::Mic,
                if mic_muted {
                    if server_muted {
                        egui::Color32::from_rgb(249, 115, 22)
                    } else {
                        RED
                    }
                } else {
                    VOICE_ON
                },
                mic_muted,
            ));
            badges.push((
                VoiceBadge::Headphones,
                if sound_muted { RED } else { VOICE_ON },
                sound_muted,
            ));
            if webcam_enabled {
                badges.push((
                    VoiceBadge::Camera,
                    egui::Color32::from_rgb(59, 130, 246),
                    false,
                ));
            }
            if sharing_screen {
                badges.push((VoiceBadge::Monitor, SHARE_PURPLE, false));
            }
            let mut cx = rect.right() - 15.0;
            for (kind, col, crossed) in badges.iter().rev() {
                paint_voice_badge(
                    painter,
                    egui::pos2(cx, rect.center().y),
                    *kind,
                    *col,
                    *crossed,
                );
                cx -= 17.0;
            }
            let mut tip = Vec::new();
            tip.push(if mic_muted && server_muted {
                tr!("Dæmpet af en moderator", "Muted by a moderator")
            } else if mic_muted {
                tr!("Mikrofon slået fra", "Microphone muted")
            } else {
                tr!("Mikrofonen er slået til", "Microphone unmuted")
            });
            if locally_muted {
                tip.push(tr!("Lyd slået fra lokalt", "Muted locally"));
            }
            tip.push(if sound_muted {
                tr!("Lyd slået fra", "Sound muted")
            } else {
                tr!("Lyd slået til", "Sound unmuted")
            });
            if sharing_screen {
                tip.push(tr!("Deler skærm", "Sharing screen"));
            }
            if webcam_enabled {
                tip.push(tr!("Kamera slået til", "Camera on"));
            }
            if clickable {
                tip.push(tr!("Vis profil", "View profile"));
            }
            let tip = tip.join(" · ");
            let row_resp = row_resp.on_hover_text(tip);
            if clickable {
                if row_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if row_resp.clicked() {
                    let pos = egui::pos2(rect.right() + 8.0, rect.bottom());
                    open_user_popover(state, id, pos, egui::Align2::LEFT_BOTTOM);
                }
            }
        }
    }
}

/// Discord-style "Del din skærm" dialog: choose a whole monitor or one window.
fn render_share_picker(
    ctx: &egui::Context,
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) -> Option<Prefs> {
    if !state.share_picker_open {
        // Release decoded preview frames once the dialog is closed.
        state.share_previews.clear();
        return None;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.share_picker_open = false;
        return None;
    }
    // Keep the list of apps for screen audio fresh while the dialog is open.
    let apps_old = state
        .share_audio_apps_at
        .map_or(true, |t| t.elapsed() > std::time::Duration::from_secs(3));
    if apps_old {
        state.share_audio_apps = crate::screen_audio::list_audio_apps();
        state.share_audio_apps_at = Some(Instant::now());
        if let Some(pid) = state.share_audio_pid {
            if !state.share_audio_apps.iter().any(|a| a.pid == pid) {
                state.share_audio_pid = None;
            }
        }
    }
    let mut close = false;
    let mut share_now = false;
    let mut chosen: Option<CaptureTarget> = state.share_selected;
    let mut tab = state.share_tab;
    let mut prefs_changed = false;

    // Fit small screens instead of using a size larger than the display.
    let dialog_w = 780.0_f32.min((ctx.content_rect().width() - 40.0).max(360.0));
    let dialog_h = 660.0_f32.min((ctx.content_rect().height() - 40.0).max(300.0));
    egui::Window::new("share_picker")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .fixed_size([dialog_w, dialog_h])
        .frame(
            egui::Frame::NONE
                .fill(SIDEBAR)
                .corner_radius(12.0)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .inner_margin(egui::Margin::symmetric(20, 18)),
        )
        .show(ctx, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(tr!("Del din skærm", "Share your screen"))
                        .strong()
                        .size(18.0)
                        .color(TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if close_x_button(ui) {
                        close = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(tr!("Vælg hvilken skærm eller hvilket program du vil dele.", "Choose which screen or application to share."))
                    .color(MUTED)
                    .size(12.5),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                for (i, label) in [tr!("Hele skærmen", "Entire screen"), tr!("Programmer", "Applications")].iter().enumerate() {
                    let selected = tab == i;
                    let btn = egui::Button::new(
                        egui::RichText::new(*label)
                            .color(if selected { WHITE } else { MUTED })
                            .strong()
                            .size(13.0),
                    )
                    .fill(if selected { BLURPLE } else { CARD });
                    if ui.add(btn).clicked() {
                        tab = i;
                    }
                }
            });
            ui.add_space(12.0);
            let targets: Vec<CaptureTargetInfo> = state
                .share_targets
                .iter()
                .filter(|t| match t.target {
                    CaptureTarget::Monitor(_) => tab == 0,
                    CaptureTarget::Window(_) => tab == 1,
                })
                .cloned()
                .collect();
            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
            egui::ScrollArea::vertical()
                .max_height(310.0)
                .auto_shrink([false, false])
                .scroll_bar_visibility(
                    egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                )
                .show(ui, |ui| {
                    if targets.is_empty() {
                        ui.add_space(30.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(if tab == 1 {
                                    tr!("Ingen åbne programmer fundet. Åbn det program, du vil dele, og prøv igen.", "No open applications found. Open the application you want to share and try again.")
                                } else {
                                    tr!("Ingen skærme fundet.", "No screens found.")
                                })
                                .color(MUTED),
                            );
                        });
                        return;
                    }
                    let spacing = 12.0;
                    let card_w = ((ui.available_width() - spacing - 8.0) / 2.0).max(180.0);
                    let thumb_h = (card_w * 9.0 / 16.0).round();
                    let card_h = thumb_h + 46.0;
                    for row in targets.chunks(2) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            for info in row {
                                let selected = chosen == Some(info.target);
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(card_w, card_h),
                                    egui::Sense::click(),
                                );
                                let painter = ui.painter();
                                let bg = if selected {
                                    SEL_BG
                                } else if resp.hovered() {
                                    HOVER
                                } else {
                                    CARD_DARK
                                };
                                painter.rect_filled(rect, 8.0, bg);
                                if selected {
                                    painter.rect_stroke(
                                        rect,
                                        8.0,
                                        egui::Stroke::new(2.0, BLURPLE),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                let thumb_rect = egui::Rect::from_min_size(
                                    rect.min + egui::vec2(6.0, 6.0),
                                    egui::vec2(card_w - 12.0, thumb_h - 6.0),
                                );
                                painter.rect_filled(
                                    thumb_rect,
                                    6.0,
                                    egui::Color32::from_rgb(20, 21, 23),
                                );
                                if let Some(fr) =
                                    state.share_previews.get_mut(&info.target.key())
                                {
                                    if let Some(tex) = ensure_voice_texture(
                                        ui.ctx(),
                                        &format!("preview-{}", info.target.key()),
                                        fr,
                                    ) {
                                        painter.image(
                                            tex,
                                            thumb_rect,
                                            egui::Rect::from_min_max(
                                                egui::pos2(0.0, 0.0),
                                                egui::pos2(1.0, 1.0),
                                            ),
                                            egui::Color32::WHITE,
                                        );
                                    }
                                } else {
                                    let letter = info
                                        .title
                                        .chars()
                                        .next()
                                        .and_then(|c| c.to_uppercase().next())
                                        .unwrap_or('?')
                                        .to_string();
                                    painter.text(
                                        thumb_rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        letter,
                                        egui::FontId::proportional(30.0),
                                        egui::Color32::from_rgb(90, 94, 102),
                                    );
                                }
                                painter.text(
                                    egui::pos2(
                                        rect.left() + 10.0,
                                        rect.top() + thumb_h + 4.0,
                                    ),
                                    egui::Align2::LEFT_TOP,
                                    truncate_chars(&info.title, 30),
                                    egui::FontId::proportional(13.5),
                                    TEXT,
                                );
                                painter.text(
                                    egui::pos2(
                                        rect.left() + 10.0,
                                        rect.top() + thumb_h + 22.0,
                                    ),
                                    egui::Align2::LEFT_TOP,
                                    truncate_chars(&info.subtitle, 34),
                                    egui::FontId::proportional(11.0),
                                    MUTED,
                                );
                                if selected {
                                    let check = egui::pos2(
                                        thumb_rect.right() - 14.0,
                                        thumb_rect.top() + 14.0,
                                    );
                                    painter.circle_filled(check, 10.0, BLURPLE);
                                    painter.text(
                                        check,
                                        egui::Align2::CENTER_CENTER,
                                        "✓",
                                        egui::FontId::proportional(13.0),
                                        WHITE,
                                    );
                                }
                                if resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    chosen = Some(info.target);
                                }
                            }
                        });
                        ui.add_space(spacing);
                    }
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tr!("Skærmlyd:", "Screen audio:")).color(MUTED).size(12.0));
                if !state.prefs.share_system_audio {
                    ui.label(
                        egui::RichText::new(tr!("slået fra i Enheder", "off in Devices"))
                            .color(MUTED)
                            .size(12.0),
                    );
                } else {
                    let selected = state
                        .share_audio_pid
                        .and_then(|pid| {
                            state
                                .share_audio_apps
                                .iter()
                                .find(|a| a.pid == pid)
                                .map(|a| a.name.clone())
                        })
                        .unwrap_or_else(|| tr!("Hele systemet", "Entire system").to_string());
                    let apps: Vec<(u32, String)> = state
                        .share_audio_apps
                        .iter()
                        .map(|a| (a.pid, a.name.clone()))
                        .collect();
                    crate::widgets::with_combo_style(ui, |ui| { egui::ComboBox::from_id_salt("share-audio-source")
                        .selected_text(selected)
                        .width(210.0)
                        .show_ui(ui, |ui| { crate::widgets::style_combo_popup(ui);
                            ui.selectable_value(&mut state.share_audio_pid, None, tr!("Hele systemet", "Entire system"));
                            for (pid, name) in apps {
                                ui.selectable_value(&mut state.share_audio_pid, Some(pid), name);
                            }
                        }) })
                        .response
                        .on_hover_text(
                            tr!("Al systemlyd undtagen Sharkord. Vælg et spil eller en app for kun at dele dens lyd.", "All system audio except Sharkord. Choose a game or app to share only its audio."),
                        );
                }
            });
            ui.horizontal_wrapped(|ui| {
                prefs_changed |= screen_quality_controls(ui, &mut state.prefs, "share");
            });
            if prefs_changed {
                state.screen_quality = screen_quality_from_prefs(&state.prefs);
            }
            let (line, _) = ui
                .allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
            ui.painter().rect_filled(line, 0.0, BORDER);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let chosen_label = match chosen {
                    Some(t) => tr_fmt!(
                        "Valgt: {}", "Selected: {}",
                        state
                            .share_targets
                            .iter()
                            .find(|i| i.target == t)
                            .map(|i| i.title.clone())
                            .unwrap_or_default()
                    ),
                    None => tr!("Vælg en skærm eller et program", "Choose a screen or application").to_string(),
                };
                ui.label(
                    egui::RichText::new(chosen_label)
                        .color(MUTED)
                        .size(12.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            chosen.is_some(),
                            egui::Button::new(
                                egui::RichText::new(tr!("Del", "Share")).color(WHITE).strong(),
                            )
                            .fill(BLURPLE)
                            .min_size(egui::vec2(88.0, 34.0)),
                        )
                        .clicked()
                    {
                        share_now = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(tr!("Annuller", "Cancel")).color(TEXT))
                                .fill(CARD)
                                .min_size(egui::vec2(88.0, 34.0)),
                        )
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        });

    if share_now {
        if let Some(target) = chosen {
            state.capture_target = target;
            state.error = None;
            let _ = cmd_tx.send(UiCommand::ToggleScreenShare {
                audio_pid: state.share_audio_pid,
                audio_enabled: state.prefs.share_system_audio,
                quality: state.screen_quality,
                target,
                codec: crate::video_codec::VideoCodec::from_pref(&state.prefs.screen_codec),
            });
            state.share_picker_open = false;
        }
    } else if close {
        state.share_picker_open = false;
    }
    state.share_tab = tab;
    state.share_selected = chosen;
    if prefs_changed {
        Some(state.prefs.clone())
    } else {
        None
    }
}

/// Toggle own webcam; shared by the call bar and the sidebar quick buttons.
fn toggle_my_camera(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) {
    state.error = None;
    let _ = cmd_tx.send(UiCommand::ToggleCamera {
        webcam_id: state.prefs.webcam_id.clone(),
        width: state.prefs.webcam_width,
        height: state.prefs.webcam_height,
        fps: state.prefs.webcam_fps,
    });
}

/// Open the share picker, or stop an active screen share.
fn toggle_my_screen_share(
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    sharing: bool,
) {
    state.error = None;
    if sharing {
        let _ = cmd_tx.send(UiCommand::ToggleScreenShare {
            audio_pid: state.share_audio_pid,
            audio_enabled: state.prefs.share_system_audio,
            quality: state.screen_quality,
            target: state.capture_target,
            codec: crate::video_codec::VideoCodec::from_pref(&state.prefs.screen_codec),
        });
    } else {
        open_share_picker(state);
    }
}

fn render_voice_view(
    ui: &mut egui::Ui,
    state: &mut SessionState,
    channel_id: i64,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
) {
    let joined = state.local_voice_channel == Some(channel_id);
    let own_user_id = state.own_user_id;
    let own_state = state
        .voice_users
        .get(&channel_id)
        .and_then(|m| m.get(&own_user_id))
        .cloned()
        .unwrap_or_default();
    let mut members: Vec<(i64, String, egui::Color32, bool, bool, bool, bool, bool)> = state
        .voice_members(channel_id)
        .into_iter()
        .map(|(id, st)| {
            (
                id,
                state.user_name(id),
                user_profile_color(state, id),
                st.mic_muted,
                st.server_muted,
                st.sound_muted,
                st.webcam_enabled,
                st.sharing_screen,
            )
        })
        .collect();
    let total_members = members.len();
    let mut frames = std::mem::take(&mut state.voice_frames);
    // Like the web client, only hide non-video participants when somebody is
    // actually sharing video; otherwise the whole call would go blank.
    let has_any_video = members.iter().any(|m| m.6 || m.7) || !frames.is_empty();
    if state.prefs.hide_non_video_participants && has_any_video {
        members.retain(|m| m.6 || m.7);
    }
    let mut frame_keys: Vec<String> = frames.keys().cloned().collect();
    if state.prefs.hide_own_screen_share {
        frame_keys.retain(|k| k != "own-screen");
    }
    frame_keys.sort_by_key(|k| {
        if k == "own-screen" {
            0
        } else if k == "own-camera" {
            1
        } else if k.starts_with("screen:") {
            2
        } else {
            3
        }
    });
    let frame_labels: HashMap<String, String> = frame_keys
        .iter()
        .map(|k| {
            let label = if k == "own-screen" {
                tr!("Din skærm", "Your screen").to_string()
            } else if k == "own-camera" {
                tr!("Dit kamera", "Your camera").to_string()
            } else if let Some(rest) = k.strip_prefix("screen:") {
                tr_fmt!("Skærm: {}", "Screen: {}", state.user_name(rest.parse().unwrap_or(0)))
            } else if let Some(rest) = k.strip_prefix("video:") {
                tr_fmt!("Kamera: {}", "Camera: {}", state.user_name(rest.parse().unwrap_or(0)))
            } else {
                k.clone()
            };
            (k.clone(), label)
        })
        .collect();

    let mut update: Option<(bool, bool)> = None;
    let mut toggle_cam = false;
    let mut leave = false;
    // Web-style background for the whole call view.
    let full_area = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full_area, 0.0, WEB_BG);
    // Pointer activity decides whether the floating controls stay visible
    // when "Always show voice controls" is turned off.
    let now = ui.input(|i| i.time);
    let pointer = ui.input(|i| i.pointer.hover_pos());
    if ui.input(|i| i.pointer.any_down()) || pointer != state.voice_controls_pointer {
        state.voice_controls_pointer = pointer;
        state.voice_controls_last_active = now;
    }
    let hide_idle = joined
        && !state.prefs.always_show_voice_controls
        && now - state.voice_controls_last_active > 3.0
        && !pointer
            .map_or(false, |p| p.y >= full_area.bottom() - 70.0 && full_area.contains(p));
    if joined {
        // Floating call bar, like the web client: icon-only controls in a
        // compact centred bar with a red hang-up button at the right end.
        egui::Panel::bottom("voice_controls")
            .resizable(false)
            .exact_size(70.0)
            .frame(egui::Frame::NONE.fill(WEB_BG))
            .show(ui, |ui| {
                if hide_idle {
                    return;
                }
                let strip = ui.available_rect_before_wrap();
                // Controls card, then a separate red hang-up button to its
                // right, like the web client's call bar.
                let reactions_enabled =
                    has_permission(&state.permissions, "SEND_VOICE_REACTION");
                let bar_w = 6.0
                    + 32.0
                    + 8.0
                    + 32.0
                    + 8.0
                    + 2.0
                    + 8.0
                    + 32.0
                    + 8.0
                    + 32.0
                    + 6.0
                    + if reactions_enabled {
                        8.0 + 2.0 + 8.0 + 32.0
                    } else {
                        0.0
                    };
                let hang_w = 44.0;
                let gap = 8.0;
                let total_w = bar_w + gap + hang_w;
                let bar_h = 46.0;
                let bar = egui::Rect::from_min_size(
                    egui::pos2(
                        (strip.center().x - total_w / 2.0).round(),
                        (strip.center().y - bar_h / 2.0).round(),
                    ),
                    egui::vec2(bar_w, bar_h),
                );
                let painter = ui.painter().clone();
                painter.rect_filled(bar, 6.0, WEB_CARD);
                painter.rect_stroke(
                    bar,
                    6.0,
                    egui::Stroke::new(1.0, WEB_BORDER),
                    egui::StrokeKind::Inside,
                );
                let by = bar.top() + (bar_h - 32.0) / 2.0;
                let mut x = bar.left() + 6.0;

                // Microphone (red when muted). Clicking it while deafened
                // also turns the sound back on; only a moderator mute locks it.
                let mic_rect =
                    egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(32.0, 32.0));
                let (mic_enabled, mic_tip) = mic_button_policy(
                    own_state.mic_muted,
                    own_state.sound_muted,
                    own_state.server_muted,
                );
                if call_bar_button(
                    ui,
                    mic_rect,
                    "mic",
                    if own_state.mic_muted {
                        CallIcon::MicOff
                    } else {
                        CallIcon::Mic
                    },
                    if own_state.mic_muted {
                        Some(WEB_ACTIVE_RED)
                    } else {
                        None
                    },
                    mic_enabled,
                    mic_tip,
                ) {
                    if let Some(next) = toggle_mic_state(
                        own_state.mic_muted,
                        own_state.sound_muted,
                        own_state.server_muted,
                        &mut state.deafen_restores_mic,
                        &state.prefs,
                    ) {
                        update = Some(next);
                    }
                }
                x += 32.0 + 8.0;

                // Headphones / sound (red when deafened).
                let sound_rect =
                    egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(32.0, 32.0));
                if call_bar_button(
                    ui,
                    sound_rect,
                    "sound",
                    if own_state.sound_muted {
                        CallIcon::HeadphonesOff
                    } else {
                        CallIcon::Headphones
                    },
                    if own_state.sound_muted {
                        Some(WEB_ACTIVE_RED)
                    } else {
                        None
                    },
                    true,
                    if own_state.sound_muted {
                        tr!("Slå lyden til", "Unmute sound")
                    } else {
                        tr!("Slå lyden fra", "Mute sound")
                    },
                ) {
                    update = Some(toggle_sound_state(
                        own_state.mic_muted,
                        own_state.sound_muted,
                        own_state.server_muted,
                        &mut state.deafen_restores_mic,
                        &state.prefs,
                    ));
                }
                x += 32.0 + 8.0;

                // Divider between the audio and the video controls.
                painter.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(2.0, 32.0)),
                    0.0,
                    WEB_BORDER,
                );
                x += 2.0 + 8.0;

                // Camera (green when on).
                let cam_rect =
                    egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(32.0, 32.0));
                if call_bar_button(
                    ui,
                    cam_rect,
                    "camera",
                    if own_state.webcam_enabled {
                        CallIcon::Video
                    } else {
                        CallIcon::VideoOff
                    },
                    if own_state.webcam_enabled {
                        Some(WEB_GREEN)
                    } else {
                        None
                    },
                    true,
                    if own_state.webcam_enabled {
                        tr!("Slå kameraet fra", "Turn camera off")
                    } else {
                        tr!("Slå kameraet til", "Turn camera on")
                    },
                ) {
                    toggle_cam = true;
                }
                x += 32.0 + 8.0;

                // Screen share (blue while sharing).
                let screen_rect =
                    egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(32.0, 32.0));
                if call_bar_button(
                    ui,
                    screen_rect,
                    "screen",
                    if own_state.sharing_screen {
                        CallIcon::MonitorOff
                    } else {
                        CallIcon::Monitor
                    },
                    if own_state.sharing_screen {
                        Some(WEB_ACTIVE_BLUE)
                    } else {
                        None
                    },
                    true,
                    if own_state.sharing_screen {
                        tr!("Stop skærmdelingen", "Stop screen sharing")
                    } else {
                        tr!("Vælg skærm eller program at dele", "Choose screen or application to share")
                    },
                ) {
                    toggle_my_screen_share(state, cmd_tx, own_state.sharing_screen);
                }

                // Reactions, like the web client's call bar (connected users
                // with SEND_VOICE_REACTION only).
                if reactions_enabled {
                    x += 32.0 + 8.0;
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(2.0, 32.0)),
                        0.0,
                        WEB_BORDER,
                    );
                    x += 2.0 + 8.0;
                    let react_rect =
                        egui::Rect::from_min_size(egui::pos2(x, by), egui::vec2(32.0, 32.0));
                    if call_bar_button(
                        ui,
                        react_rect,
                        "voice_reactions",
                        CallIcon::Smile,
                        None,
                        true,
                        if state.voice_reaction_picker_open {
                            tr!("Luk stemmereaktioner", "Close voice reactions")
                        } else {
                            tr!("Send en stemmereaktion", "Send a voice reaction")
                        },
                    ) {
                        state.voice_reaction_full_open = false;
                        state.voice_reaction_picker_open = !state.voice_reaction_picker_open;
                        state.voice_options_open = false;
                        state.audio_controls_open = false;
                    }
                    state.voice_reaction_anchor = Some(react_rect);
                }

                // Separate red hang-up button, as tall as the controls card.
                let hang_rect = egui::Rect::from_min_size(
                    egui::pos2(bar.right() + gap, bar.top()),
                    egui::vec2(hang_w, bar_h),
                );
                let hang_resp = ui
                    .interact(
                        hang_rect,
                        ui.id().with("voice_call_btn_hangup"),
                        egui::Sense::click(),
                    )
                    .on_hover_text(tr!("Afbryd opkaldet", "Disconnect call"));
                let hang_fill = if hang_resp.hovered() {
                    WEB_RED_HOVER
                } else {
                    WEB_RED
                };
                painter.rect_filled(hang_rect, 4.0, hang_fill);
                painter.rect_stroke(
                    hang_rect,
                    4.0,
                    egui::Stroke::new(1.0, WEB_BORDER),
                    egui::StrokeKind::Inside,
                );
                paint_call_icon(
                    &painter,
                    hang_rect.center(),
                    16.0,
                    CallIcon::PhoneOff,
                    egui::Color32::from_rgb(255, 255, 255),
                );
                if hang_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if hang_resp.clicked() {
                    leave = true;
                }
            });
    }

    // Call stage, like the web client: dark background, a 12 px gutter and
    // bordered cards; a lone participant is a small avatar in the centre.
    let mut pending_popover: Option<(i64, egui::Pos2)> = None;
    let mut reaction_centers: HashMap<i64, egui::Pos2> = HashMap::new();
    egui::Frame::NONE
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            if let Some(err) = state.error.clone() {
                egui::Frame::NONE
                    .fill(RED_BG)
                    .corner_radius(6.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.colored_label(egui::Color32::from_rgb(248, 160, 160), err);
                    });
                ui.add_space(6.0);
            }
            let inner_w = ui.available_width().max(60.0);
            let reserve = if joined { 0.0 } else { 110.0 };
            let inner_h = (ui.available_height() - reserve).max(60.0);
            if !frame_keys.is_empty() {
                let n = frame_keys.len() as f32;
                let spacing = 12.0;
                // Each card has 10 px padding top and bottom, a label line and
                // spacing around the image (~56 px in total).
                let chrome = 56.0;
                let max_h = ((inner_h - n * chrome - (n - 1.0) * spacing) / n).max(80.0);
                // Never let the cards paint over the control bar.
                let clip = ui.max_rect().intersect(ui.clip_rect());
                ui.set_clip_rect(clip);
                for key in &frame_keys {
                    let Some(fr) = frames.get_mut(key) else {
                        continue;
                    };
                    let label = frame_labels.get(key).cloned().unwrap_or_default();
                    let aspect = fr.width as f32 / fr.height.max(1) as f32;
                    let card_w = inner_w;
                    let mut h = (card_w - 20.0) / aspect;
                    if h > max_h {
                        h = max_h;
                    }
                    let w = (h * aspect).min(card_w - 20.0);
                    let frame_card = egui::Frame::NONE
                        .fill(WEB_CARD)
                        .stroke(egui::Stroke::new(1.0, WEB_BORDER))
                        .corner_radius(6.0)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.set_width(card_w - 20.0);
                            ui.label(egui::RichText::new(label).color(WEB_MUTED).size(12.0));
                            ui.add_space(4.0);
                            ui.vertical_centered(|ui| {
                                if let Some(tex_id) = ensure_voice_texture(ui.ctx(), key, fr) {
                                    ui.add(
                                        egui::Image::new(egui::load::SizedTexture::new(
                                            tex_id,
                                            egui::vec2(w, h),
                                        ))
                                        .corner_radius(4.0),
                                    );
                                }
                            });
                        });
                    let card_user = if key == "own-screen" || key == "own-camera" {
                        Some(state.own_user_id)
                    } else {
                        key.strip_prefix("screen:")
                            .or_else(|| key.strip_prefix("video:"))
                            .and_then(|rest| rest.parse::<i64>().ok())
                    };
                    if let Some(uid) = card_user {
                        reaction_centers.insert(uid, frame_card.response.rect.center());
                    }
                    ui.add_space(spacing);
                }
            } else if members.is_empty() {
                let empty_text = if total_members == 0 {
                    tr!("Ingen i stemmekanalen endnu.", "Nobody is in the voice channel yet.")
                } else {
                    tr!("Ingen deltagere deler video.", "No participants are sharing video.")
                };
                egui::Frame::NONE
                    .fill(WEB_CARD)
                    .stroke(egui::Stroke::new(1.0, WEB_BORDER))
                    .corner_radius(6.0)
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(inner_w, inner_h));
                        ui.vertical_centered(|ui| {
                            ui.add_space(((inner_h - 20.0) / 2.0).max(0.0));
                            ui.label(egui::RichText::new(empty_text).color(WEB_MUTED));
                        });
                    });
            } else {
                let count = members.len();
                let cols = if count <= 1 {
                    1
                } else if count <= 4 {
                    2
                } else {
                    3
                };
                let rows = (count + cols - 1) / cols;
                let spacing = 12.0;
                let tile_w =
                    ((inner_w - spacing * (cols as f32 - 1.0)) / cols as f32).max(120.0);
                let tile_h =
                    ((inner_h - spacing * (rows as f32 - 1.0)) / rows as f32).max(120.0);
                let avatar_radius = if count == 1 {
                    32.0
                } else if count <= 4 {
                    26.0
                } else {
                    20.0
                };
                egui::Grid::new("voice_tiles")
                    .spacing([spacing, spacing])
                    .num_columns(cols)
                    .show(ui, |ui| {
                        for (
                            i,
                            (
                                id,
                                name,
                                color,
                                mic_muted,
                                server_muted,
                                sound_muted,
                                webcam_enabled,
                                sharing_screen,
                            ),
                        ) in members.iter().enumerate()
                        {
                            let banner_url = if state.prefs.display_user_banners {
                                state
                                    .users
                                    .iter()
                                    .find(|u| u.id == *id)
                                    .and_then(|u| images::user_banner_url(&state.base_url, u))
                            } else {
                                None
                            };
                            let tile = egui::Frame::NONE
                                .fill(WEB_CARD)
                                .stroke(egui::Stroke::new(1.0, WEB_BORDER))
                                .corner_radius(6.0)
                                .show(ui, |ui| {
                                    ui.set_min_size(egui::vec2(tile_w, tile_h));
                                    if let Some(url) = banner_url {
                                        if let Some(tex) = images.texture(ui.ctx(), cmd_tx, &url) {
                                            let rect = egui::Rect::from_min_size(
                                                ui.max_rect().min,
                                                egui::vec2(tile_w, tile_h),
                                            );
                                            ui.painter().image(
                                                tex,
                                                rect,
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                egui::Color32::from_rgba_unmultiplied(
                                                    255, 255, 255, 170,
                                                ),
                                            );
                                            ui.painter().rect_filled(
                                                rect,
                                                5.0,
                                                egui::Color32::from_rgba_unmultiplied(
                                                    10, 10, 10, 90,
                                                ),
                                            );
                                        }
                                    }
                                    let top =
                                        ((tile_h - (avatar_radius * 2.0 + 6.0)) / 2.0).max(0.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(tile_w, tile_h),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(top);
                                            let tex = state
                                                .users
                                                .iter()
                                                .find(|u| u.id == *id)
                                                .and_then(|u| {
                                                    images::user_avatar_url(&state.base_url, u)
                                                })
                                                .and_then(|url| {
                                                    images.texture(ui.ctx(), cmd_tx, &url)
                                                });
                                            let _ = avatar_tex(
                                                ui,
                                                name,
                                                Some(*color),
                                                avatar_radius,
                                                true,
                                                tex,
                                            );
                                        },
                                    );
                                });
                            reaction_centers.insert(*id, tile.response.rect.center());
                            // Bottom-left status badges and name, like the web voice card.
                            {
                                let rect = tile.response.rect;
                                let clip_painter = ui.painter().with_clip_rect(rect);
                                let mut bx = rect.left() + 10.0;
                                let by = rect.bottom() - 12.0;
                                let mut badges: Vec<(VoiceBadge, egui::Color32, bool)> =
                                    Vec::new();
                                if *sound_muted {
                                    badges.push((VoiceBadge::Headphones, RED, true));
                                } else if *mic_muted {
                                    badges.push((
                                        VoiceBadge::Mic,
                                        if *server_muted {
                                            egui::Color32::from_rgb(251, 146, 60)
                                        } else {
                                            RED
                                        },
                                        true,
                                    ));
                                }
                                if *webcam_enabled {
                                    badges.push((
                                        VoiceBadge::Camera,
                                        egui::Color32::from_rgb(190, 190, 195),
                                        false,
                                    ));
                                }
                                if *sharing_screen {
                                    badges.push((VoiceBadge::Monitor, SHARE_PURPLE, false));
                                }
                                for (kind, col, crossed) in &badges {
                                    paint_voice_badge(
                                        &clip_painter,
                                        egui::pos2(bx + 6.0, by),
                                        *kind,
                                        *col,
                                        *crossed,
                                    );
                                    bx += 16.0;
                                }
                                if bx > rect.left() + 10.0 {
                                    bx += 2.0;
                                }
                                let max_w = (rect.right() - 8.0 - bx).max(0.0);
                                if max_w > 12.0 {
                                    let max_chars = ((max_w / 6.2).floor() as usize).max(1);
                                    clip_painter.text(
                                        egui::pos2(bx, by),
                                        egui::Align2::LEFT_CENTER,
                                        truncate_chars(name, max_chars),
                                        egui::FontId::proportional(11.5),
                                        WEB_TEXT,
                                    );
                                }
                            }
                            let mut tip = vec![name.clone()];
                            if *id == own_user_id {
                                tip.push(tr!("dig", "you").to_string());
                            }
                            if *mic_muted {
                                tip.push(if *server_muted {
                                    tr!("dæmpet af en moderator", "muted by a moderator")
                                        .to_string()
                                } else {
                                    tr!("mikrofon fra", "mic off").to_string()
                                });
                            }
                            if *sound_muted {
                                tip.push(tr!("lyd fra", "sound off").to_string());
                            }
                            if *webcam_enabled {
                                tip.push(tr!("kamera til", "camera on").to_string());
                            }
                            if *sharing_screen {
                                tip.push(tr!("deler skærm", "sharing screen").to_string());
                            }
                            let tip = tip.join(" · ");
                            if !state.is_deleted_user(*id) {
                                let resp = ui
                                    .interact(
                                        tile.response.rect,
                                        ui.id().with(("voice_tile", *id)),
                                        egui::Sense::click(),
                                    )
                                    .on_hover_text(tip);
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if resp.clicked() {
                                    pending_popover = Some((
                                        *id,
                                        egui::pos2(
                                            tile.response.rect.left(),
                                            tile.response.rect.top(),
                                        ),
                                    ));
                                }
                            }
                            if (i + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
            }
        });
    if let Some((id, pos)) = pending_popover {
        open_user_popover(state, id, pos, egui::Align2::LEFT_TOP);
    }
    // Floating voice reactions over the reacting user's card (web: 2.6 s rise).
    if !state.voice_reactions.is_empty() {
        state
            .voice_reactions
            .retain(|r| r.started.elapsed() < Duration::from_millis(2600));
        if !state.voice_reactions.is_empty() {
            ui.ctx().request_repaint();
        }
        let stage_center = full_area.center();
        let clip_painter = ui.painter().with_clip_rect(full_area);
        let mut per_user_slot: HashMap<i64, usize> = HashMap::new();
        for burst in &state.voice_reactions {
            let t = burst.started.elapsed().as_secs_f32().min(2.6);
            let slot = {
                let entry = per_user_slot.entry(burst.user_id).or_insert(0);
                let s = *entry;
                *entry += 1;
                s
            };
            let base = reaction_centers
                .get(&burst.user_id)
                .copied()
                .unwrap_or(stage_center);
            let drift = (((burst.user_id * 37) % 41) as f32 - 20.0) * (t / 2.6);
            let dx = drift + slot as f32 * 26.0;
            let rise = 14.0 + t * 34.0 + slot as f32 * 8.0;
            let alpha = if t < 1.9 {
                1.0
            } else {
                ((2.6 - t) / 0.7).clamp(0.0, 1.0)
            };
            let pop = if t < 0.16 {
                0.65 + 0.35 * (t / 0.16)
            } else {
                1.0
            };
            let pos = egui::pos2(base.x + dx, base.y - rise);
            let color = egui::Color32::from_rgba_unmultiplied(255, 255, 255, (alpha * 255.0) as u8);
            let tex = reaction_emoji_texture(state, images, ui.ctx(), cmd_tx, &burst.emoji);
            if let Some(tex) = tex {
                let side = 38.0 * pop;
                clip_painter.image(
                    tex,
                    egui::Rect::from_center_size(pos, egui::vec2(side, side)),
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::from_white_alpha((alpha * 255.0) as u8),
                );
            } else {
                clip_painter.text(
                    pos,
                    egui::Align2::CENTER_CENTER,
                    emoji_display(&burst.emoji),
                    egui::FontId::proportional(38.0 * pop),
                    color,
                );
            }
        }
    }
    state.voice_frames = frames;
    render_voice_popups(ui.ctx(), state, channel_id, cmd_tx, images);

    if !joined {
        ui.add_space(6.0);
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(tr!("Forbinder til stemmekanalen...", "Connecting to the voice channel...")).color(WEB_MUTED),
            );
            ui.add_space(4.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(tr!("Deltag i stemmekanalen", "Join voice channel")).color(WHITE),
                    )
                    .fill(BLURPLE),
                )
                .on_hover_text(tr!("Prøv at deltage igen", "Try joining again"))
                .clicked()
            {
                request_join_voice(state, cmd_tx, channel_id);
            }
            let mut pending_mic = state.pending_mic_muted;
            let mut pending_sound = state.pending_sound_muted;
            let mut restore_mic = state.deafen_restores_mic;
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(if pending_mic {
                            tr!("Mikrofon fra", "Microphone off")
                        } else {
                            tr!("Mikrofon til", "Microphone on")
                        })
                        .fill(if pending_mic { RED_BG } else { CARD }),
                    )
                    .on_hover_text(if pending_mic && pending_sound {
                        tr!(
                            "Slå mikrofon og lyd til",
                            "Unmute microphone and sound"
                        )
                    } else {
                        tr!("Vælg om din mikrofon skal være slået fra, når du deltager", "Choose whether your microphone is muted when you join")
                    })
                    .clicked()
                {
                    if let Some(next) = toggle_mic_state(
                        pending_mic,
                        pending_sound,
                        false,
                        &mut restore_mic,
                        &state.prefs,
                    ) {
                        pending_mic = next.0;
                        pending_sound = next.1;
                    }
                }
                if ui
                    .add(
                        egui::Button::new(if pending_sound {
                            tr!("Lyd fra", "Sound off")
                        } else {
                            tr!("Lyd til", "Sound on")
                        })
                        .fill(if pending_sound { RED_BG } else { CARD }),
                    )
                    .on_hover_text(tr!("Vælg om du vil høre lyd, når du deltager", "Choose whether you hear sound when you join"))
                    .clicked()
                {
                    let (mic, sound) = toggle_sound_state(
                        pending_mic,
                        pending_sound,
                        false,
                        &mut restore_mic,
                        &state.prefs,
                    );
                    pending_mic = mic;
                    pending_sound = sound;
                }
            });
            state.pending_mic_muted = pending_mic;
            state.pending_sound_muted = pending_sound;
            state.deafen_restores_mic = restore_mic;
        });
    }
    if let Some((mic_muted, sound_muted)) = update {
        state.pending_mic_muted = mic_muted;
        state.pending_sound_muted = sound_muted;
        let _ = cmd_tx.send(UiCommand::UpdateVoiceState {
            channel_id,
            mic_muted,
            sound_muted,
            webcam_enabled: own_state.webcam_enabled,
            sharing_screen: own_state.sharing_screen,
        });
    }
    if toggle_cam {
        state.error = None;
        let _ = cmd_tx.send(UiCommand::ToggleCamera {
            webcam_id: state.prefs.webcam_id.clone(),
            width: state.prefs.webcam_width,
            height: state.prefs.webcam_height,
            fps: state.prefs.webcam_fps,
        });
    }
    if leave {
        let _ = cmd_tx.send(UiCommand::LeaveVoice);
    }
}

/// Floating popover panel under a voice header icon (web client style).
/// Returns the popup rect and true when Escape or a click outside closed it.
fn voice_popover_area(
    ctx: &egui::Context,
    id: &str,
    anchor: Option<egui::Rect>,
    width: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let screen = ctx.content_rect();
    let fallback =
        egui::Rect::from_min_size(egui::pos2(screen.right() - 60.0, 48.0), egui::Vec2::ZERO);
    let anchor = anchor.unwrap_or(fallback);
    let mut pos = egui::pos2(anchor.right() + 4.0 - width, anchor.bottom() + 6.0);
    pos.x = pos.x.clamp(
        screen.left() + 8.0,
        (screen.right() - width - 8.0).max(screen.left() + 8.0),
    );
    pos.y = pos
        .y
        .min((screen.bottom() - 60.0).max(screen.top() + 8.0));
    let area = egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(WEB_CARD)
                .stroke(egui::Stroke::new(1.0_f32, WEB_BORDER))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(width - 32.0);
                    add(ui);
                });
        });
    let rect = area.response.rect;
    let pointer = ctx.input(|i| i.pointer.interact_pos());
    let clicked = ctx.input(|i| i.pointer.any_click());
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    escape || (clicked && pointer.map_or(true, |p| !rect.contains(p) && !anchor.contains(p)))
}

fn render_voice_popups(
    ctx: &egui::Context,
    state: &mut SessionState,
    channel_id: i64,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
) {
    if state.voice_reaction_picker_open {
        let anchor = state.voice_reaction_anchor;
        let screen = ctx.content_rect();
        let (pos, pivot) = match anchor {
            Some(r) => (
                egui::pos2(
                    r.center().x.clamp(screen.left() + 210.0, screen.right() - 210.0),
                    r.top() - 10.0,
                ),
                egui::Align2::CENTER_BOTTOM,
            ),
            None => (
                egui::pos2(screen.center().x, screen.bottom() - 84.0),
                egui::Align2::CENTER_BOTTOM,
            ),
        };
        let mut send_reaction: Option<String> = None;
        let mut open_full = false;
        let area = egui::Area::new(egui::Id::new("voice_reaction_popover"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(WEB_CARD)
                    .stroke(egui::Stroke::new(1.0, WEB_BORDER))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for code in [
                                "sparkling_heart",
                                "+1",
                                "tada",
                                "clap",
                                "smile",
                                "open_mouth",
                                "cry",
                                "thinking",
                                "-1",
                            ] {
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(32.0, 32.0),
                                    egui::Sense::click(),
                                );
                                if resp.hovered() {
                                    ui.painter().rect_filled(rect, 5.0, HOVER);
                                    ui.ctx()
                                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                let tex = reaction_emoji_texture(
                                    state,
                                    images,
                                    ctx,
                                    cmd_tx,
                                    code,
                                );
                                if let Some(tex) = tex {
                                    ui.painter().image(
                                        tex,
                                        egui::Rect::from_center_size(
                                            rect.center(),
                                            egui::vec2(22.0, 22.0),
                                        ),
                                        egui::Rect::from_min_max(
                                            egui::pos2(0.0, 0.0),
                                            egui::pos2(1.0, 1.0),
                                        ),
                                        egui::Color32::WHITE,
                                    );
                                } else {
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        emoji_display(code),
                                        egui::FontId::proportional(20.0),
                                        WEB_TEXT,
                                    );
                                }
                                if resp.on_hover_text(code).clicked() {
                                    send_reaction = Some(code.to_string());
                                }
                            }
                            let (vr, _) = ui.allocate_exact_size(
                                egui::vec2(10.0, 24.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(vr.center().x - 0.5, vr.top() + 4.0),
                                    egui::vec2(1.0, 16.0),
                                ),
                                0.0,
                                WEB_BORDER,
                            );
                            let (plus_rect, plus_resp) = ui.allocate_exact_size(
                                egui::vec2(32.0, 32.0),
                                egui::Sense::click(),
                            );
                            if plus_resp.hovered() {
                                ui.painter().rect_filled(plus_rect, 5.0, HOVER);
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            paint_call_icon(
                                ui.painter(),
                                plus_rect.center(),
                                14.0,
                                CallIcon::Plus,
                                if plus_resp.hovered() {
                                    WEB_TEXT
                                } else {
                                    WEB_MUTED
                                },
                            );
                            if plus_resp
                                .on_hover_text(tr!("Flere reaktioner", "More reactions"))
                                .clicked()
                            {
                                open_full = true;
                            }
                        });
                    });
            });
        let rect = area.response.rect;
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let clicked = ctx.input(|i| i.pointer.any_click());
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let closed = escape
            || (clicked
                && pointer.map_or(true, |p| {
                    !rect.contains(p) && !anchor.map_or(false, |a| a.contains(p))
                }));
        if let Some(emoji) = send_reaction {
            let _ = cmd_tx.send(UiCommand::SendVoiceReaction { emoji });
            state.voice_reaction_picker_open = false;
        }
        if open_full {
            state.voice_reaction_picker_open = false;
            state.voice_reaction_full_open = true;
            state.emoji_search.clear();
            state.emoji_ignore_outside_click = true;
            if state.emoji_category == 0 && state.recent_emojis.is_empty() {
                state.emoji_category = 1;
            }
        } else if closed {
            state.voice_reaction_picker_open = false;
        }
    }
    if state.voice_options_open {
        let anchor = state.voice_options_anchor;
        let closed = {
            let prefs = &mut state.prefs;
            voice_popover_area(ctx, "voice_options_popover", anchor, 320.0, |ui| {
                    ui.label(
                        egui::RichText::new(tr!("Stemmeindstillinger", "Voice settings"))
                            .strong()
                            .size(14.0)
                            .color(WEB_TEXT),
                    );
                    ui.add_space(12.0);
                    let options: [(&mut bool, &str); 4] = [
                        (
                            &mut prefs.hide_non_video_participants,
                            tr!("Skjul deltagere uden video", "Hide participants without video"),
                        ),
                        (
                            &mut prefs.display_user_banners,
                            tr!("Vis brugerbannere", "Show user banners"),
                        ),
                        (
                            &mut prefs.always_show_voice_controls,
                            tr!("Vis altid opkaldsknapper", "Always show call buttons"),
                        ),
                        (
                            &mut prefs.hide_own_screen_share,
                            tr!("Skjul egen skærmdeling", "Hide own screen share"),
                        ),
                    ];
                    let option_count = options.len();
                    for (index, (value, label)) in options.into_iter().enumerate() {
                        crate::widgets::switch_row(ui, label, value);
                        if index + 1 < option_count {
                            ui.add_space(12.0);
                        }
                    }
            })
        };
        if closed {
            state.voice_options_open = false;
        }
    }
    if state.audio_controls_open {
        let anchor = state.audio_controls_anchor;
        let remote: Vec<(i64, String, egui::Color32, Option<egui::TextureId>)> = state
            .voice_members(channel_id)
            .into_iter()
            .filter(|(id, _)| *id != state.own_user_id)
            .map(|(id, _)| {
                let name = state.user_name(id);
                let color = user_profile_color(state, id);
                let tex = state
                    .users
                    .iter()
                    .find(|u| u.id == id)
                    .and_then(|u| images::user_avatar_url(&state.base_url, u))
                    .and_then(|url| images.texture(ctx, cmd_tx, &url));
                (id, name, color, tex)
            })
            .collect();
        let mut changed: Vec<(i64, f32)> = Vec::new();
        let closed = {
            let prefs = &mut state.prefs;
            voice_popover_area(ctx, "audio_controls_popover", anchor, 320.0, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr!("Lydstyrke", "Volume"))
                            .strong()
                            .size(14.0)
                            .color(WEB_TEXT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(tr_fmt!(
                                "{} deltagere",
                                "{} participants",
                                remote.len()
                            ))
                            .size(11.0)
                            .color(WEB_MUTED),
                        );
                    });
                });
                ui.add_space(8.0);
                if remote.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        ui.label(
                            egui::RichText::new(tr!(
                                "Ingen andre deltagere i kanalen.",
                                "No other participants in the channel."
                            ))
                            .size(13.0)
                            .color(WEB_MUTED),
                        );
                        ui.add_space(12.0);
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("audio_controls_scroll")
                        .max_height(384.0)
                        .show(ui, |ui| {
                            for (user_id, name, color, tex) in &remote {
                                let key = user_id.to_string();
                                let mut volume = prefs
                                    .user_volumes
                                    .get(&key)
                                    .copied()
                                    .unwrap_or(1.0)
                                    .clamp(0.0, 2.0);
                                ui.add_space(5.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let total_w = ui.available_width();
                                    let name_w = (total_w
                                        - 24.0
                                        - 8.0
                                        - 12.0
                                        - 24.0
                                        - 8.0
                                        - 96.0
                                        - 8.0
                                        - 34.0)
                                        .max(40.0);
                                    let (avatar_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(24.0, 24.0),
                                        egui::Sense::hover(),
                                    );
                                    images::paint_avatar(
                                        ui.painter(),
                                        avatar_rect.center(),
                                        12.0,
                                        name,
                                        *color,
                                        true,
                                        false,
                                        *tex,
                                        WEB_CARD,
                                    );
                                    ui.add_space(8.0);
                                    let max_chars =
                                        ((name_w / 6.6).floor() as usize).clamp(4, 24);
                                    let (name_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(name_w, 24.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().text(
                                        egui::pos2(name_rect.left(), name_rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        truncate_chars(name, max_chars),
                                        egui::FontId::proportional(13.5),
                                        WEB_TEXT,
                                    );
                                    ui.add_space(12.0);
                                    let muted = volume <= 0.001;
                                    let (mute_rect, mute_resp) = ui.allocate_exact_size(
                                        egui::vec2(24.0, 24.0),
                                        egui::Sense::click(),
                                    );
                                    if mute_resp.hovered() {
                                        ui.painter().rect_filled(mute_rect, 5.0, HOVER);
                                        ui.ctx()
                                            .set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    paint_call_icon(
                                        ui.painter(),
                                        mute_rect.center(),
                                        15.0,
                                        if muted {
                                            CallIcon::SpeakerOff
                                        } else {
                                            CallIcon::Speaker
                                        },
                                        if muted { RED } else { WEB_TEXT },
                                    );
                                    let mute_clicked = mute_resp
                                        .on_hover_text(if muted {
                                            tr!("Slå lyd til igen", "Unmute")
                                        } else {
                                            tr!("Dæmp deltager", "Mute")
                                        })
                                        .clicked();
                                    ui.add_space(8.0);
                                    let mut vol_f32 = volume;
                                    let result = crate::widgets::slider(
                                        ui,
                                        96.0,
                                        true,
                                        &mut vol_f32,
                                        0.0,
                                        2.0,
                                        0.01,
                                    );
                                    let mut row_changed = result.changed;
                                    if result.changed {
                                        volume = vol_f32;
                                    }
                                    if mute_clicked {
                                        volume = if muted { 1.0 } else { 0.0 };
                                        row_changed = true;
                                    }
                                    if row_changed {
                                        if (volume - 1.0).abs() < 0.005 {
                                            prefs.user_volumes.remove(&key);
                                        } else {
                                            prefs.user_volumes.insert(key.clone(), volume);
                                        }
                                        changed.push((*user_id, volume));
                                    }
                                    ui.add_space(8.0);
                                    let (pct_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(34.0, 24.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().text(
                                        egui::pos2(pct_rect.right(), pct_rect.center().y),
                                        egui::Align2::RIGHT_CENTER,
                                        format!("{}%", (volume * 100.0).round() as i32),
                                        egui::FontId::proportional(11.0),
                                        WEB_MUTED,
                                    );
                                });
                                ui.add_space(5.0);
                            }
                        });
                }
            })
        };
        for (user_id, volume) in changed {
            let _ = cmd_tx.send(UiCommand::SetUserVolume { user_id, volume });
        }
        if closed {
            state.audio_controls_open = false;
        }
    }
}

/// Add Windows' own emoji and symbol fonts as fallback for egui's bundled
/// fonts, so emoji and symbols do not render as empty boxes.
fn install_system_fonts(ctx: &egui::Context) {
    let windir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"));
    let mut fonts = egui::FontDefinitions::default();
    let mut added = false;
    for (name, file) in [
        ("system-emoji", "seguiemj.ttf"),
        ("system-symbols", "seguisym.ttf"),
    ] {
        let path = windir.join("Fonts").join(file);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        fonts
            .font_data
            .insert(name.to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push(name.to_string());
        }
        added = true;
    }
    if added {
        ctx.set_fonts(fonts);
    }
}

fn parse_hex_color(hex: &str) -> Option<egui::Color32> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(egui::Color32::from_rgb(r, g, b))
    } else {
        None
    }
}

pub(crate) fn user_color(id: i64, profile_color: Option<&str>) -> egui::Color32 {
    if let Some(color) = profile_color.and_then(parse_hex_color) {
        let luminance = 0.299 * color.r() as f32 + 0.587 * color.g() as f32 + 0.114 * color.b() as f32;
        // Brug kun profilfarven hvis den er lys nok til at være synlig på mørk baggrund.
        if luminance > 55.0 {
            return color;
        }
    }
    let palette = [
        (88, 101, 242),
        (59, 165, 93),
        (202, 110, 70),
        (150, 90, 200),
        (60, 150, 190),
        (200, 160, 60),
        (190, 80, 120),
        (90, 160, 150),
    ];
    let (r, g, b) = palette[(id.unsigned_abs() as usize) % palette.len()];
    egui::Color32::from_rgb(r, g, b)
}

fn avatar(
    ui: &mut egui::Ui,
    name: &str,
    color: Option<egui::Color32>,
    radius: f32,
    online: bool,
) -> egui::Response {
    avatar_tex(ui, name, color, radius, online, None)
}

fn avatar_tex(
    ui: &mut egui::Ui,
    name: &str,
    color: Option<egui::Color32>,
    radius: f32,
    online: bool,
    tex: Option<egui::TextureId>,
) -> egui::Response {
    let size = egui::vec2(radius * 2.0 + 6.0, radius * 2.0 + 6.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let center = egui::pos2(rect.left() + radius + 1.0, rect.top() + radius + 1.0);
    images::paint_avatar(
        ui.painter(),
        center,
        radius,
        name,
        color.unwrap_or(egui::Color32::from_rgb(90, 100, 120)),
        online,
        radius >= 10.0,
        tex,
        egui::Color32::from_rgb(27, 29, 33),
    );
    resp
}

#[derive(Clone, Copy)]
enum UiIcon {
    Mic,
    Headphones,
    Gear,
}

/// Close button with a visible hover box; egui's built-in window close X has
/// no hover background, so all our windows use this one instead.
pub(crate) fn close_x_button(ui: &mut egui::Ui) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 22.0), egui::Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, 5.0, HOVER);
        painter.rect_stroke(
            rect,
            5.0,
            egui::Stroke::new(1.0, BORDER),
            egui::StrokeKind::Inside,
        );
    }
    let c = rect.center();
    let half = 4.5;
    let stroke = egui::Stroke::new(1.6, if hovered { WHITE } else { MUTED });
    painter.line_segment(
        [egui::pos2(c.x - half, c.y - half), egui::pos2(c.x + half, c.y + half)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(c.x + half, c.y - half), egui::pos2(c.x - half, c.y + half)],
        stroke,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tr!("Luk", "Close")).clicked()
}

/// Icon-only button used in the user popover, styled like Sharkord's ghost buttons.
fn popover_icon_button(
    ui: &mut egui::Ui,
    icon: crate::icons::LineIcon,
    tooltip: &str,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), egui::Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 5.0, HOVER);
    }
    crate::icons::paint_line_icon(
        ui.painter(),
        rect.center(),
        16.0,
        icon,
        if hovered { WHITE } else { TEXT_SOFT },
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip).clicked()
}

/// Small monochrome icon button, styled like Discord's bottom-left controls.
fn ui_icon_button(
    ui: &mut egui::Ui,
    icon: UiIcon,
    enabled: bool,
    alert: bool,
    tooltip: &str,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), sense);
    let hovered = enabled && resp.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, 4.0, HOVER);
    }
    let color = if alert {
        RED
    } else if !enabled {
        egui::Color32::from_rgb(95, 99, 106)
    } else if hovered {
        WHITE
    } else {
        TEXT_SOFT
    };
    let c = rect.center();
    let stroke = egui::Stroke::new(1.5, color);
    match icon {
        UiIcon::Mic => {
            painter.rect_stroke(
                egui::Rect::from_center_size(egui::pos2(c.x, c.y - 3.0), egui::vec2(6.5, 10.0)),
                3.25,
                stroke,
                egui::StrokeKind::Inside,
            );
            let mut pts = Vec::new();
            for i in 0..=12 {
                let t = std::f32::consts::PI * (i as f32 / 12.0);
                pts.push(egui::pos2(
                    c.x + 6.0 * t.cos(),
                    c.y - 1.0 + 6.0 * t.sin(),
                ));
            }
            painter.add(egui::Shape::line(pts, stroke));
            painter.line_segment([egui::pos2(c.x, c.y + 5.0), egui::pos2(c.x, c.y + 8.0)], stroke);
            painter.line_segment(
                [egui::pos2(c.x - 3.5, c.y + 8.0), egui::pos2(c.x + 3.5, c.y + 8.0)],
                stroke,
            );
            if alert {
                painter.line_segment(
                    [egui::pos2(c.x - 6.0, c.y - 8.0), egui::pos2(c.x + 6.0, c.y + 8.0)],
                    egui::Stroke::new(1.5, RED),
                );
            }
        }
        UiIcon::Headphones => {
            let mut pts = Vec::new();
            for i in 0..=16 {
                let a = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
                pts.push(egui::pos2(
                    c.x + 6.5 * a.cos(),
                    c.y + 3.0 + 6.5 * a.sin(),
                ));
            }
            painter.add(egui::Shape::line(pts, stroke));
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(c.x - 8.5, c.y - 0.5), egui::vec2(4.0, 7.0)),
                2.0,
                color,
            );
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(c.x + 4.5, c.y - 0.5), egui::vec2(4.0, 7.0)),
                2.0,
                color,
            );
            if alert {
                painter.line_segment(
                    [egui::pos2(c.x - 6.0, c.y - 8.0), egui::pos2(c.x + 6.0, c.y + 8.0)],
                    egui::Stroke::new(1.5, RED),
                );
            }
        }
        UiIcon::Gear => {
            painter.circle_stroke(c, 4.2, egui::Stroke::new(1.4, color));
            painter.circle_filled(c, 1.7, color);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                painter.line_segment(
                    [
                        egui::pos2(c.x + 4.2 * a.cos(), c.y + 4.2 * a.sin()),
                        egui::pos2(c.x + 6.4 * a.cos(), c.y + 6.4 * a.sin()),
                    ],
                    egui::Stroke::new(1.8, color),
                );
            }
        }
    }
    resp.on_hover_text(tooltip)
}

struct ReactionSummary {
    emoji: String,
    count: usize,
    reacted_by_me: bool,
}

fn aggregate_reactions(message: &Message, own_user_id: i64) -> Vec<ReactionSummary> {
    let mut list: Vec<ReactionSummary> = Vec::new();
    for reaction in &message.reactions {
        let Some(emoji) = reaction.get("emoji").and_then(Value::as_str) else {
            continue;
        };
        let user_id = reaction.get("userId").and_then(Value::as_i64);
        let mine = user_id == Some(own_user_id);
        if let Some(existing) = list.iter_mut().find(|r| r.emoji == emoji) {
            existing.count += 1;
            existing.reacted_by_me |= mine;
        } else {
            list.push(ReactionSummary {
                emoji: emoji.to_string(),
                count: 1,
                reacted_by_me: mine,
            });
        }
    }
    list
}

/// Picture for a reaction emoji, the same one the picker shows: a custom
/// server emoji wins over a native emoji with the same name, and a custom
/// emoji that is still loading or failed to load never turns into a native
/// glyph. Returns `None` when the caller must fall back to plain text.
fn reaction_emoji_texture(
    state: &SessionState,
    images: &mut ImageCache,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    code: &str,
) -> Option<egui::TextureId> {
    if let Some(emoji) = images::find_custom_emoji(state, code) {
        let url = images::emoji_file_url(&state.base_url, emoji)?;
        return images.texture(ctx, cmd_tx, &url);
    }
    let glyph = native_emoji_glyph(code)?;
    images.color_emoji_texture(ctx, &glyph)
}

/// Native (Unicode) emoji glyph for a reaction shortcode (like "+1" or "tada")
/// or an already native emoji from another client. Returns `None` for unknown
/// shortcodes and custom server emoji names, which have no native glyph.
fn native_emoji_glyph(code: &str) -> Option<String> {
    if code.is_empty() {
        return None;
    }
    if code.chars().any(|c| !c.is_ascii_graphic()) {
        return Some(code.to_string());
    }
    if let Some(glyph) = crate::emojis::glyph_for_shortcode(code) {
        return Some(glyph.to_string());
    }
    match code {
        "thumbsup" | "thumbs_up" => Some(
            crate::emojis::glyph_for_shortcode("+1")
                .unwrap_or("👍")
                .to_string(),
        ),
        "thumbsdown" | "thumbs_down" => Some(
            crate::emojis::glyph_for_shortcode("-1")
                .unwrap_or("👎")
                .to_string(),
        ),
        _ => None,
    }
}

/// Show standard Sharkord shortcodes (like "+1" or "tada") as emoji.
/// All GitHub/Discord shortcodes are in the emoji table; unknown codes fall
/// back to `:code:`.
fn emoji_display(code: &str) -> String {
    native_emoji_glyph(code).unwrap_or_else(|| format!(":{code}:"))
}

enum PickerItem {
    Native {
        shortcode: &'static str,
        glyph: &'static str,
    },
    Custom {
        name: String,
        url: Option<String>,
    },
}

/// Discord-style emoji picker used by both the composer and reactions:
/// search, categories, recent emojis and the server's custom emojis.
/// Returns (picked shortcode/name, close requested).
/// One 32x32 emoji button in the picker grid. Returns the shortcode/name
/// when clicked.
fn picker_item_button(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
    item: &PickerItem,
) -> Option<String> {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, WEB_HOVER);
    }
    let (tex, tip) = match item {
        PickerItem::Native { shortcode, glyph } => (
            images.color_emoji_texture(ctx, glyph),
            format!(":{shortcode}:"),
        ),
        PickerItem::Custom { name, url } => {
            let tex = url.as_ref().and_then(|u| images.texture(ctx, cmd_tx, u));
            (tex, format!(":{name}:"))
        }
    };
    if let Some(tex) = tex {
        let img_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(24.0, 24.0));
        ui.painter().image(
            tex,
            img_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    } else {
        let (text, size, color) = match item {
            PickerItem::Native { glyph, .. } => (*glyph, 20.0, TEXT),
            PickerItem::Custom { .. } => ("?", 16.0, MUTED),
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(size),
            color,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.on_hover_text(tip).clicked() {
        Some(match item {
            PickerItem::Native { shortcode, .. } => shortcode.to_string(),
            PickerItem::Custom { name, .. } => name.clone(),
        })
    } else {
        None
    }
}

/// Draw rows `row_range` of the 8-column emoji grid.
fn picker_rows(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
    items: &[PickerItem],
    row_range: std::ops::Range<usize>,
) -> Option<String> {
    let mut picked = None;
    for row in row_range {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            let start = row * 8;
            let end = ((row + 1) * 8).min(items.len());
            for item in &items[start..end] {
                if let Some(code) = picker_item_button(ui, ctx, cmd_tx, images, item) {
                    picked = Some(code);
                }
            }
        });
    }
    picked
}

/// Emojis shown for a non-search picker state: recent, one category, or
/// the server's custom emojis.
fn picker_category_items(
    category: usize,
    recent: &[String],
    custom: &[(String, Option<String>)],
) -> Vec<PickerItem> {
    let mut items = Vec::new();
    if category == crate::emojis::CUSTOM_CATEGORY {
        for (name, url) in custom {
            items.push(PickerItem::Custom {
                name: name.clone(),
                url: url.clone(),
            });
        }
    } else if category == 0 {
        for code in recent {
            if let Some(entry) = crate::emojis::entry_for_shortcode(code) {
                items.push(PickerItem::Native {
                    shortcode: entry.shortcode,
                    glyph: entry.glyph,
                });
            } else if let Some((name, url)) = custom.iter().find(|(n, _)| n == code) {
                items.push(PickerItem::Custom {
                    name: name.clone(),
                    url: url.clone(),
                });
            }
        }
    } else {
        for entry in crate::emojis::in_category(category) {
            items.push(PickerItem::Native {
                shortcode: entry.shortcode,
                glyph: entry.glyph,
            });
        }
    }
    items
}

fn emoji_picker_ui(
    ctx: &egui::Context,
    state: &mut SessionState,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
    id_salt: &str,
    pos: egui::Pos2,
    pivot: egui::Align2,
) -> (Option<String>, bool) {
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return (None, true);
    }
    let ignore_outside = state.emoji_ignore_outside_click;
    state.emoji_ignore_outside_click = false;
    let mut picked: Option<String> = None;
    let mut close = false;
    let mut search = state.emoji_search.clone();
    let mut category = state.emoji_category;
    let recent = state.recent_emojis.clone();
    let custom: Vec<(String, Option<String>)> = state
        .emojis
        .iter()
        .filter_map(|e| {
            let name = e.get("name").and_then(Value::as_str)?.to_string();
            let url = images::emoji_file_url(&state.base_url, e);
            Some((name, url))
        })
        .collect();

    const PICKER_W: f32 = 320.0;
    const PICKER_H: f32 = 400.0;
    let area = egui::Area::new(egui::Id::new(id_salt))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(WEB_CARD)
                .stroke(egui::Stroke::new(1.0, WEB_BORDER))
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.set_width(PICKER_W);
                    ui.set_min_height(PICKER_H);
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);

                    // Search field: web style, dark translucent fill and 8 px
                    // radius, with 12 px padding above the divider.
                    let search_id = egui::Id::new(("emoji_picker_search", id_salt));
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: 12,
                            right: 12,
                            top: 12,
                            bottom: 11,
                        })
                        .show(ui, |ui| {
                            egui::Frame::NONE
                                .fill(white_alpha(12))
                                .corner_radius(8.0)
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.add_sized(
                                        [ui.available_width(), 20.0],
                                        egui::TextEdit::singleline(&mut search)
                                            .id(search_id)
                                            .frame(egui::Frame::NONE)
                                            .hint_text(
                                                egui::RichText::new(tr!("Søg alle emojis...", "Search all emojis..."))
                                                    .color(WEB_MUTED),
                                            )
                                            .desired_width(f32::INFINITY)
                                            .text_color(WEB_TEXT),
                                    );
                                });
                        });
                    if ignore_outside {
                        ctx.memory_mut(|m| m.request_focus(search_id));
                    }
                    let (line, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 1.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(line, 0.0, WEB_BORDER);

                    let query = search.trim().to_lowercase();
                    let searching = !query.is_empty();
                    let mut items: Vec<PickerItem> = Vec::new();
                    let mut scroll_h = 220.0_f32;
                    let mut grid_label: Option<String> = None;
                    let mut custom_empty = false;

                    if searching {
                        for entry in crate::emojis::search(&query) {
                            items.push(PickerItem::Native {
                                shortcode: entry.shortcode,
                                glyph: entry.glyph,
                            });
                        }
                        for (name, url) in &custom {
                            if name.to_lowercase().contains(&query) {
                                items.push(PickerItem::Custom {
                                    name: name.clone(),
                                    url: url.clone(),
                                });
                            }
                        }
                        grid_label = Some(tr_fmt!("Søgeresultat ({})", "Search results ({})", items.len()));
                        scroll_h = PICKER_H - 60.0 - 30.0 - 8.0;
                    } else {
                        // Emoji / Server-emojis tabs, like the web picker.
                        let mut new_category: Option<usize> = None;
                        egui::Frame::NONE
                            .inner_margin(egui::Margin::symmetric(4, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let w = (ui.available_width() - 2.0) / 2.0;
                                for (label, is_custom_tab) in
                                    [("Emoji", false), (tr!("Server-emojis", "Server emojis"), true)]
                                {
                                    let active = is_custom_tab
                                        == (category == crate::emojis::CUSTOM_CATEGORY);
                                    let (rect, resp) = ui.allocate_exact_size(
                                        egui::vec2(w, 28.0),
                                        egui::Sense::click(),
                                    );
                                    let hovered = resp.hovered();
                                    if active || hovered {
                                        ui.painter().rect_filled(rect, 5.0, WEB_HOVER);
                                    }
                                    if active {
                                        ui.painter().rect_stroke(
                                            rect,
                                            5.0,
                                            egui::Stroke::new(1.0, WEB_BORDER),
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        label,
                                        egui::FontId::proportional(13.5),
                                        if active { WEB_TEXT } else { WEB_MUTED },
                                    );
                                    if hovered {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() && !active {
                                        new_category = Some(if is_custom_tab {
                                            crate::emojis::CUSTOM_CATEGORY
                                        } else if recent.is_empty() {
                                            1
                                        } else {
                                            0
                                        });
                                    }
                                }
                                });
                            });
                        if let Some(next) = new_category {
                            category = next;
                        }
                        let (line, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().rect_filled(line, 0.0, WEB_BORDER);
                        if category == crate::emojis::CUSTOM_CATEGORY {
                            items = picker_category_items(
                                crate::emojis::CUSTOM_CATEGORY,
                                &recent,
                                &custom,
                            );
                            if items.is_empty() {
                                custom_empty = true;
                            } else {
                                grid_label = Some(tr_fmt!("Serverens emojis ({})", "Server emojis ({})", items.len()));
                                scroll_h = PICKER_H - 60.0 - 37.0 - 30.0 - 8.0;
                            }
                        } else {
                            let mut picked_category: Option<usize> = None;
                            egui::Frame::NONE
                                .fill(white_alpha(8))
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    for (i, cat) in crate::emojis::CATEGORIES.iter().enumerate() {
                                        if i == 0 && recent.is_empty() {
                                            continue;
                                        }
                                        let selected = category == i;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(28.0, 28.0),
                                            egui::Sense::click(),
                                        );
                                        let hovered = resp.hovered();
                                        if selected || hovered {
                                            let bg = if selected {
                                                WEB_HOVER
                                            } else {
                                                white_alpha(10)
                                            };
                                            ui.painter().rect_filled(rect, 5.0, bg);
                                        }
                                        match images.color_emoji_texture(ctx, cat.icon) {
                                            Some(tex) => {
                                                let img_rect = egui::Rect::from_center_size(
                                                    rect.center(),
                                                    egui::vec2(18.0, 18.0),
                                                );
                                                ui.painter().image(
                                                    tex,
                                                    img_rect,
                                                    egui::Rect::from_min_max(
                                                        egui::pos2(0.0, 0.0),
                                                        egui::pos2(1.0, 1.0),
                                                    ),
                                                    egui::Color32::WHITE,
                                                );
                                            }
                                            None => {
                                                ui.painter().text(
                                                    rect.center(),
                                                    egui::Align2::CENTER_CENTER,
                                                    cat.icon,
                                                    egui::FontId::proportional(15.0),
                                                    TEXT,
                                                );
                                            }
                                        }
                                        if hovered {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if resp.on_hover_text(cat.label()).clicked() {
                                            picked_category = Some(i);
                                        }
                                    }
                                    });
                                });
                            if let Some(next) = picked_category {
                                category = next;
                            }
                            let (line, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 1.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(line, 0.0, WEB_BORDER);
                            let title = crate::emojis::CATEGORIES[category.min(8)].label();
                            let (label_rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 30.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().text(
                                egui::pos2(label_rect.left() + 12.0, label_rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                title,
                                egui::FontId::proportional(11.5),
                                WEB_MUTED,
                            );
                            items = picker_category_items(category, &recent, &custom);
                            scroll_h = PICKER_H - 60.0 - 37.0 - 45.0 - 30.0 - 8.0;
                        }
                    }
                    if custom_empty {
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), 303.0),
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.add_space(92.0);
                                ui.label(egui::RichText::new(":(").color(WEB_MUTED).size(28.0));
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(tr!("Ingen server-emojis endnu.", "No server emojis yet."))
                                        .color(WEB_MUTED)
                                        .size(13.0),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    egui::RichText::new(
                                        tr!("En serveradministrator kan uploade emojis.", "A server administrator can upload emojis."),
                                    )
                                    .color(WEB_MUTED)
                                    .size(11.5),
                                );
                            },
                        );
                    } else {
                        if let Some(title) = grid_label {
                            let (label_rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 30.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().text(
                                egui::pos2(label_rect.left() + 12.0, label_rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                title,
                                egui::FontId::proportional(11.5),
                                WEB_MUTED,
                            );
                        }
                        if items.is_empty() {
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), 128.0),
                                egui::Layout::top_down(egui::Align::Center),
                                |ui| {
                                    ui.add_space(48.0);
                                    ui.label(
                                        egui::RichText::new(tr!("Ingen emojis fundet.", "No emojis found."))
                                            .color(WEB_MUTED)
                                            .size(12.5),
                                    );
                                },
                            );
                        } else {
                            let row_count = (items.len() + 7) / 8;
                            ui.add_space(8.0);
                            if row_count <= 6 {
                                // Short lists: plain grid without a scrollbar,
                                // like the web picker.
                                if let Some(code) =
                                    picker_rows(ui, ctx, cmd_tx, images, &items, 0..row_count)
                                {
                                    picked = Some(code);
                                }
                            } else {
                                ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
                                egui::ScrollArea::vertical()
                                    .max_height(scroll_h)
                                    .auto_shrink([false, false])
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                                    )
                                    .show_rows(ui, 36.0, row_count, |ui, row_range| {
                                        if let Some(code) = picker_rows(
                                            ui, ctx, cmd_tx, images, &items, row_range,
                                        ) {
                                            picked = Some(code);
                                        }
                                    });
                            }
                        }
                    }
                });
        });
    if area.response.clicked_elsewhere() && !ignore_outside {
        close = true;
    }
    state.emoji_search = search;
    state.emoji_category = category;
    if let Some(code) = &picked {
        state.recent_emojis.retain(|c| c != code);
        state.recent_emojis.insert(0, code.clone());
        state.recent_emojis.truncate(24);
    }
    (picked, close)
}

fn render_link_preview(ui: &mut egui::Ui, message: &Message) {
    let Some(Value::Array(items)) = &message.metadata else {
        return;
    };
    for (idx, item) in items.iter().enumerate() {
        if item.get("kind").and_then(Value::as_str) != Some("open_graph") {
            continue;
        }
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let description = item.get("description").and_then(Value::as_str).unwrap_or("");
        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
        let site = item.get("siteName").and_then(Value::as_str).unwrap_or("");
        if title.is_empty() && description.is_empty() {
            continue;
        }
        let frame = egui::Frame::NONE
            .fill(CARD_DARK)
            .corner_radius(4.0)
            .stroke(egui::Stroke::new(1.0, BORDER))
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_max_width(460.0);
                if !site.is_empty() {
                    ui.label(egui::RichText::new(site).color(MUTED).size(11.5));
                }
                if !title.is_empty() {
                    ui.label(
                        egui::RichText::new(title)
                            .strong()
                            .size(13.5)
                            .color(TEXT),
                    );
                }
                if !description.is_empty() {
                    ui.label(
                        egui::RichText::new(description)
                            .size(12.5)
                            .color(TEXT_SOFT),
                    );
                }
                if !url.is_empty() {
                    ui.label(egui::RichText::new(url).color(BLURPLE).size(11.5));
                }
            });
        if !url.is_empty() {
            let card = ui
                .interact(
                    frame.response.rect,
                    ui.id().with(("link_preview", message.id, idx)),
                    egui::Sense::click(),
                )
                .on_hover_text(tr_fmt!("Åbn i browseren: {url}", "Open in browser: {url}"));
            if card.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if card.clicked() {
                crate::admin::open_url(url);
            }
        }
    }
}

fn render_attachments(
    ui: &mut egui::Ui,
    message: &Message,
    state: &mut SessionState,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
) {
    if message.files.is_empty() {
        return;
    }
    let base_url = state.base_url.clone();
    for value in &message.files {
        let Some(att) = Attachment::from_value(value) else {
            continue;
        };
        if att.kind() == MediaKind::Other {
            ui.label(format!(
                "📎 {} ({})",
                att.display_name(),
                att.size_label()
            ));
            continue;
        }
        if let Some(mut viewer) = state
            .media
            .render_attachment(ui, &att, ctx, &base_url, cmd_tx)
        {
            viewer.channel_id = state.selected_channel.unwrap_or(0);
            state.image_viewer = Some(viewer);
        }
        ui.add_space(2.0);
    }
}

fn render_message(
    ui: &mut egui::Ui,
    message: &Message,
    users: &HashMap<i64, User>,
    state: &mut SessionState,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
) {
    render_message_ex(ui, message, users, state, ctx, cmd_tx, images, false);
}

#[allow(clippy::too_many_arguments)]
fn render_message_ex(
    ui: &mut egui::Ui,
    message: &Message,
    users: &HashMap<i64, User>,
    state: &mut SessionState,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
    in_thread: bool,
) {
    let scroll_here = state.scroll_to_message == Some(message.id);
    if scroll_here {
        state.scroll_to_message = None;
    }
    let user = message.user_id.and_then(|id| users.get(&id));
    let author = match user {
        Some(u) if u.is_deleted() => tr!("Slettet bruger", "Deleted user").to_string(),
        Some(u) => u.name.clone(),
        None => {
            if message.plugin_id.is_some() {
                tr!("Udvidelse", "Extension").to_string()
            } else if let Some(id) = message.user_id {
                state.user_name(id)
            } else {
                tr!("Ukendt", "Unknown").to_string()
            }
        }
    };
    let time = Local
        .timestamp_millis_opt(message.created_at)
        .single()
        .map(|t| t.format("%d-%m-%Y %H:%M").to_string())
        .unwrap_or_default();
    let own = message.user_id == Some(state.own_user_id);
    let color = user
        .map(|u| user_color(u.id, u.profile_color.as_deref()))
        .unwrap_or(egui::Color32::from_rgb(90, 100, 120));
    let online = user.map(|u| u.is_online()).unwrap_or(false);

    let editing_this = state
        .editing
        .as_ref()
        .is_some_and(|(id, _)| *id == message.id);
    let reactions = aggregate_reactions(message, state.own_user_id);
    let can_manage = own || has_permission(&state.permissions, "MANAGE_MESSAGES");
    let can_edit = own && message.editable != Some(false);
    let can_pin = has_permission(&state.permissions, "PIN_MESSAGES");
    let can_react = has_permission(&state.permissions, "REACT_TO_MESSAGES");
    let can_send = has_permission(&state.permissions, "SEND_MESSAGES");
    let picking = state.emoji_picker_for == Some(message.id);

    let mut save_text: Option<String> = None;
    let mut cancel_edit = false;
    let mut start_edit = false;
    let mut start_react_pick = false;
    let mut pick_emoji: Option<String> = None;
    let mut click_reaction: Option<String> = None;
    let mut toggle_pin = false;
    let mut ask_delete = false;
    let mut start_reply = false;
    let mut open_thread = false;

    let dm_user = message
        .user_id
        .filter(|id| *id != state.own_user_id && !state.is_deleted_user(*id));
    let author_tex = user
        .and_then(|u| images::user_avatar_url(&state.base_url, u))
        .and_then(|url| images.texture(ctx, cmd_tx, &url));
    let msg_resp = ui.horizontal_top(|ui| {
        let avatar_resp = avatar_tex(ui, &author, Some(color), 18.0, online, author_tex);
        if let Some(uid) = dm_user {
            let avatar_resp = avatar_resp.on_hover_text(tr!("Send direkte besked", "Send direct message"));
            if avatar_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if avatar_resp.clicked() {
                let _ = cmd_tx.send(UiCommand::OpenDm { user_id: uid });
            }
        }
        ui.add_space(2.0);
        ui.vertical(|ui| {
            if editing_this {
                ui.horizontal_wrapped(|ui| {
                    let mut name = author.clone();
                    if own {
                        name.push_str(tr!(" (dig)", " (you)"));
                    }
                    ui.label(egui::RichText::new(name).strong().size(14.5).color(TEXT));
                    ui.label(egui::RichText::new(&time).color(MUTED).size(11.0));
                    if let Some((_, text)) = state.editing.as_mut() {
                        let resp = ui.add(
                            egui::TextEdit::singleline(text)
                                .desired_width(340.0)
                                .hint_text(tr!("Rediger besked...", "Edit message...")),
                        );
                        let enter = resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr!("Gem", "Save")).color(WHITE).strong(),
                                )
                                .fill(BLURPLE),
                            )
                            .clicked()
                            || enter
                        {
                            save_text = Some(text.clone());
                        }
                        if ui.button(tr!("Annuller", "Cancel")).clicked() {
                            cancel_edit = true;
                        }
                    }
                });
                return;
            }

            if let Some(reply) = message.reply_to.as_ref() {
                let reply_author = reply
                    .get("userId")
                    .and_then(Value::as_i64)
                    .map(|id| {
                        users
                            .get(&id)
                            .map(|u| u.name.clone())
                            .unwrap_or_else(|| state.user_name(id))
                    })
                    .unwrap_or_else(|| tr!("Ukendt", "Unknown").to_string());
                let snippet = sharkord_core::html::html_to_text(
                    reply.get("content").and_then(Value::as_str).unwrap_or(""),
                );
                ui.label(
                    egui::RichText::new(tr_fmt!(
                        "↪ Svar til {reply_author}: {}", "↪ Reply to {reply_author}: {}",
                        truncate_chars(&snippet, 90)
                    ))
                    .color(MUTED)
                    .size(11.5),
                );
            }
            ui.horizontal_wrapped(|ui| {
                let mut name = author.clone();
                if own {
                    name.push_str(tr!(" (dig)", " (you)"));
                }
                if let Some(uid) = dm_user {
                    let resp = ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(name)
                                    .strong()
                                    .size(14.5)
                                    .color(color),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text(tr!("Send direkte besked", "Send direct message"));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        let _ = cmd_tx.send(UiCommand::OpenDm { user_id: uid });
                    }
                } else {
                    ui.label(
                        egui::RichText::new(name)
                            .strong()
                            .size(14.5)
                            .color(color),
                    );
                }
                ui.label(egui::RichText::new(&time).color(MUTED).size(11.0));
                if message.pinned == Some(true) {
                    ui.label("📌");
                }
                if message.edited_at.is_some() {
                    ui.label(egui::RichText::new(tr!("(redigeret)", "(edited)")).color(MUTED).size(11.0));
                }
            });

            render_message_content(ui, message, state, ctx, cmd_tx, images);

            render_attachments(ui, message, state, ctx, cmd_tx);
            if !state.prefs.disable_embeds {
                render_link_preview(ui, message);
            }

            if !reactions.is_empty() {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    for reaction in &reactions {
                        let bg = if reaction.reacted_by_me {
                            REACTED_BG
                        } else {
                            CARD_DARK
                        };
                        let stroke = egui::Stroke::new(
                            1.0,
                            if reaction.reacted_by_me { BLURPLE } else { BORDER },
                        );
                        // Same picture as in the picker: custom server emoji
                        // first, then the colour texture of a native emoji. The
                        // old text fallback painted a white outline glyph.
                        let emoji_tex = reaction_emoji_texture(
                            state,
                            images,
                            ctx,
                            cmd_tx,
                            &reaction.emoji,
                        );
                        let clicked = if let Some(tex) = emoji_tex {
                            ui.add(
                                egui::Button::image_and_text(
                                    egui::load::SizedTexture::new(tex, egui::vec2(16.0, 16.0)),
                                    format!(" {}", reaction.count),
                                )
                                .fill(bg)
                                .stroke(stroke),
                            )
                            .on_hover_text(format!(":{}:", reaction.emoji))
                            .clicked()
                        } else {
                            let label = format!(
                                "{} {}",
                                emoji_display(&reaction.emoji),
                                reaction.count
                            );
                            ui.add(
                                egui::Button::new(egui::RichText::new(label).size(12.5))
                                    .fill(bg)
                                    .stroke(stroke),
                            )
                            .on_hover_text(format!(":{}:", reaction.emoji))
                            .clicked()
                        };
                        if clicked {
                            click_reaction = Some(reaction.emoji.clone());
                        }
                    }
                });
            }

            if !in_thread && message.parent_message_id.is_none() && message.reply_count.unwrap_or(0) > 0 {
                let count = message.reply_count.unwrap_or(0);
                let followed_unread = state
                    .followed_threads
                    .iter()
                    .find(|t| t.parent_message_id == message.id)
                    .map(|t| t.unread_count.max(0) as u64)
                    .unwrap_or(0);
                let mut thread_clicked = false;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for uid in message.reply_user_ids.iter().take(3) {
                        let user = users.get(uid);
                        let name = user
                            .map(|u| u.name.clone())
                            .unwrap_or_else(|| state.user_name(*uid));
                        let color = user
                            .map(|u| user_color(u.id, u.profile_color.as_deref()))
                            .unwrap_or(MUTED);
                        let online = user.is_some_and(|u| u.is_online());
                        let tex = user
                            .and_then(|u| images::user_avatar_url(&state.base_url, u))
                            .and_then(|url| images.texture(ctx, cmd_tx, &url));
                        let _ = avatar_tex(ui, &name, Some(color), 7.5, online, tex);
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(tr_fmt!("{} svar", "{} replies", count))
                                    .color(BLURPLE)
                                    .size(12.0),
                            )
                            .fill(egui::Color32::TRANSPARENT),
                        )
                        .on_hover_text(tr!("Åbn tråd", "Open thread"))
                        .clicked()
                    {
                        thread_clicked = true;
                    }
                    if followed_unread > 0 {
                        ui.label(
                            egui::RichText::new(tr_fmt!("{} nye", "{} new", followed_unread.min(99)))
                                .color(WHITE)
                                .size(11.0),
                        );
                    }
                });
                if thread_clicked {
                    open_thread = true;
                }
            }

        });
    });

    // Discord-style hover toolbar: actions show for the message row under the pointer.
    let can_actions = can_manage || can_edit || can_pin || can_react || can_send;
    let msg_rect = msg_resp.response.rect;
    let clip = ui.clip_rect();
    // The hover target is the whole row across the chat column, not just the
    // text/card box: the toolbar must also open in the empty space to the right
    // of an embed, a preview or a short line. `rect_contains_pointer` ignores
    // child widgets in the same layer (clickable embeds and previews make
    // `hovered()` false over them) but still ignores the row while a dialog,
    // popup or the toolbar itself is on top. `!egui_is_using_pointer()` keeps
    // it hidden while the scrollbar or text is being dragged.
    const TOOLBAR_GAP: f32 = 8.0;
    const TOOLBAR_EDGE: f32 = 6.0;
    let toolbar_bounds = egui::Rect::from_min_max(
        clip.min,
        egui::pos2((clip.right() - TOOLBAR_EDGE).max(clip.left()), clip.bottom()),
    );
    let hover_rect = egui::Rect::from_min_max(
        msg_rect.min,
        egui::pos2(clip.right().max(msg_rect.right()), msg_rect.bottom()),
    )
    .intersect(clip);
    let direct_hover =
        ctx.rect_contains_pointer(ui.layer_id(), hover_rect) && !ctx.egui_is_using_pointer();
    let was_hovered = state.hovered_message == Some(message.id);
    if direct_hover {
        state.hovered_message = Some(message.id);
    }
    let visible = msg_rect.bottom() > clip.top() && msg_rect.top() < clip.bottom();
    let show_actions = visible
        && !editing_this
        && can_actions
        && (direct_hover || was_hovered || picking);
    let quick_reacts: Vec<String> = if can_react {
        state.recent_emojis.iter().take(4).cloned().collect()
    } else {
        Vec::new()
    };
    let mut toolbar_hovered = false;
    if show_actions {
        let top = msg_rect
            .top()
            .clamp(clip.top() + 4.0, (clip.bottom() - 32.0).max(clip.top() + 4.0));
        // Sit right next to the message content (text, attachment or embed);
        // a full-width row falls back to the right edge of the pane.
        let left = (msg_rect.right() + TOOLBAR_GAP).min(toolbar_bounds.right());
        let area = egui::Area::new(egui::Id::new(("msg_actions", message.id)))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(egui::pos2(left, top))
            .constrain_to(toolbar_bounds)
            .show(ctx, |ui| {
                ui.scope(|ui| {
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
                    visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                    visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
                    visuals.widgets.hovered.bg_fill = HOVER;
                    visuals.widgets.hovered.weak_bg_fill = HOVER;
                    visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
                    visuals.widgets.active.bg_fill = SEL_BG;
                    visuals.widgets.active.weak_bg_fill = SEL_BG;
                    egui::Frame::NONE
                        .fill(CARD_DARK)
                        .stroke(egui::Stroke::new(1.0, BORDER))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(4, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let action = |ui: &mut egui::Ui, label: &str| -> bool {
                                    ui.add(egui::Button::new(
                                        egui::RichText::new(label).color(TEXT_SOFT).size(11.5),
                                    ))
                                    .on_hover_text(label)
                                    .clicked()
                                };
                                if can_react {
                                    for emoji_code in &quick_reacts {
                                        let glyph = emoji_display(emoji_code);
                                        let tex = reaction_emoji_texture(
                                            state,
                                            images,
                                            ctx,
                                            cmd_tx,
                                            emoji_code,
                                        );
                                        let resp = if let Some(tex) = tex {
                                            ui.add(egui::Button::image(
                                                egui::load::SizedTexture::new(
                                                    tex,
                                                    egui::vec2(16.0, 16.0),
                                                ),
                                            ))
                                        } else {
                                            ui.add(egui::Button::new(
                                                egui::RichText::new(&glyph).size(14.0),
                                            ))
                                        };
                                        if resp
                                            .on_hover_text(tr_fmt!(
                                                "Reager med {}",
                                                "React with {}",
                                                glyph
                                            ))
                                            .clicked()
                                        {
                                            click_reaction = Some(emoji_code.clone());
                                        }
                                    }
                                    if action(ui, tr!("Reager", "React")) {
                                        start_react_pick = true;
                                    }
                                }
                                if can_send
                                    && !in_thread
                                    && message.parent_message_id.is_none()
                                    && action(ui, tr!("Svar", "Reply"))
                                {
                                    start_reply = true;
                                }
                                if can_send
                                    && !in_thread
                                    && message.parent_message_id.is_none()
                                    && action(ui, tr!("Tråd", "Thread"))
                                {
                                    open_thread = true;
                                }
                                if can_edit && action(ui, tr!("Rediger", "Edit")) {
                                    start_edit = true;
                                }
                                if can_pin {
                                    let label = if message.pinned == Some(true) {
                                        tr!("Fjern pin", "Unpin")
                                    } else {
                                        "Pin"
                                    };
                                    if action(ui, label) {
                                        toggle_pin = true;
                                    }
                                }
                                if can_manage && action(ui, tr!("Slet", "Delete")) {
                                    ask_delete = true;
                                }
                            });
                        });
                });
            });
        toolbar_hovered = area.response.hovered()
            || area
                .response
                .rect
                .contains(ctx.pointer_hover_pos().unwrap_or(egui::Pos2::ZERO));
    }
    if direct_hover || toolbar_hovered {
        state.hovered_message = Some(message.id);
    } else if !picking && state.hovered_message == Some(message.id) {
        state.hovered_message = None;
    }

    if picking {
        let clip = ui.clip_rect();
        let screen = ctx.content_rect();
        let x = (clip.right() - 24.0).clamp(screen.left() + 360.0, screen.right() - 8.0);
        let y = (msg_rect.top() + 26.0).clamp(
            screen.top() + 60.0,
            (screen.bottom() - 440.0).max(screen.top() + 60.0),
        );
        let (picked, close_req) = emoji_picker_ui(
            ctx,
            state,
            cmd_tx,
            images,
            "reaction_emoji_picker",
            egui::pos2(x, y),
            egui::Align2::RIGHT_TOP,
        );
        if let Some(code) = picked {
            pick_emoji = Some(code);
        } else if close_req {
            pick_emoji = Some(String::new());
        }
    }

    if let Some(text) = save_text {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            state.error = Some(tr!("Beskeden kan ikke være tom.", "The message cannot be empty.").to_string());
        } else if let Some((id, _)) = state.editing.take() {
            state.error = None;
            let _ = cmd_tx.send(UiCommand::EditMessage {
                message_id: id,
                text: trimmed,
            });
        }
    }
    if cancel_edit {
        state.editing = None;
    }
    if let Some(emoji) = click_reaction {
        let _ = cmd_tx.send(UiCommand::ToggleReaction {
            message_id: message.id,
            emoji,
        });
    }
    if let Some(code) = pick_emoji {
        state.emoji_picker_for = None;
        if !code.is_empty() {
            let _ = cmd_tx.send(UiCommand::ToggleReaction {
                message_id: message.id,
                emoji: code,
            });
        }
    }
    if start_edit {
        state.editing = Some((message.id, message.plain_text()));
        state.emoji_picker_for = None;
        state.confirm_delete_message = None;
    }
    if start_react_pick {
        state.emoji_picker_for = if picking { None } else { Some(message.id) };
        if state.emoji_picker_for.is_some() {
            state.emoji_ignore_outside_click = true;
            state.emoji_search.clear();
            if state.emoji_category == 0 && state.recent_emojis.is_empty() {
                state.emoji_category = 1;
            }
        }
    }
    if toggle_pin {
        let _ = cmd_tx.send(UiCommand::TogglePin {
            message_id: message.id,
        });
    }
    if ask_delete {
        state.confirm_delete_message = Some(message.id);
        state.emoji_picker_for = None;
    }
    if start_reply {
        state.reply_target = Some(message.id);
        state.input_focus = true;
    }
    if open_thread {
        open_thread_with_parent(state, cmd_tx, message.clone());
    }
    if scroll_here {
        ui.scroll_to_cursor(Some(egui::Align::Center));
    }
    ui.add_space(8.0);
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", name.to_ascii_lowercase());
    let mut search = 0;
    while let Some(pos) = lower[search..].find(&needle) {
        let idx = search + pos;
        let prev_ok = idx == 0
            || matches!(
                tag.as_bytes()[idx - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b'<'
            );
        if prev_ok {
            let rest = tag[idx + needle.len()..].trim_start();
            let quote = rest.chars().next()?;
            if quote == '"' || quote == '\'' {
                let inner = &rest[1..];
                let end = inner.find(quote)?;
                return Some(sharkord_core::html::html_to_text(&inner[..end]));
            }
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            return Some(sharkord_core::html::html_to_text(&rest[..end]));
        }
        search = idx + needle.len();
    }
    None
}

enum ContentSegment {
    Text(String),
    Link { text: String, url: String },
    Emoji(String),
}

fn find_url(text: &str) -> Option<(usize, usize)> {
    let mut best: Option<usize> = None;
    for needle in ["http://", "https://", "www."] {
        if let Some(pos) = text.find(needle) {
            if best.map_or(true, |b| pos < b) {
                best = Some(pos);
            }
        }
    }
    let start = best?;
    let rest = &text[start..];
    let end_rel = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
        .unwrap_or(rest.len());
    let mut end = start + end_rel;
    while end > start {
        let ch = text[start..end].chars().last().unwrap();
        if matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}') {
            end -= ch.len_utf8();
        } else if ch == ')' {
            let s = &text[start..end];
            if s.matches('(').count() >= s.matches(')').count() {
                break;
            }
            end -= 1;
        } else {
            break;
        }
    }
    if end > start {
        Some((start, end))
    } else {
        None
    }
}

fn render_text_with_links(ui: &mut egui::Ui, text: &str) {
    let mut rest = text;
    while !rest.is_empty() {
        if let Some((start, end)) = find_url(rest) {
            if start > 0 {
                ui.label(
                    egui::RichText::new(&rest[..start])
                        .size(14.5)
                        .color(TEXT_SOFT),
                );
            }
            let url = &rest[start..end];
            let target = if url.starts_with("http://") || url.starts_with("https://") {
                url.to_string()
            } else {
                format!("https://{url}")
            };
            if ui
                .link(egui::RichText::new(url).size(14.5).color(BLURPLE))
                .on_hover_text(tr_fmt!("Åbn i browseren: {target}", "Open in browser: {target}"))
                .clicked()
            {
                crate::admin::open_url(&target);
            }
            rest = &rest[end..];
        } else {
            ui.label(
                egui::RichText::new(rest)
                    .size(14.5)
                    .color(TEXT_SOFT),
            );
            break;
        }
    }
}

fn parse_content_segments(raw: &str) -> Vec<ContentSegment> {
    let mut segments = Vec::new();
    let mut rest = raw;
    loop {
        let span_pos = rest.find("<span");
        let anchor_pos = ["<a ", "<a\n", "<a\t"]
            .iter()
            .filter_map(|p| rest.find(p))
            .min();
        let next = match (span_pos, anchor_pos) {
            (Some(s), Some(a)) => Some((s.min(a), s <= a)),
            (Some(s), None) => Some((s, true)),
            (None, Some(a)) => Some((a, false)),
            (None, None) => None,
        };
        let Some((pos, is_span)) = next else {
            break;
        };
        let before = &rest[..pos];
        if !before.is_empty() {
            let text = sharkord_core::html::html_to_text(before);
            if !text.is_empty() {
                segments.push(ContentSegment::Text(text));
            }
        }
        let after = &rest[pos..];
        let Some(tag_end) = after.find('>') else {
            let text = sharkord_core::html::html_to_text(after);
            if !text.is_empty() {
                segments.push(ContentSegment::Text(text));
            }
            rest = "";
            break;
        };
        let tag = &after[..tag_end];
        if is_span {
            if tag.contains("data-type=\"emoji\"") {
                let name = extract_attr(tag, "data-name").unwrap_or_default();
                let close_rel = after[tag_end + 1..]
                    .find("</span>")
                    .map(|i| tag_end + 1 + i)
                    .unwrap_or(after.len());
                segments.push(ContentSegment::Emoji(name));
                rest = &after[(close_rel + 7).min(after.len())..];
            } else {
                rest = &after[tag_end + 1..];
            }
        } else {
            let href = extract_attr(tag, "href").unwrap_or_default();
            let content_start = tag_end + 1;
            let close_rel = after[content_start..]
                .find("</a>")
                .map(|i| content_start + i);
            let (inner, next_rest) = match close_rel {
                Some(close) => (&after[content_start..close], &after[close + 4..]),
                None => (&after[content_start..], ""),
            };
            let text = sharkord_core::html::html_to_text(inner);
            let url = href.trim();
            if (url.starts_with("http://") || url.starts_with("https://")) && !url.is_empty() {
                segments.push(ContentSegment::Link {
                    text: if text.trim().is_empty() {
                        url.to_string()
                    } else {
                        text
                    },
                    url: url.to_string(),
                });
            } else if !text.is_empty() {
                segments.push(ContentSegment::Text(text));
            }
            rest = next_rest;
        }
    }
    if !rest.is_empty() {
        let text = sharkord_core::html::html_to_text(rest);
        if !text.is_empty() {
            segments.push(ContentSegment::Text(text));
        }
    }
    segments
}

fn render_message_content(
    ui: &mut egui::Ui,
    message: &Message,
    state: &mut SessionState,
    ctx: &egui::Context,
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    images: &mut ImageCache,
) {
    let raw = message.content.as_deref().unwrap_or("");
    let has_anchor = raw.contains("<a ") || raw.contains("<a\n") || raw.contains("<a\t");
    if !raw.contains("data-type=\"emoji\"") && !has_anchor {
        // Cache the parsed plain text so each repaint does not parse HTML again.
        let key = (message.id, fnv_hash(raw.as_bytes()));
        let text = if let Some(cached) = state.plain_text_cache.get(&key) {
            cached.clone()
        } else {
            let parsed = message.plain_text();
            if state.plain_text_cache.len() > 4000 {
                state.plain_text_cache.clear();
            }
            state.plain_text_cache.insert(key, parsed.clone());
            parsed
        };
        if !text.is_empty() {
            if find_url(&text).is_some() {
                ui.horizontal_wrapped(|ui| render_text_with_links(ui, &text));
            } else {
                ui.label(egui::RichText::new(text).size(14.5).color(TEXT_SOFT));
            }
        }
        return;
    }
    let segments = parse_content_segments(raw);
    ui.horizontal_wrapped(|ui| {
        for segment in segments {
            match segment {
                ContentSegment::Text(text) => {
                    let text = text.trim();
                    if !text.is_empty() {
                        render_text_with_links(ui, text);
                    }
                }
                ContentSegment::Link { text, url } => {
                    let label = if text.trim().is_empty() {
                        url.as_str()
                    } else {
                        text.trim()
                    };
                    if ui
                        .link(egui::RichText::new(label).size(14.5).color(BLURPLE))
                        .on_hover_text(tr_fmt!("Åbn i browseren: {url}", "Open in browser: {url}"))
                        .clicked()
                    {
                        crate::admin::open_url(&url);
                    }
                }
                ContentSegment::Emoji(name) => {
                    let url = images::find_custom_emoji(state, &name)
                        .and_then(|e| images::emoji_file_url(&state.base_url, e));
                    let tex = url.and_then(|u| images.texture(ctx, cmd_tx, &u));
                    if let Some(tex) = tex {
                        ui.add(
                            egui::Image::new(egui::load::SizedTexture::new(
                                tex,
                                egui::vec2(22.0, 22.0),
                            ))
                            .fit_to_exact_size(egui::vec2(22.0, 22.0)),
                        )
                        .on_hover_text(format!(":{name}:"));
                    } else {
                        ui.label(
                            egui::RichText::new(format!(":{name}:"))
                                .size(14.5)
                                .color(TEXT_SOFT),
                        );
                    }
                }
            }
        }
    });
}

/// Delay before the next automatic reconnect attempt: 1, 2, 4, 8, 16, 30, 30...
/// seconds plus up to 20 % jitter (`jitter` in 0.0..=1.0), so many clients do
/// not reconnect at the same moment.
fn reconnect_delay(attempts: u8, jitter: f64) -> Duration {
    let base_ms: u64 = match attempts {
        0 => 1_000,
        1 => 2_000,
        2 => 4_000,
        3 => 8_000,
        4 => 16_000,
        _ => 30_000,
    };
    let jitter = jitter.clamp(0.0, 1.0);
    Duration::from_millis(base_ms + (base_ms as f64 * 0.2 * jitter) as u64)
}

fn next_reconnect_delay(attempts: u8) -> Duration {
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.subsec_nanos() % 10_000) as f64 / 10_000.0)
        .unwrap_or(0.5);
    reconnect_delay(attempts, jitter)
}

impl SharkordApp {
    /// Tray menu events, close-to-tray and minimize-to-tray.
    fn handle_tray_and_window(&mut self, ctx: &egui::Context) {
        let mut show = false;
        let mut quit = false;
        let mut open_target: Option<(i64, Option<i64>, Option<i64>)> = None;
        if let Some(tray) = self.tray.as_ref() {
            while let Some(event) = tray.try_recv() {
                match event {
                    crate::tray::TrayEvent::Show => show = true,
                    crate::tray::TrayEvent::Open {
                        channel_id,
                        message_id,
                        thread_parent_id,
                    } => {
                        show = true;
                        open_target = Some((channel_id, message_id, thread_parent_id));
                    }
                    crate::tray::TrayEvent::Quit => quit = true,
                }
            }
        }
        if self.tray_start_hidden {
            self.tray_start_hidden = false;
            if self.tray.is_none() {
                // No tray icon: never leave the user without a window.
                self.window_hidden = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            } else {
                // eframe shows the window after its first painted frame despite
                // ViewportBuilder::with_visible(false); hide it on the next frame.
                self.window_hidden = true;
                self.tray_pending_hide = true;
                ctx.request_repaint();
            }
        } else if self.tray_pending_hide {
            self.tray_pending_hide = false;
            self.window_hidden = true;
            crate::tray::hide_main_window();
        }
        if show {
            crate::tray::show_main_window();
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.window_hidden = false;
            self.tray_pending_hide = false;
            // Keep the latch until the viewport reports that it is restored,
            // so a stale minimized state cannot hide the window again.
            self.tray_minimized_latched = true;
            ctx.request_repaint();
        }
        if let Some((channel_id, message_id, thread_parent_id)) = open_target {
            if let Some(state) = self.state.as_mut() {
                state.voice_view = None;
                state.confirm_move_call = None;
                state.pinned_messages = None;
                state.reply_target = None;
                state.editing = None;
                state.emoji_picker_for = None;
                state.thread_open = None;
                state.thread_parent = None;
                state.thread_parent_loading = false;
                state.thread_loading = false;
                state.thread_input.clear();
                state.scroll_to_message = None;
                state.input_focus = true;
                state.error = None;
                if state.selected_channel != Some(channel_id) {
                    state.switch_draft_to(channel_id);
                    state.select_channel(channel_id);
                    let _ = self.cmd_tx.send(UiCommand::SelectChannel { channel_id });
                }
                if let Some(parent_id) = thread_parent_id {
                    open_thread_by_id(state, &self.cmd_tx, parent_id);
                } else if let Some(message_id) = message_id {
                    state.scroll_to_message = Some(message_id);
                }
            }
        }
        if quit {
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
            return;
        }
        if show {
            self.mark_active_view_read();
        }
        let (close_requested, minimized) = ctx.input(|i| {
            let viewport = i.viewport();
            (viewport.close_requested(), viewport.minimized.unwrap_or(false))
        });
        if close_requested
            && !self.quitting
            && self.config.prefs.close_to_tray
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            crate::tray::hide_main_window();
            self.window_hidden = true;
        }
        if !minimized {
            self.tray_minimized_latched = false;
        } else if !self.tray_minimized_latched {
            self.tray_minimized_latched = true;
            if self.config.prefs.minimize_to_tray && self.tray.is_some() {
                crate::tray::hide_main_window();
                self.window_hidden = true;
                self.tray_pending_hide = false;
            }
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        self.window_focused = focused && !self.window_hidden;
        if self.window_focused {
            self.mark_active_view_read();
        }
    }

    /// Clear unread state for the channel and thread the user can see right
    /// now, and tell the server they have been read.
    fn mark_active_view_read(&mut self) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if state.voice_view.is_some() {
            return;
        }
        if let Some(channel_id) = state.selected_channel {
            let unread = state.unread.get(&channel_id).copied().unwrap_or(0);
            if unread > 0 {
                state.unread.insert(channel_id, 0);
                let _ = self.cmd_tx.send(UiCommand::MarkRead { channel_id });
            }
        }
        if let Some(parent) = state.thread_open {
            if let Some(thread) = state
                .followed_threads
                .iter_mut()
                .find(|t| t.parent_message_id == parent)
            {
                if thread.unread_count > 0 || thread.has_unread_mention {
                    thread.unread_count = 0;
                    thread.has_unread_mention = false;
                    let _ = self.cmd_tx.send(UiCommand::RpcMutate {
                        key: "thread.read".to_string(),
                        path: "threads.markAsRead".to_string(),
                        input: Some(serde_json::json!({ "parentMessageId": parent })),
                        ok: String::new(),
                    });
                }
            }
        }
    }

    /// Total unread count shown on the tray icon.
    fn tray_unread_total(&self) -> i64 {
        let Some(state) = self.state.as_ref() else {
            return 0;
        };
        let channel_unread: i64 = state
            .unread
            .iter()
            .filter(|(id, count)| {
                **count > 0
                    && (state.channels.iter().any(|c| c.id == **id)
                        || state.direct_messages.iter().any(|d| d.channel_id == **id))
            })
            .map(|(_, count)| *count)
            .sum();
        let thread_unread: i64 = state
            .followed_threads
            .iter()
            .map(|t| t.unread_count.max(0))
            .sum();
        channel_unread.saturating_add(thread_unread).clamp(0, 9999)
    }

    /// Push the unread count to the tray icon when it changes.
    fn sync_tray_unread(&mut self) {
        let total = self.tray_unread_total();
        if total != self.tray_unread_sent {
            if let Some(tray) = self.tray.as_ref() {
                tray.set_unread(total);
            }
            self.tray_unread_sent = total;
        }
    }
}

impl eframe::App for SharkordApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = ui.ctx().clone();
        let ctx: &egui::Context = &ctx_owned;
        self.handle_tray_and_window(ctx);
        // One automatic, quiet update check per run; a newer release shows a banner.
        if !self.update_check_started {
            self.update_check_started = true;
            let _ = self.cmd_tx.send(UiCommand::CheckUpdate { automatic: true });
        }
        // Take the newest video frame per stream. The engine overwrites older
        // frames in this map, so a slow UI never builds up a frame queue.
        let ready = crate::voice_engine::take_frames(&self.pending_frames);
        if let Some(state) = self.state.as_mut() {
            for (key, f) in ready {
                set_voice_frame(&mut state.voice_frames, key, f.width, f.height, f.rgba);
            }
        }
        while let Ok(ev) = self.ev_rx.try_recv() {
            self.on_event(ctx, ev);
        }

        // Try the saved login again after a dropped connection.
        if self.state.is_none()
            && !self.loading
            && self.reconnect_at.is_some_and(|at| Instant::now() >= at)
        {
            self.reconnect_at = None;
            self.reconnect_attempts = self.reconnect_attempts.saturating_add(1);
            self.retry_saved_login();
        }
        if self.reconnect_at.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }

        // Ctrl+K opens the message search dialog (works even while typing).
        if self.state.is_some()
            && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::K))
        {
            self.search_open = true;
            self.search_focus = true;
            self.search_error = None;
        }

        // In-app keyboard shortcuts (work while the window has focus).
        if self.config.prefs.hotkeys_enabled && !ctx.egui_wants_keyboard_input() {
            if let Some(state) = self.state.as_mut() {
                // A call running in another tab or device can only be changed
                // there, so the hotkeys leave the hidden pending choices alone.
                let remote_call =
                    state.local_voice_channel.is_none() && state.own_voice_channel().is_some();
                if let Some(vc) = state.local_voice_channel {
                    let own = state
                        .voice_users
                        .get(&vc)
                        .and_then(|m| m.get(&state.own_user_id))
                        .cloned()
                        .unwrap_or_default();
                    let mut toggle: Option<(bool, bool)> = None;
                    if combo_matches(ctx, &self.config.prefs.hotkey_toggle_mic) {
                        toggle = toggle_mic_state(
                            own.mic_muted,
                            own.sound_muted,
                            own.server_muted,
                            &mut state.deafen_restores_mic,
                            &self.config.prefs,
                        );
                    } else if combo_matches(ctx, &self.config.prefs.hotkey_toggle_sound) {
                        toggle = Some(toggle_sound_state(
                            own.mic_muted,
                            own.sound_muted,
                            own.server_muted,
                            &mut state.deafen_restores_mic,
                            &self.config.prefs,
                        ));
                    }
                    if let Some((mic_muted, sound_muted)) = toggle {
                        state.pending_mic_muted = mic_muted;
                        state.pending_sound_muted = sound_muted;
                        let _ = self.cmd_tx.send(UiCommand::UpdateVoiceState {
                            channel_id: vc,
                            mic_muted,
                            sound_muted,
                            webcam_enabled: own.webcam_enabled,
                            sharing_screen: own.sharing_screen,
                        });
                    }
                } else if !remote_call {
                    if combo_matches(ctx, &self.config.prefs.hotkey_toggle_mic) {
                        if let Some(next) = toggle_mic_state(
                            state.pending_mic_muted,
                            state.pending_sound_muted,
                            false,
                            &mut state.deafen_restores_mic,
                            &self.config.prefs,
                        ) {
                            state.pending_mic_muted = next.0;
                            state.pending_sound_muted = next.1;
                        }
                    }
                    if combo_matches(ctx, &self.config.prefs.hotkey_toggle_sound) {
                        let (mic, sound) = toggle_sound_state(
                            state.pending_mic_muted,
                            state.pending_sound_muted,
                            false,
                            &mut state.deafen_restores_mic,
                            &self.config.prefs,
                        );
                        state.pending_mic_muted = mic;
                        state.pending_sound_muted = sound;
                    }
                }
            }
        }

        // Remember the last text channel / DM for Auto-Join Last Channel.
        // Voice channels are skipped: their text chat must not overwrite the
        // remembered text channel.
        let remembered = self.state.as_ref().and_then(|s| {
            s.selected_channel.filter(|id| {
                s.channels
                    .iter()
                    .any(|c| c.id == *id && (c.is_text() || c.is_dm))
            })
        });
        if let Some(selected) = remembered {
            if self.config.prefs.last_channel_id != Some(selected) {
                self.config.prefs.last_channel_id = Some(selected);
                config::save(&self.config);
            }
        }
        if let Some(state) = self.state.as_mut() {
            // Keep the session copy in sync so the prefs comparison below
            // does not overwrite the remembered channel every frame.
            state.prefs.last_channel_id = self.config.prefs.last_channel_id;
        }

        // Keep client preferences saved when they are changed directly in the
        // voice view or the share dialog.
        if let Some(state) = self.state.as_ref() {
            if state.prefs != self.config.prefs {
                self.config.prefs = state.prefs.clone();
                config::save(&self.config);
                let _ = self.cmd_tx.send(UiCommand::SetMicFilters(mic_filters_from_prefs(
                    &self.config.prefs,
                )));
                let _ = self
                    .cmd_tx
                    .send(UiCommand::SetAdaptiveBitrate(self.config.prefs.adaptive_bitrate));
            }
        }

        if let Some(state) = self.state.as_mut() {
            // Popovers belong to the call view; close them when it is left.
            if state.voice_view.is_none() {
                state.voice_options_open = false;
                state.audio_controls_open = false;
            }
            if let Some(viewer) = state.image_viewer.as_ref() {
                if state.selected_channel.unwrap_or(0) != viewer.channel_id {
                    state.image_viewer = None;
                }
            }
            if state.image_viewer.is_some() {
                let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                ctx.input_mut(|i| {
                    i.events.retain(|e| {
                        !matches!(
                            e,
                            egui::Event::Text(_)
                                | egui::Event::Key { .. }
                                | egui::Event::Paste(_)
                                | egui::Event::MouseWheel { .. }
                        )
                    });
                });
                if escape {
                    state.image_viewer = None;
                } else {
                    ctx.memory_mut(|m| {
                        if let Some(id) = m.focused() {
                            m.surrender_focus(id);
                        }
                        m.stop_text_input();
                    });
                }
            }
        }

        if self.state.is_some() {
            self.ui_session(ui);
            let cmd_tx = self.cmd_tx.clone();
            if let Some(state) = self.state.as_mut() {
                if state.plugin_ui.panel.is_some() {
                    let mut plugin_ui = std::mem::take(&mut state.plugin_ui);
                    let vc = state.local_voice_channel;
                    let base_url = state.base_url.clone();
                    crate::plugins::render_popup(
                        ctx,
                        &mut plugin_ui,
                        vc,
                        &base_url,
                        &state.users,
                        &mut self.images,
                        &cmd_tx,
                    );
                    state.plugin_ui = plugin_ui;
                }
            }
            recovery_code_window(ctx, &mut self.recovery_notice, &mut self.recovery_copied);
        } else {
            egui::CentralPanel::default().show(ui, |ui| {
                self.ui_connect(ui);
            });
        }

        self.sync_tray_unread();

        // The worker and the voice threads ask for a repaint as soon as an
        // event or video frame arrives. This slow timer only covers local
        // timers such as the reconnect countdown and the controls auto-hide.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}



#[cfg(test)]
mod move_call_tests {
    use super::*;

    fn test_state(own_in_voice: Option<i64>) -> SessionState {
        let join = JoinData {
            own_user_id: 1,
            ..Default::default()
        };
        let mut state = SessionState::from_join(
            join,
            "https://chat.example".to_string(),
            "token".to_string(),
            Prefs::default(),
        );
        if let Some(channel_id) = own_in_voice {
            state.voice_users.insert(
                channel_id,
                HashMap::from([(1, sharkord_core::state::VoiceUserState::default())]),
            );
        }
        state
    }

    #[test]
    fn joining_while_in_a_call_elsewhere_asks_first() {
        let mut state = test_state(Some(10));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(
            state.confirm_move_call,
            Some(MoveCallPrompt {
                target_channel_id: 20,
                elsewhere_channel_id: 10,
            })
        );
        assert_eq!(state.voice_view, None, "the view must wait for the answer");
        assert!(cmd_rx.try_recv().is_err(), "no join before the user confirms");

        confirm_move_call(&mut state, &cmd_tx);
        assert_eq!(state.confirm_move_call, None);
        assert_eq!(state.voice_view, Some(20));
        match cmd_rx.try_recv() {
            Ok(UiCommand::JoinVoice { channel_id, .. }) => assert_eq!(channel_id, 20),
            _ => panic!("expected JoinVoice for the confirmed channel"),
        }
    }

    #[test]
    fn cancelling_leaves_the_view_and_sends_nothing() {
        let mut state = test_state(Some(10));
        state.voice_view = Some(5);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(state.voice_view, Some(5), "the prompt must not switch the view");
        cancel_move_call(&mut state);
        assert_eq!(state.confirm_move_call, None);
        assert_eq!(state.voice_view, Some(5));
        assert!(cmd_rx.try_recv().is_err());
    }

    #[test]
    fn joining_locally_or_without_another_call_joins_at_once() {
        // Not in a call anywhere.
        let mut state = test_state(None);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(state.confirm_move_call, None);
        assert_eq!(state.voice_view, Some(20));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::JoinVoice {
                channel_id: 20,
                ..
            })
        ));

        // Already in a call in this window: switching channels is local.
        let mut state = test_state(Some(10));
        state.local_voice_channel = Some(10);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(state.confirm_move_call, None);
        assert_eq!(state.voice_view, Some(20));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::JoinVoice {
                channel_id: 20,
                ..
            })
        ));
    }

    #[test]
    fn a_double_click_joins_once_and_never_asks_to_move_the_call() {
        let mut state = test_state(None);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert!(state.joining_voice_to(20));

        // Second click of a double-click before the join answers. The server
        // may already list the own user in channel 20, but this client is the
        // one joining, so there must be no "move call here" prompt.
        state.voice_users.insert(
            20,
            HashMap::from([(1, sharkord_core::state::VoiceUserState::default())]),
        );
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(state.confirm_move_call, None);
        assert_eq!(state.voice_view, Some(20));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::JoinVoice {
                channel_id: 20,
                ..
            })
        ));
        assert!(
            cmd_rx.try_recv().is_err(),
            "one click sequence must send only one JoinVoice"
        );

        // Once joined here, another click on the same channel only shows the
        // call view and sends nothing.
        state.local_voice_channel = Some(20);
        state.joining_voice = None;
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(state.confirm_move_call, None);
        assert!(cmd_rx.try_recv().is_err());
    }

    #[test]
    fn a_stalled_join_can_be_retried() {
        let mut state = test_state(None);
        state.joining_voice = Some((20, Instant::now() - Duration::from_secs(20)));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(state.confirm_move_call, None);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::JoinVoice {
                channel_id: 20,
                ..
            })
        ));
    }

    #[test]
    fn a_call_in_the_same_channel_on_another_device_still_asks() {
        let mut state = test_state(Some(20));
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        request_join_voice(&mut state, &cmd_tx, 20);
        assert_eq!(
            state.confirm_move_call,
            Some(MoveCallPrompt {
                target_channel_id: 20,
                elsewhere_channel_id: 20,
            })
        );
        assert!(cmd_rx.try_recv().is_err());
    }
}


#[cfg(test)]
mod voice_panel_tests {
    use super::*;
    use sharkord_core::state::VoiceUserState;

    fn test_state(own_in_voice: Option<(i64, VoiceUserState)>) -> SessionState {
        let join = JoinData {
            own_user_id: 1,
            ..Default::default()
        };
        let mut state = SessionState::from_join(
            join,
            "https://chat.example".to_string(),
            "token".to_string(),
            Prefs::default(),
        );
        if let Some((channel_id, voice_state)) = own_in_voice {
            state
                .voice_users
                .insert(channel_id, HashMap::from([(1, voice_state)]));
        }
        state
    }

    #[test]
    fn remote_call_state_is_shown_and_follows_updates() {
        let mut state = test_state(Some((
            10,
            VoiceUserState {
                mic_muted: true,
                sound_muted: true,
                ..Default::default()
            },
        )));
        let panel = own_voice_panel(&state);
        assert_eq!(panel.channel_id, Some(10));
        assert!(!panel.local);
        assert!(panel.mic_muted, "muted in the web call must show as muted");
        assert!(panel.sound_muted);
        assert!(!panel.can_toggle, "only the client in the call can change it");

        // Muting in the web client arrives as a voice state update.
        state.apply(SessionEvent::VoiceUserStateUpdated {
            channel_id: 10,
            user_id: 1,
            state: VoiceUserState::default(),
        });
        let panel = own_voice_panel(&state);
        assert!(!panel.mic_muted);
        assert!(!panel.sound_muted);
    }

    #[test]
    fn server_mute_shows_on_the_mic_icon() {
        let state = test_state(Some((
            10,
            VoiceUserState {
                server_muted: true,
                ..Default::default()
            },
        )));
        let panel = own_voice_panel(&state);
        assert!(panel.mic_muted);
        assert!(panel.server_muted);
    }

    #[test]
    fn local_call_and_no_call_keep_their_controls() {
        let mut state = test_state(Some((
            10,
            VoiceUserState {
                mic_muted: true,
                ..Default::default()
            },
        )));
        state.local_voice_channel = Some(10);
        let panel = own_voice_panel(&state);
        assert!(panel.local);
        assert!(panel.can_toggle);
        assert!(panel.mic_muted);

        let mut state = test_state(None);
        state.pending_sound_muted = true;
        let panel = own_voice_panel(&state);
        assert_eq!(panel.channel_id, None);
        assert!(panel.can_toggle);
        assert!(!panel.mic_muted);
        assert!(panel.sound_muted, "no call shows the pending choice");
    }
}


#[cfg(test)]
mod sound_toggle_tests {
    use super::*;

    #[test]
    fn deafen_mutes_mic_and_undeafen_restores_it() {
        let mut restore = false;
        let (mic, sound) = next_sound_state(false, false, false, &mut restore);
        assert!(mic, "deafen also mutes the microphone");
        assert!(sound);
        assert!(restore);
        let (mic, sound) = next_sound_state(mic, sound, false, &mut restore);
        assert!(!mic, "undeafen restores the microphone");
        assert!(!sound);
        assert!(!restore);
    }

    #[test]
    fn undeafen_keeps_a_manual_mic_mute() {
        let mut restore = false;
        let (mic, sound) = next_sound_state(true, false, false, &mut restore);
        assert!(mic);
        assert!(sound);
        assert!(!restore);
        let (mic, sound) = next_sound_state(mic, sound, false, &mut restore);
        assert!(mic, "a manual mute stays after undeafen");
        assert!(!sound);
    }

    #[test]
    fn undeafen_does_not_lift_a_moderator_mute() {
        let mut restore = false;
        let (mic, sound) = next_sound_state(false, false, false, &mut restore);
        assert!(mic && sound && restore);
        let (mic, sound) = next_sound_state(mic, sound, true, &mut restore);
        assert!(mic, "moderator mute stays");
        assert!(!sound);
        assert!(!restore);
    }

    #[test]
    fn unmuting_the_mic_while_deafened_turns_both_on() {
        // Deafen muted the microphone and set the restore memory; clicking
        // unmute on the mic must lift both the mic mute and the deafen.
        let mut restore = true;
        assert_eq!(
            next_mic_state(true, true, false, &mut restore),
            Some((false, false))
        );
        assert!(!restore, "nothing left to restore on a later undeafen");
        // Deafening again afterwards mutes the mic again, like before.
        let (mic, sound) = next_sound_state(false, false, false, &mut restore);
        assert!(mic && sound && restore);
    }

    #[test]
    fn mic_toggle_keeps_deafen_and_respects_moderator_mute() {
        let mut restore = false;
        // Muting the mic while deafened keeps the sound muted.
        assert_eq!(
            next_mic_state(false, true, false, &mut restore),
            Some((true, true))
        );
        // A moderator mute cannot be lifted.
        assert_eq!(next_mic_state(true, true, true, &mut restore), None);
        assert_eq!(next_mic_state(true, false, true, &mut restore), None);
        assert_eq!(
            next_mic_state(true, false, false, &mut restore),
            Some((false, false))
        );
        assert_eq!(
            next_mic_state(false, false, false, &mut restore),
            Some((true, false))
        );
    }

    #[test]
    fn mic_button_is_locked_only_by_a_moderator_mute() {
        assert!(mic_button_policy(true, true, false).0);
        assert!(mic_button_policy(false, true, false).0);
        assert!(mic_button_policy(true, false, false).0);
        assert!(mic_button_policy(false, false, false).0);
        assert!(!mic_button_policy(true, true, true).0);
        assert!(!mic_button_policy(false, false, true).0);
        assert_eq!(
            mic_button_policy(true, true, false).1,
            tr!("Slå mikrofon og lyd til", "Unmute microphone and sound")
        );
        assert_eq!(
            mic_button_policy(true, true, true).1,
            tr!("Du er muted af en moderator", "You are muted by a moderator")
        );
    }
}

#[cfg(test)]
mod mic_button_tests {
    use super::*;
    use sharkord_core::state::VoiceUserState;

    /// Render the joined voice view (floating call bar) at 1000x700, click the
    /// microphone button in the call bar and return the
    /// `(mic_muted, sound_muted)` the UI sent to the worker, if any.
    fn click_call_bar_mic(
        mic_muted: bool,
        sound_muted: bool,
        server_muted: bool,
        restore_before: bool,
    ) -> (Option<(bool, bool)>, bool) {
        let join = JoinData {
            own_user_id: 1,
            ..Default::default()
        };
        let mut state = SessionState::from_join(
            join,
            "https://chat.example".to_string(),
            "token".to_string(),
            Prefs::default(),
        );
        state.permissions = vec!["*".to_string()];
        state.local_voice_channel = Some(10);
        state.voice_users.insert(
            10,
            HashMap::from([(
                1,
                VoiceUserState {
                    mic_muted,
                    sound_muted,
                    server_muted,
                    ..Default::default()
                },
            )]),
        );
        state.prefs.always_show_voice_controls = true;
        state.deafen_restores_mic = restore_before;
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut images = ImageCache::new();
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 700.0));
        // Same layout as the floating call bar in render_voice_view: a 70 px
        // bottom strip, with the controls card and hang-up button centred.
        let bar_w = 6.0
            + 32.0
            + 8.0
            + 32.0
            + 8.0
            + 2.0
            + 8.0
            + 32.0
            + 8.0
            + 32.0
            + 6.0
            + 8.0
            + 2.0
            + 8.0
            + 32.0;
        let total_w = bar_w + 8.0 + 44.0;
        let strip = egui::Rect::from_min_size(egui::pos2(0.0, 630.0), egui::vec2(1000.0, 70.0));
        let bar = egui::Rect::from_min_size(
            egui::pos2(
                (strip.center().x - total_w / 2.0).round(),
                (strip.center().y - 46.0 / 2.0).round(),
            ),
            egui::vec2(bar_w, 46.0),
        );
        let pos = egui::pos2(
            bar.left() + 6.0 + 16.0,
            bar.top() + (46.0 - 32.0) / 2.0 + 16.0,
        );
        for frame in 0..5 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            if frame == 1 {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                });
            }
            if frame == 2 {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                });
            }
            let _ = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        render_voice_view(ui, &mut state, 10, &cmd_tx, &mut images);
                    });
            });
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            if let UiCommand::UpdateVoiceState {
                mic_muted,
                sound_muted,
                ..
            } = cmd
            {
                return (
                    Some((mic_muted, sound_muted)),
                    state.deafen_restores_mic,
                );
            }
        }
        (None, state.deafen_restores_mic)
    }

    #[test]
    fn mic_button_while_deafened_unmutes_mic_and_sound() {
        let (sent, restore) = click_call_bar_mic(true, true, false, true);
        assert_eq!(
            sent,
            Some((false, false)),
            "one click on the muted mic while deafened turns both back on"
        );
        assert!(!restore, "the undeafen-restores-mic memory is cleared");
        let (sent, _) = click_call_bar_mic(false, true, false, false);
        assert_eq!(
            sent,
            Some((true, true)),
            "muting the mic while deafened keeps the sound muted"
        );
        let (sent, _) = click_call_bar_mic(true, true, true, false);
        assert_eq!(sent, None, "a moderator mute still locks the mic button");
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn finds_urls_and_trims_punctuation() {
        let text = "se https://example.com/a.";
        let (start, end) = find_url(text).expect("url");
        assert_eq!(&text[start..end], "https://example.com/a");
        assert_eq!(find_url("ingen link her"), None);
    }

    #[test]
    fn parses_anchor_and_plain_links() {
        let segments = parse_content_segments(
            "<p>Hej <a href=\"https://example.com\">her</a> og https://foo.dk</p>",
        );
        assert!(matches!(&segments[0], ContentSegment::Text(t) if t.contains("Hej")));
        assert!(matches!(
            &segments[1],
            ContentSegment::Link { text, url }
                if text == "her" && url == "https://example.com"
        ));
        assert!(matches!(&segments[2], ContentSegment::Text(t) if t.contains("https://foo.dk")));
    }

    #[test]
    fn finds_anchor_with_newline_before_space_anchor() {
        let segments = parse_content_segments(
            "<a\nhref=\"https://a.dk\">A</a> og <a href=\"https://b.dk\">B</a>",
        );
        let links: Vec<_> = segments
            .iter()
            .filter_map(|s| match s {
                ContentSegment::Link { text, url } => Some((text.as_str(), url.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(links, vec![("A", "https://a.dk"), ("B", "https://b.dk")]);
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::reconnect_delay;
    use std::time::Duration;

    #[test]
    fn reconnect_backoff_grows_and_is_capped() {
        assert_eq!(reconnect_delay(0, 0.0), Duration::from_millis(1_000));
        assert_eq!(reconnect_delay(1, 0.0), Duration::from_millis(2_000));
        assert_eq!(reconnect_delay(2, 0.0), Duration::from_millis(4_000));
        assert_eq!(reconnect_delay(3, 0.0), Duration::from_millis(8_000));
        assert_eq!(reconnect_delay(4, 0.0), Duration::from_millis(16_000));
        assert_eq!(reconnect_delay(5, 0.0), Duration::from_millis(30_000));
        assert_eq!(reconnect_delay(50, 0.0), Duration::from_millis(30_000));
        for attempts in 0..8u8 {
            let low = reconnect_delay(attempts, 0.0);
            let high = reconnect_delay(attempts, 1.0);
            assert!(high >= low);
            assert!(high <= low + low / 5 + Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod search_tests {
    use super::parse_search_results;
    use serde_json::json;

    #[test]
    fn search_results_are_parsed_once() {
        let value = json!({
            "messages": [{
                "id": 12,
                "channelId": 3,
                "channelName": "generelt",
                "userId": 7,
                "plainContent": "hej verden",
                "createdAt": 1700,
                "parentMessageId": 4
            }, { "id": 13 }],
            "files": [{
                "channelId": 3,
                "channelName": "generelt",
                "messageId": 12,
                "messageContent": "<p>fil her</p>",
                "file": { "originalName": "billede.png" }
            }],
            "truncated": true
        });
        let r = parse_search_results(&value);
        assert_eq!(r.messages.len(), 2);
        assert_eq!(r.messages[0].id, Some(12));
        assert_eq!(r.messages[0].channel_id, 3);
        assert_eq!(r.messages[0].channel_name, "generelt");
        assert_eq!(r.messages[0].user_id, Some(7));
        assert_eq!(r.messages[0].plain_content, "hej verden");
        assert_eq!(r.messages[0].created_at, Some(1700));
        assert_eq!(r.messages[0].parent_id, Some(4));
        assert_eq!(r.messages[1].channel_name, "kanal");
        assert_eq!(r.files.len(), 1);
        assert_eq!(r.files[0].name, "billede.png");
        assert_eq!(r.files[0].snippet, "fil her");
        assert_eq!(r.files[0].message_id, Some(12));
        assert!(r.truncated);
        assert!(!parse_search_results(&json!({})).truncated);
    }
}

#[cfg(test)]
mod admin_permission_tests {
    use super::*;

    #[test]
    fn rate_limit_permission_opens_admin_panel() {
        assert!(!can_open_admin(&["SEND_MESSAGES".to_string()]));
        assert!(can_open_admin(&["MANAGE_RATE_LIMITS".to_string()]));
        assert!(can_open_admin(&["*".to_string()]));
    }
}

#[cfg(test)]
mod connect_error_tests {
    use super::friendly_connect_error;

    #[test]
    fn timeout_has_a_clear_danish_message() {
        let text = friendly_connect_error("forbindelsen til serveren timede ud");
        assert!(text.contains("svarede ikke i tide"), "unexpected: {text}");
    }

    #[test]
    fn auth_message_does_not_come_from_a_bare_status_number() {
        let text = friendly_connect_error("channel 403 not found");
        assert!(!text.contains("adgang"), "unexpected: {text}");
        assert!(friendly_connect_error("HTTP 403 Forbidden").contains("ikke adgang"));
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;
    use sharkord_core::model::{Channel, DirectMessage, User};

    fn client() -> ClientState {
        ClientState {
            own_user_id: 1,
            users: vec![
                User { id: 1, name: "Alice".into(), ..Default::default() },
                User { id: 2, name: "Bob".into(), ..Default::default() },
            ],
            channels: vec![
                Channel { id: 10, kind: "TEXT".into(), name: "general".into(), ..Default::default() },
                Channel { id: 20, kind: "TEXT".into(), is_dm: true, ..Default::default() },
            ],
            direct_messages: vec![DirectMessage { channel_id: 20, user_id: 2, ..Default::default() }],
            ..Default::default()
        }
    }

    fn msg(id: i64, ch: i64, uid: Option<i64>, content: &str) -> Message {
        Message { id, channel_id: ch, user_id: uid, content: Some(content.into()), ..Default::default() }
    }

    fn prefs() -> Prefs {
        Prefs {
            notify_all_messages: false,
            notify_mentions_only: true,
            notify_dms: true,
            notify_replies: true,
            notify_plugins: true,
            notification_sounds: true,
            ..Prefs::default()
        }
    }

    #[test]
    fn mentions_and_preferences_gate_notifications() {
        let c = client();
        assert!(message_mentions_own(&c, &msg(1, 10, Some(2), "<p>hej @alice!</p>")));
        assert!(message_mentions_own(&c, &msg(1, 10, Some(2), "<span data-id=\"1\">@Alice</span>")));
        assert!(!message_mentions_own(&c, &msg(1, 10, Some(2), "<p>hej @alice2</p>")));
        let p = prefs();
        assert!(message_notification(&c, &p, &[], None, &msg(1, 10, Some(2), "<p>hej</p>")).is_none());
        let n = message_notification(&c, &p, &[], None, &msg(2, 10, Some(2), "<p>hej @alice!</p>")).expect("mention");
        assert!(n.title.contains("Bob") && n.title.contains("#general"), "{}", n.title);
        assert_eq!(n.body, "hej @alice!");
        assert!(n.sound);
        assert_eq!(n.channel_id, Some(10));
        assert_eq!(n.message_id, Some(2));
        assert!(message_notification(&c, &p, &[], None, &msg(3, 10, Some(1), "<p>@alice</p>")).is_none());
        let all = Prefs { notify_all_messages: true, notify_mentions_only: false, notify_dms: false, notify_replies: false, ..prefs() };
        assert!(message_notification(&c, &all, &[], None, &msg(4, 10, Some(2), "<p>hej</p>")).is_some());
    }

    #[test]
    fn replies_dm_and_plugin_notifications() {
        let mut c = client();
        c.messages.push(Message { id: 5, channel_id: 10, user_id: Some(1), ..Default::default() });
        let p = Prefs { notify_mentions_only: false, ..prefs() };
        let reply = Message { reply_to_message_id: Some(5), ..msg(6, 10, Some(2), "<p>svar</p>") };
        let n = message_notification(&c, &p, &[], None, &reply).expect("reply");
        assert!(n.body.contains("svar"));
        let no_reply = Prefs { notify_replies: false, notify_dms: false, ..p.clone() };
        assert!(message_notification(&c, &no_reply, &[], None, &reply).is_none());
        let thread = Message { parent_message_id: Some(5), ..msg(7, 10, Some(2), "<p>tråd svar</p>") };
        let n = message_notification(&c, &p, &[], None, &thread).expect("thread reply");
        assert!(n.title.contains("tråd"), "{}", n.title);
        assert_eq!(n.thread_parent_id, Some(5));
        assert_eq!(n.message_id, Some(7));
        let dm = msg(8, 20, Some(2), "<p>hemmeligt</p>");
        let n = message_notification(&c, &p, &[], None, &dm).expect("dm");
        assert!(n.title.contains("Privat besked"), "{}", n.title);
        let no_dm = Prefs { notify_dms: false, notify_replies: false, ..p.clone() };
        assert!(message_notification(&c, &no_dm, &[], None, &dm).is_none());
        let plugin = Message { plugin_id: Some("bot".into()), ..msg(9, 10, None, "<p>bot</p>") };
        assert!(message_notification(&c, &p, &[], None, &plugin).is_some());
        let no_plugin = Prefs { notify_plugins: false, ..p.clone() };
        assert!(message_notification(&c, &no_plugin, &[], None, &plugin).is_none());
        let all_no_plugin = Prefs { notify_all_messages: true, notify_plugins: false, ..p.clone() };
        assert!(message_notification(&c, &all_no_plugin, &[], None, &plugin).is_none());
    }
}
#[cfg(test)]
mod embed_hover_tests {
    use super::*;

    fn embed_message() -> Message {
        Message {
            id: 7,
            channel_id: 1,
            user_id: Some(1),
            content: Some("https://sharkord.com/#download".to_string()),
            created_at: 1_700_000_000_000,
            metadata: Some(serde_json::json!([{
                "kind": "open_graph",
                "title": "Sharkord",
                "description": "Self-hosted voice and text chat",
                "url": "https://sharkord.com/#download",
                "siteName": "Sharkord"
            }])),
            ..Default::default()
        }
    }

    /// Renders one message in a headless egui context, moves the pointer to
    /// `pointer`, optionally covers the pane with a foreground area, and
    /// returns the hovered message id and the toolbar rect (when it is shown).
    fn hover_state(
        message: &Message,
        pointer: egui::Pos2,
        cover: Option<egui::Rect>,
    ) -> (Option<i64>, Option<egui::Rect>) {
        let users: HashMap<i64, User> = HashMap::new();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 700.0));
        let ctx = egui::Context::default();
        let join = JoinData {
            own_user_id: 1,
            ..Default::default()
        };
        let mut state = SessionState::from_join(
            join,
            "https://chat.example".to_string(),
            "token".to_string(),
            Prefs::default(),
        );
        state.permissions = vec!["*".to_string()];
        let mut images = ImageCache::new();
        for _ in 0..4 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(pointer));
            let _ = ctx.run_ui(input, |ui| {
                let ctx_owned = ui.ctx().clone();
                let ctx: &egui::Context = &ctx_owned;
                egui::CentralPanel::default().show(ui, |ui| {
                    render_message_ex(
                        ui,
                        message,
                        &users,
                        &mut state,
                        ctx,
                        &cmd_tx,
                        &mut images,
                        false,
                    );
                });
                if let Some(rect) = cover {
                    egui::Area::new(egui::Id::new("test_cover"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(rect.min)
                        .show(ctx, |ui| {
                            ui.allocate_response(rect.size(), egui::Sense::click());
                        });
                }
            });
        }
        let toolbar = ctx.memory(|m| m.area_rect(egui::Id::new(("msg_actions", 7))));
        (state.hovered_message, toolbar)
    }

    fn hover_state_at(pointer: egui::Pos2) -> (Option<i64>, Option<egui::Rect>) {
        hover_state(&embed_message(), pointer, None)
    }

    fn hovered_message_at(pointer: egui::Pos2) -> Option<i64> {
        hover_state_at(pointer).0
    }

    #[test]
    fn the_action_toolbar_shows_over_a_link_preview_embed() {
        // Headless 1000x700 layout: the OpenGraph card covers roughly
        // x 60..277, y 50..139 in the message column. The card senses clicks,
        // which makes the row's hovered() false there.
        assert_eq!(hovered_message_at(egui::pos2(180.0, 100.0)), Some(7));
        // Plain text at the top of the message column still works.
        assert_eq!(hovered_message_at(egui::pos2(120.0, 28.0)), Some(7));
        // Empty space below the message must not activate the toolbar.
        assert_eq!(hovered_message_at(egui::pos2(180.0, 300.0)), None);
    }

    #[test]
    fn the_action_toolbar_opens_right_of_the_embed_and_across_the_row() {
        // To the right of the embed card, on the same row: the row owns the
        // whole column width, so the toolbar must open there too.
        let (hovered, toolbar) = hover_state_at(egui::pos2(600.0, 100.0));
        assert_eq!(hovered, Some(7));
        let toolbar = toolbar.expect("toolbar right of embed");
        // The toolbar sits right next to the embed card (which ends just past
        // x 277), not at the far right edge of the 1000 px pane.
        assert!(
            toolbar.left() > 277.0 && toolbar.left() <= 300.0,
            "toolbar not next to embed: {toolbar:?}"
        );
        // Same placement when the pointer is on the embed itself.
        let (hovered, on_embed) = hover_state_at(egui::pos2(180.0, 100.0));
        assert_eq!(hovered, Some(7));
        assert_eq!(on_embed.map(|r| r.left()), Some(toolbar.left()));
        // Far right of the row is still the same message row.
        assert_eq!(hovered_message_at(egui::pos2(900.0, 100.0)), Some(7));
        // Below the row is still empty space.
        assert_eq!(hovered_message_at(egui::pos2(600.0, 300.0)), None);
        assert_eq!(hovered_message_at(egui::pos2(180.0, 300.0)), None);
    }

    #[test]
    fn the_action_toolbar_hides_when_another_layer_covers_the_row() {
        // An open dialog or popup (a foreground area) over the message
        // suppresses the hover toolbar; the uncovered part of the row still
        // opens it.
        let cover = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(700.0, 200.0));
        let msg = embed_message();
        // The area rect stays in memory after the toolbar stops drawing, so
        // only the hover state is checked here.
        let (hovered, _) = hover_state(&msg, egui::pos2(180.0, 100.0), Some(cover));
        assert_eq!(hovered, None);
        assert_eq!(
            hover_state(&msg, egui::pos2(900.0, 100.0), Some(cover)).0,
            Some(7)
        );
    }

    #[test]
    fn the_action_toolbar_stays_inside_the_pane_on_a_full_width_message() {
        // A wrapped, long message fills the column. The toolbar may not stick
        // out past the right edge (1000 - 6 px margin) of the pane.
        let mut msg = embed_message();
        msg.metadata = None;
        msg.content = Some("hej ".repeat(300));
        let (hovered, toolbar) = hover_state(&msg, egui::pos2(500.0, 20.0), None);
        assert_eq!(hovered, Some(7));
        let toolbar = toolbar.expect("toolbar on full-width row");
        assert!(
            toolbar.right() <= 994.5 && toolbar.right() >= 990.0,
            "toolbar not clamped to the pane edge: {toolbar:?}"
        );
    }
}

#[cfg(test)]
mod reaction_emoji_tests {
    use super::*;

    #[test]
    fn native_emoji_glyph_resolves_shortcodes_and_raw_glyphs() {
        assert_eq!(native_emoji_glyph("joy").as_deref(), Some("😂"));
        assert_eq!(native_emoji_glyph("grinning").as_deref(), Some("😀"));
        assert_eq!(native_emoji_glyph("😂").as_deref(), Some("😂"));
        assert_eq!(native_emoji_glyph("❤️").as_deref(), Some("❤️"));
        assert_eq!(native_emoji_glyph("+1").as_deref(), Some("👍"));
        assert_eq!(native_emoji_glyph("thumbsup").as_deref(), Some("👍"));
        assert_eq!(native_emoji_glyph("thumbs_down").as_deref(), Some("👎"));
        assert_eq!(native_emoji_glyph("finnes_ikke"), None);
        assert_eq!(native_emoji_glyph(""), None);
    }

    #[test]
    fn emoji_display_falls_back_to_code_for_unknown_shortcodes() {
        assert_eq!(emoji_display("joy"), "😂");
        assert_eq!(emoji_display("😂"), "😂");
        assert_eq!(emoji_display("finnes_ikke"), ":finnes_ikke:");
    }

    /// The reaction chip must draw native emoji with the same colour texture
    /// as the picker; before, it fell back to egui's white outline glyph.
    #[test]
    fn reaction_chip_uses_the_colour_emoji_texture() {
        let message = Message {
            id: 7,
            channel_id: 1,
            user_id: Some(1),
            content: Some("<p>hej</p>".to_string()),
            created_at: 1_700_000_000_000,
            reactions: vec![serde_json::json!({ "emoji": "joy", "userId": 1 })],
            ..Default::default()
        };
        let users: HashMap<i64, User> = HashMap::new();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 700.0));
        let ctx = egui::Context::default();
        let join = JoinData {
            own_user_id: 1,
            ..Default::default()
        };
        let mut state = SessionState::from_join(
            join,
            "https://chat.example".to_string(),
            "token".to_string(),
            Prefs::default(),
        );
        state.permissions = vec!["*".to_string()];
        let mut images = ImageCache::new();
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(egui::pos2(120.0, 28.0)));
        let _ = ctx.run_ui(input, |ui| {
            let ctx_owned = ui.ctx().clone();
            let ctx: &egui::Context = &ctx_owned;
            egui::CentralPanel::default().show(ui, |ui| {
                render_message_ex(
                    ui,
                    &message,
                    &users,
                    &mut state,
                    ctx,
                    &cmd_tx,
                    &mut images,
                    false,
                );
            });
        });
        assert!(images.has_color_emoji_texture("😂"));
    }

    /// A custom server emoji with the same name as a native one ("fire") must
    /// never be drawn as the native emoji, even before its image has loaded.
    #[test]
    fn custom_emoji_wins_over_a_native_emoji_with_the_same_name() {
        let ctx = egui::Context::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut images = ImageCache::new();
        let join = JoinData {
            own_user_id: 1,
            ..Default::default()
        };
        let mut state = SessionState::from_join(
            join,
            "https://chat.example".to_string(),
            "token".to_string(),
            Prefs::default(),
        );
        state.emojis = vec![serde_json::json!({
            "name": "fire",
            "file": { "name": "fire.png" }
        })];
        assert_eq!(
            reaction_emoji_texture(&state, &mut images, &ctx, &cmd_tx, "fire"),
            None
        );
        assert!(!images.has_color_emoji_texture("🔥"));
    }
}
