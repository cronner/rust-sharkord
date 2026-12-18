use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use eframe::egui;
use serde_json::Value;
use sharkord_core::model::{Channel, DirectMessage, JoinData, Message, User};
use sharkord_core::state::{ClientState, SessionEvent};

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
const RAIL: egui::Color32 = egui::Color32::from_rgb(30, 31, 34); // #1e1f22
const CARD: egui::Color32 = egui::Color32::from_rgb(56, 58, 64); // #383a40 knapper/input
const CARD_DARK: egui::Color32 = egui::Color32::from_rgb(35, 36, 40); // #232428 bund/bokse
const BORDER: egui::Color32 = egui::Color32::from_rgb(63, 65, 71);
const TEXT: egui::Color32 = egui::Color32::from_rgb(242, 243, 245);
const TEXT_SOFT: egui::Color32 = egui::Color32::from_rgb(219, 222, 225);
const MUTED: egui::Color32 = egui::Color32::from_rgb(148, 155, 164);
const GREEN: egui::Color32 = egui::Color32::from_rgb(35, 165, 90);
const RED: egui::Color32 = egui::Color32::from_rgb(218, 55, 60);
const GREEN_BG: egui::Color32 = egui::Color32::from_rgb(36, 74, 54);
const RED_BG: egui::Color32 = egui::Color32::from_rgb(74, 40, 42);
const BLURPLE: egui::Color32 = egui::Color32::from_rgb(88, 101, 242);
const SEL_BG: egui::Color32 = egui::Color32::from_rgb(64, 66, 73);
const HOVER: egui::Color32 = egui::Color32::from_rgb(53, 55, 60);
const REACTED_BG: egui::Color32 = egui::Color32::from_rgb(58, 68, 145);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);

struct ServerPrompt {
    base_url: String,
    token: String,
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

/// Desktop-only view state on top of the shared `ClientState`.
struct SessionState {
    base_url: String,
    token: String,
    client: ClientState,
    is_admin: bool,
    permissions: Vec<String>,
    editing: Option<(i64, String)>,
    emoji_picker_for: Option<i64>,
    confirm_delete_message: Option<i64>,
    /// Mute choices made before joining a call (used while not in voice).
    pending_mic_muted: bool,
    pending_sound_muted: bool,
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
    media: MediaStore,
    input: String,
    input_focus: bool,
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
    thread_loading: bool,
    /// Left sidebar view: channels, direct messages or followed threads.
    sidebar_mode: SidebarMode,
    dm_search_open: bool,
    dm_search_query: String,
    followed_threads: Vec<FollowedThread>,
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
}

impl SessionState {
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
            pending_mic_muted: false,
            pending_sound_muted: false,
            composer_emoji_open: false,
            emoji_search: String::new(),
            emoji_category: 1,
            recent_emojis: Vec::new(),
            emoji_ignore_outside_click: false,
            composer_emoji_anchor: None,
            pinned_messages: None,
            media: MediaStore::default(),
            input: String::new(),
            input_focus: false,
            error: None,
            voice_view: None,
            local_voice_channel: None,
            voice_joined_at: None,
            voice_frames: HashMap::new(),
            voice_stats: None,
            voice_stats_open: false,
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
            thread_loading: false,
            sidebar_mode: SidebarMode::Channels,
            dm_search_open: false,
            dm_search_query: String::new(),
            followed_threads: Vec::new(),
            threads_loaded: false,
            threads_loading: false,
            threads_next_cursor: None,
            reply_target: None,
            scroll_to_message: None,
            hovered_message: None,
            image_viewer: None,
            user_popover: None,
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

pub struct SharkordApp {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<UiCommand>,
    ev_rx: mpsc::Receiver<UiEvent>,
    config: StoredConfig,
    base_url: String,
    identity: String,
    password: String,
    invite: String,
    loading: bool,
    auto_trying: bool,
    connect_error: Option<String>,
    server_prompt: Option<ServerPrompt>,
    server_password: String,
    state: Option<SessionState>,
    admin: AdminPanel,
    user_settings: UserSettingsPanel,
    add_category_open: bool,
    add_category_name: String,
    images: ImageCache,
    search_open: bool,
    search_focus: bool,
    search_query: String,
    search_results: Option<Value>,
    search_loading: bool,
    search_error: Option<String>,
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
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        cc.egui_ctx.set_style(style);

        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        crate::worker::spawn_worker(cmd_rx, ev_tx);

        let config = config::load();
        let base_url = if config.base_url.is_empty() {
            "http://localhost:4991".to_string()
        } else {
            config.base_url.clone()
        };

        let mut app = SharkordApp {
            cmd_tx,
            ev_rx,
            config: config.clone(),
            base_url,
            identity: config.identity.clone(),
            password: String::new(),
            invite: String::new(),
            loading: false,
            auto_trying: false,
            connect_error: None,
            server_prompt: None,
            server_password: String::new(),
            state: None,
            admin: AdminPanel::new(),
            user_settings: UserSettingsPanel::new(),
            add_category_open: false,
            add_category_name: String::new(),
            images: ImageCache::new(),
            search_open: false,
            search_focus: false,
            search_query: String::new(),
            search_results: None,
            search_loading: false,
            search_error: None,
        };

        if let Some(token) = config.token.as_ref().filter(|t| !t.is_empty()) {
            if !config.base_url.is_empty() {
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

    fn submit_connect(&mut self) {
        if self.loading {
            return;
        }
        let identity = self.identity.trim().to_string();
        let password = self.password.clone();
        if identity.is_empty() || password.is_empty() {
            self.connect_error = Some("Skriv både brugernavn og adgangskode.".to_string());
            return;
        }
        self.loading = true;
        self.auto_trying = false;
        self.connect_error = None;
        self.config.identity = identity.clone();
        self.config.base_url = self.base_url.trim().to_string();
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

    fn on_event(&mut self, ctx: &egui::Context, ev: UiEvent) {
        match ev {
            UiEvent::Connected {
                join,
                base_url,
                token,
                logo,
            } => {
                self.loading = false;
                self.auto_trying = false;
                self.connect_error = None;
                self.server_prompt = None;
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
                let _ = self.cmd_tx.send(UiCommand::RpcQuery {
                    key: "threads.followed".to_string(),
                    path: "threads.getFollowed".to_string(),
                    input: Some(serde_json::json!({})),
                });
            }
            UiEvent::ConnectError(message) => {
                self.loading = false;
                if self.auto_trying {
                    self.auto_trying = false;
                    self.config.token = None;
                    config::save(&self.config);
                }
                self.connect_error = Some(message);
            }
            UiEvent::NeedsServerPassword { base_url, token } => {
                self.loading = false;
                self.auto_trying = false;
                self.connect_error = None;
                self.server_password.clear();
                self.server_prompt = Some(ServerPrompt { base_url, token });
            }
            UiEvent::Messages {
                channel_id,
                messages,
            } => {
                if let Some(state) = self.state.as_mut() {
                    if state.set_messages(channel_id, messages) {
                        let _ = self.cmd_tx.send(UiCommand::MarkRead { channel_id });
                    }
                }
            }
            UiEvent::Session(event) => self.on_session_event(event),
            UiEvent::VoiceJoined { channel_id } => {
                if let Some(state) = self.state.as_mut() {
                    state.error = None;
                    state.local_voice_channel = Some(channel_id);
                    state.set_own_in_voice(channel_id);
                    state.voice_view = Some(channel_id);
                    state.voice_joined_at = Some(Instant::now());
                    state.voice_frames.clear();
                    state.voice_stats = None;
                }
            }
            UiEvent::VoiceLeft => {
                if let Some(state) = self.state.as_mut() {
                    state.leave_own_voice();
                    state.local_voice_channel = None;
                    state.voice_view = None;
                    state.voice_joined_at = None;
                    state.voice_frames.clear();
                    state.voice_stats = None;
                    state.voice_stats_open = false;
                }
            }
            UiEvent::VoiceEngine(ev) => {
                if let Some(state) = self.state.as_mut() {
                    match ev {
                        EngineEvent::Error(msg) => state.error = Some(msg),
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
                            state.voice_frames.insert(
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
            UiEvent::Disconnected(reason) => {
                self.state = None;
                self.admin.reset();
                self.user_settings.reset();
                self.add_category_open = false;
                self.loading = false;
                if reason != "afbrudt" {
                    let lower = reason.to_lowercase();
                    if lower.contains("password") {
                        self.connect_error =
                            Some("Adgangskoden blev ændret – log ind igen.".to_string());
                    } else if lower.contains("deleted") {
                        self.config.token = None;
                        config::save(&self.config);
                        self.connect_error = Some("Kontoen blev slettet.".to_string());
                    } else {
                        self.connect_error = Some(format!("Forbindelsen blev lukket: {reason}"));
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
                    self.search_results = Some(value);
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
                    config::save(&self.config);
                    self.connect_error =
                        Some("Adgangskoden er opdateret – log ind igen.".to_string());
                    self.user_settings.reset();
                    self.state = None;
                    let _ = self.cmd_tx.send(UiCommand::Disconnect);
                } else if key == "user.deleteOwn" {
                    self.config.token = None;
                    config::save(&self.config);
                    self.connect_error = Some("Din konto er slettet.".to_string());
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
                        state.error = Some(format!("kunne ikke hente beskeden: {error}"));
                    }
                    return;
                }
                if key == "threads.followed" || key == "threads.followed.more" {
                    if let Some(state) = self.state.as_mut() {
                        state.threads_loading = false;
                        state.threads_loaded = true;
                        state.error = Some(format!("kunne ikke hente tråde: {error}"));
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
                    state.select_channel(channel_id);
                    state.editing = None;
                    state.emoji_picker_for = None;
                    state.confirm_delete_message = None;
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
                    if state.selected_channel == Some(channel_id) {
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
        if let Some(state) = self.state.as_mut() {
            let mut mark_read: Option<i64> = None;
            match &event {
                SessionEvent::NewMessage(message) => {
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
                            if is_open && message.user_id != Some(own) {
                                thread.unread_count = 0;
                                thread.has_unread_mention = false;
                            } else if !is_open && message.user_id != Some(own) {
                                thread.unread_count = thread.unread_count.saturating_add(1);
                            }
                        }
                        if is_open && followed && message.user_id != Some(own) {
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
                _ => {}
            }
            state.apply(event);
            if let Some(parent) = mark_read {
                let _ = cmd_tx.send(UiCommand::RpcMutate {
                    key: "thread.read".to_string(),
                    path: "threads.markAsRead".to_string(),
                    input: Some(serde_json::json!({ "parentMessageId": parent })),
                    ok: String::new(),
                });
            }
            if own_left {
                state.voice_view = None;
                state.voice_joined_at = None;
                state.voice_frames.clear();
                state.voice_stats = None;
                state.voice_stats_open = false;
            }
        }
    }

    fn ui_connect(&mut self, ui: &mut egui::Ui) {
        let mut submit = false;
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.add_space(48.0);
            egui::Frame::none()
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .rounding(12.0)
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
                                "Serveren kræver en adgangskode."
                            } else {
                                "Velkommen tilbage! Log ind for at fortsætte."
                            })
                            .color(MUTED)
                            .size(13.0),
                        );
                    });
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        if self.server_prompt.is_some() {
                            field_label(ui, "Serveradgangskode");
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.server_password)
                                    .password(true)
                                    .desired_width(f32::INFINITY),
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
                                        egui::RichText::new("Fortsæt").color(WHITE).strong(),
                                    )
                                    .fill(BLURPLE)
                                    .min_size(egui::vec2(ui.available_width(), 38.0)),
                                )
                                .clicked()
                            {
                                submit = true;
                            }
                        } else {
                            field_label(ui, "Server-URL");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.base_url)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("http://localhost:4991"),
                            );
                            ui.add_space(10.0);
                            field_label(ui, "Brugernavn");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.identity)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(10.0);
                            field_label(ui, "Adgangskode");
                            let pw = ui.add(
                                egui::TextEdit::singleline(&mut self.password)
                                    .password(true)
                                    .desired_width(f32::INFINITY),
                            );
                            if pw.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit = true;
                            }
                            ui.add_space(10.0);
                            field_label(ui, "Invitation (valgfri)");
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
                                        egui::RichText::new("Log ind").color(WHITE).strong(),
                                    )
                                    .fill(BLURPLE)
                                    .min_size(egui::vec2(ui.available_width(), 38.0)),
                                )
                                .clicked()
                            {
                                submit = true;
                            }
                        }
                    });
                    if self.loading {
                        ui.add_space(12.0);
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.label(egui::RichText::new("Forbinder...").color(MUTED).size(12.0));
                        });
                    }
                    if let Some(err) = self.connect_error.clone() {
                        ui.add_space(10.0);
                        egui::Frame::none()
                            .fill(RED_BG)
                            .rounding(6.0)
                            .inner_margin(8.0)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.colored_label(
                                    egui::Color32::from_rgb(248, 160, 160),
                                    format!("Fejl: {err}"),
                                );
                            });
                    }
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new("Version 0.1.0 · ikke tilknyttet Sharkord")
                                .color(MUTED)
                                .size(11.0),
                        );
                    });
                });
        });

        if submit && !self.loading {
            if let Some((base_url, token)) = self
                .server_prompt
                .as_ref()
                .map(|p| (p.base_url.clone(), p.token.clone()))
            {
                if !self.server_password.is_empty() {
                    let server_password = self.server_password.clone();
                    self.loading = true;
                    self.connect_error = None;
                    let _ = self.cmd_tx.send(UiCommand::Connect {
                        base_url,
                        identity: String::new(),
                        password: String::new(),
                        invite: String::new(),
                        server_password: Some(server_password),
                        saved_token: Some(token),
                    });
                }
            } else {
                self.submit_connect();
            }
        }
    }

    fn ui_thread_panel(&mut self, ctx: &egui::Context, images: &mut ImageCache) {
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
            egui::SidePanel::right("thread_panel")
                .resizable(false)
                .exact_width(380.0)
                .frame(egui::Frame::none().fill(SIDEBAR))
                .show(ctx, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(egui::RichText::new("🧵").size(15.0));
                        ui.label(
                            egui::RichText::new("Tråd")
                                .strong()
                                .size(15.0)
                                .color(TEXT),
                        );
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.add_space(8.0);
                                if ui.small_button("Luk").clicked() {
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
                                egui::RichText::new("Henter besked...")
                                    .color(MUTED)
                                    .size(12.5),
                            );
                        });
                    } else {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new("Kunne ikke hente beskeden.")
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
        egui::SidePanel::right("thread_panel")
            .resizable(false)
            .exact_width(380.0)
            .frame(egui::Frame::none().fill(SIDEBAR))
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("🧵").size(15.0));
                    ui.label(
                        egui::RichText::new("Tråd")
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
                        if ui.small_button("Luk").clicked() {
                            close = true;
                        }
                        let follow_label = if is_followed { "Følger" } else { "Følg" };
                        if ui
                            .small_button(follow_label)
                            .on_hover_text(if is_followed {
                                "Slå følge fra"
                            } else {
                                "Følg tråden og få nye svar vist i sidebaren"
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
                        egui::Frame::none()
                            .fill(CARD_DARK)
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let author = parent
                                    .user_id
                                    .map(|id| state.user_name(id))
                                    .unwrap_or_else(|| {
                                        if parent.plugin_id.is_some() {
                                            "Plugin".to_string()
                                        } else {
                                            "Ukendt".to_string()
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
                                ui.label(egui::RichText::new("Henter svar...").color(MUTED));
                            });
                        } else if replies.is_empty() {
                            ui.add_space(18.0);
                            ui.vertical_centered(|ui| {
                                ui.label(egui::RichText::new("💬").size(24.0).color(MUTED));
                                ui.label(
                                    egui::RichText::new("Ingen svar endnu.")
                                        .color(TEXT_SOFT)
                                        .size(13.0),
                                );
                                ui.label(
                                    egui::RichText::new("Vær den første til at svare.")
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
                egui::Frame::none()
                    .inner_margin(egui::Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 64.0).max(80.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut state.thread_input)
                                    .hint_text("Svar i tråden...")
                                    .desired_width(width)
                                    .text_color(TEXT),
                            );
                            let enter = resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let ready = !state.thread_input.trim().is_empty();
                            let clicked = ui
                                .add_enabled(
                                    ready,
                                    egui::Button::new(
                                        egui::RichText::new("Send").color(WHITE).strong(),
                                    )
                                    .fill(if ready { BLURPLE } else { SEL_BG }),
                                )
                                .clicked();
                            if (enter || clicked) && ready {
                                let mut content = std::mem::take(&mut state.thread_input);
                                if state.prefs.convert_ascii_emoji {
                                    content = convert_ascii_emoji(&content);
                                }
                                let _ = cmd_tx.send(UiCommand::SendMessage {
                                    channel_id,
                                    content,
                                    reply_to: None,
                                    parent_message_id: Some(parent_id),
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
        egui::Window::new("Søg i beskeder")
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .default_height(460.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Søg i beskeder")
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
                    egui::RichText::new("Søg i beskeder og filer (2-24 tegn). Ctrl+K åbner denne dialog.")
                        .color(MUTED)
                        .size(12.0),
                );
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("Søg efter indhold...")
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
                            egui::Button::new(egui::RichText::new("Søg").color(WHITE).strong())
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
                                egui::RichText::new("Skriv mindst 2 tegn og tryk Enter for at søge.")
                                    .color(MUTED)
                                    .size(12.0),
                            );
                            return;
                        };
                        let messages = results
                            .get("messages")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let files = results
                            .get("files")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if messages.is_empty() && files.is_empty() {
                            ui.label(
                                egui::RichText::new("Ingen resultater.").color(MUTED),
                            );
                        }
                        if !messages.is_empty() {
                            ui.label(
                                egui::RichText::new(format!("BESKEDER ({})", messages.len()))
                                    .color(MUTED)
                                    .size(11.0)
                                    .strong(),
                            );
                        }
                        for m in &messages {
                            let channel_id =
                                m.get("channelId").and_then(Value::as_i64).unwrap_or(0);
                            let channel_name = m
                                .get("channelName")
                                .and_then(Value::as_str)
                                .unwrap_or("kanal");
                            let author = m
                                .get("userId")
                                .and_then(Value::as_i64)
                                .and_then(|id| users.get(&id).cloned())
                                .unwrap_or_else(|| "Ukendt".to_string());
                            let content = m
                                .get("plainContent")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let time = m
                                .get("createdAt")
                                .and_then(Value::as_i64)
                                .and_then(|ms| Local.timestamp_millis_opt(ms).single())
                                .map(|t| t.format("%d-%m-%Y %H:%M").to_string())
                                .unwrap_or_default();
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("#{channel_name}"))
                                        .color(BLURPLE)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    egui::RichText::new(&author)
                                        .color(TEXT)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    egui::RichText::new(&time).color(MUTED).size(11.0),
                                );
                            });
                            ui.label(
                                egui::RichText::new(truncate_chars(&content, 180))
                                    .color(TEXT_SOFT)
                                    .size(13.0),
                            );
                            if ui.small_button("Gå til besked").clicked() {
                                let message_id = m.get("id").and_then(Value::as_i64);
                                let parent_id = m.get("parentMessageId").and_then(Value::as_i64);
                                jump = Some((channel_id, message_id, parent_id));
                            }
                            ui.separator();
                        }
                        if !files.is_empty() {
                            ui.label(
                                egui::RichText::new(format!("FILER ({})", files.len()))
                                    .color(MUTED)
                                    .size(11.0)
                                    .strong(),
                            );
                        }
                        for f in &files {
                            let channel_id =
                                f.get("channelId").and_then(Value::as_i64).unwrap_or(0);
                            let channel_name = f
                                .get("channelName")
                                .and_then(Value::as_str)
                                .unwrap_or("kanal");
                            let file = f.get("file");
                            let name = file
                                .and_then(|v| v.get("originalName").or_else(|| v.get("name")))
                                .and_then(Value::as_str)
                                .unwrap_or("fil");
                            let snippet = f
                                .get("messageContent")
                                .and_then(Value::as_str)
                                .map(sharkord_core::html::html_to_text)
                                .unwrap_or_default();
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("#{channel_name}"))
                                        .color(BLURPLE)
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(
                                    egui::RichText::new(format!("📎 {name}"))
                                        .color(TEXT)
                                        .size(12.5),
                                );
                            });
                            if !snippet.is_empty() {
                                ui.label(
                                    egui::RichText::new(truncate_chars(&snippet, 140))
                                        .color(MUTED)
                                        .size(12.0),
                                );
                            }
                            if ui.small_button("Gå til fil").clicked() {
                                let message_id = f.get("messageId").and_then(Value::as_i64);
                                jump = Some((channel_id, message_id, None));
                            }
                            ui.separator();
                        }
                        if results.get("truncated").and_then(Value::as_bool) == Some(true) {
                            ui.label(
                                egui::RichText::new(
                                    "Resultatet er afkortet – skriv en mere præcis søgning.",
                                )
                                .color(MUTED)
                                .size(11.5),
                            );
                        }
                    });
                if ui.button("Luk").clicked() {
                    close = true;
                }
            });
        if do_search {
            let query = self.search_query.trim().to_lowercase();
            if query.chars().count() < 2 || query.chars().count() > 24 {
                self.search_error =
                    Some("Søgningen skal være på 2 til 24 tegn.".to_string());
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

    fn ui_session(&mut self, ctx: &egui::Context) {
        let cmd_tx = self.cmd_tx.clone();
        let mut images = std::mem::take(&mut self.images);
        let mut open_user_settings = false;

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
        egui::SidePanel::left("channel_panel")
            .resizable(false)
            .exact_width(240.0)
            .frame(egui::Frame::none().fill(SIDEBAR))
            .show(ctx, |ui| {
                let Some(state) = self.state.as_mut() else {
                    return;
                };
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);

                egui::Frame::none()
                    .fill(SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(12, 0))
                    .show(ui, |ui| {
                        ui.set_height(48.0);
                        ui.horizontal_centered(|ui| {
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
                                resp.on_hover_text("Serverindstillinger")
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
                                                    egui::Button::new("Tilføj kategori"),
                                                )
                                                .clicked()
                                            {
                                                self.add_category_open = true;
                                                self.add_category_name.clear();
                                                ui.close_menu();
                                            }
                                            if can_open_admin(&state.permissions)
                                                && ui.button("Serverindstillinger").clicked()
                                            {
                                                self.user_settings.close();
                                                self.admin.open_and_load(&cmd_tx);
                                                ui.close_menu();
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
                                                && ui.button("Kanaler & kategorier").clicked()
                                            {
                                                self.user_settings.close();
                                                self.admin.open_channels();
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui
                                                .button(
                                                    egui::RichText::new("Log ud / skift server")
                                                        .color(egui::Color32::from_rgb(
                                                            230, 90, 90,
                                                        )),
                                                )
                                                .on_hover_text(
                                                    "Log ud til login-skærmen, hvor du kan skrive en anden Server-URL",
                                                )
                                                .clicked()
                                            {
                                                let _ = cmd_tx.send(UiCommand::Disconnect);
                                                ui.close_menu();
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
                egui::Frame::none()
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
                                "Direct Messages",
                                Some(dm_unread),
                            )
                            .on_hover_text(if selected {
                                "Luk Direct Messages"
                            } else {
                                "Åbn Direct Messages"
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
                            "Threads",
                            Some(threads_unread),
                        )
                        .on_hover_text(if selected {
                            "Luk Threads"
                        } else {
                            "Åbn Threads"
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
                egui::TopBottomPanel::bottom("sidebar_bottom")
                    .resizable(false)
                    .frame(egui::Frame::none())
                    .show_inside(ui, |ui| {
                        if let Some(vc) = state.local_voice_channel {
                            let name = state
                                .channels
                                .iter()
                                .find(|c| c.id == vc)
                                .map(|c| c.name.clone())
                                .unwrap_or_else(|| format!("Kanal {vc}"));
                            let elapsed = state.voice_elapsed(vc).unwrap_or_default();
                            let mut leave_clicked = false;
                            egui::Frame::none()
                                .fill(CARD_DARK)
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            let voice_resp = ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new("● Stemme forbundet")
                                                            .color(GREEN)
                                                            .size(12.0)
                                                            .strong(),
                                                    )
                                                    .sense(egui::Sense::click()),
                                                )
                                                .on_hover_text(if state.voice_stats_open {
                                                    "Skjul transport-statistik"
                                                } else {
                                                    "Vis transport-statistik"
                                                });
                                            if voice_resp.hovered() {
                                                ui.ctx()
                                                    .set_cursor_icon(egui::CursorIcon::PointingHand);
                                            }
                                            if voice_resp.clicked() {
                                                state.voice_stats_open = !state.voice_stats_open;
                                            }
                                            ui.label(
                                                egui::RichText::new(truncate_chars(
                                                    &format!("{name} / {}", state.server_name),
                                                    28,
                                                ))
                                                .color(MUTED)
                                                .size(11.0),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("Afbryd")
                                                                .color(WHITE)
                                                                .size(12.0),
                                                        )
                                                        .fill(RED),
                                                    )
                                                    .on_hover_text("Afbryd opkaldet")
                                                    .clicked()
                                                {
                                                    leave_clicked = true;
                                                }
                                                if !elapsed.is_empty() {
                                                    ui.label(
                                                        egui::RichText::new(elapsed)
                                                            .color(MUTED)
                                                            .size(11.0),
                                                    );
                                                }
                                            },
                                        );
                                    });
                                });
                            if leave_clicked {
                                let _ = cmd_tx.send(UiCommand::LeaveVoice);
                            }
                        }

                        let own_name = state.user_name(state.own_user_id);
                        let own_id = state.own_user_id;
                        let voice_channel = state.local_voice_channel;
                        let own_state = voice_channel
                            .and_then(|vc| {
                                state
                                    .voice_users
                                    .get(&vc)
                                    .and_then(|m| m.get(&state.own_user_id))
                            })
                            .cloned()
                            .unwrap_or_default();
                        let in_voice = voice_channel.is_some();
                        let display_mic_muted = if in_voice {
                            own_state.mic_muted
                        } else {
                            state.pending_mic_muted
                        };
                        let display_sound_muted = if in_voice {
                            own_state.sound_muted
                        } else {
                            state.pending_sound_muted
                        };
                        let own_status_label = state
                            .users
                            .iter()
                            .find(|u| u.id == state.own_user_id)
                            .and_then(|u| u.status.as_deref())
                            .map(|s| match s {
                                "idle" => "Fraværende",
                                "offline" => "Offline",
                                _ => "Online",
                            })
                            .unwrap_or("Online");
                        let mut toggle: Option<(bool, bool)> = None;
                        egui::Frame::none()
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
                                        .on_hover_text("Vis profil");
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
                                            .on_hover_text("Vis profil");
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
                                            "Sharkord viser status automatisk (online/offline). Der findes ikke en statusmenu i Sharkord.",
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
                                                "Brugerindstillinger",
                                            )
                                            .clicked()
                                            {
                                                self.admin.close();
                                                open_user_settings = true;
                                            }
                                            if ui_icon_button(
                                                ui,
                                                UiIcon::Headphones,
                                                true,
                                                display_sound_muted,
                                                if display_sound_muted {
                                                    "Slå lyd til"
                                                } else {
                                                    "Slå lyd fra"
                                                },
                                            )
                                            .clicked()
                                            {
                                                if in_voice {
                                                    toggle = Some((
                                                        own_state.mic_muted,
                                                        !own_state.sound_muted,
                                                    ));
                                                } else {
                                                    state.pending_sound_muted =
                                                        !state.pending_sound_muted;
                                                }
                                            }
                                            if ui_icon_button(
                                                ui,
                                                UiIcon::Mic,
                                                true,
                                                display_mic_muted,
                                                if display_mic_muted {
                                                    "Slå mikrofonen til"
                                                } else {
                                                    "Slå mikrofonen fra"
                                                },
                                            )
                                            .clicked()
                                            {
                                                if in_voice {
                                                    toggle = Some((
                                                        !own_state.mic_muted,
                                                        own_state.sound_muted,
                                                    ));
                                                } else {
                                                    state.pending_mic_muted =
                                                        !state.pending_mic_muted;
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                        if let (Some(vc), Some((mic_muted, sound_muted))) =
                            (voice_channel, toggle)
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
                                            egui::RichText::new(
                                                category.name.to_uppercase(),
                                            )
                                            .color(MUTED)
                                            .size(11.0)
                                            .strong(),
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
                                                        .on_hover_text("Tilføj kanal")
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
                                            egui::RichText::new("ANDRE")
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
                                        egui::RichText::new("Ingen kanaler")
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
                                                egui::RichText::new("DIRECT MESSAGES")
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
                                                            "Luk søgning"
                                                        } else {
                                                            "Start ny samtale"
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
                                                    .hint_text("Søg bruger...")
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
                                                    egui::RichText::new("Ingen brugere tilgængelige")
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
                                                egui::RichText::new("Ingen direkte beskeder endnu")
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
                                                egui::RichText::new("THREADS")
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
                                                        .on_hover_text("Opdatér tråde")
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
                                                    egui::RichText::new("Henter tråde...")
                                                        .color(MUTED)
                                                        .size(12.0),
                                                );
                                            });
                                        } else if state.followed_threads.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    "Tråde, du følger, vises her",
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
                                                            egui::RichText::new("Hent flere")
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
        self.ui_thread_panel(ctx, &mut images);

        // Member list on the right, grouped like Discord.
        egui::SidePanel::right("member_panel")
            .resizable(false)
            .exact_width(220.0)
            .frame(egui::Frame::none().fill(SIDEBAR))
            .show(ctx, |ui| {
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
                                            " (dig)"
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
                                        let resp = resp.on_hover_text("Vis profil");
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

        // Chat / voice area.
        let mut open_search = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG))
            .show(ctx, |ui| {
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
                        let elapsed = state.voice_elapsed(vc);
                        egui::TopBottomPanel::top("chat_header")
                            .resizable(false)
                            .exact_height(48.0)
                            .frame(
                                egui::Frame::none()
                                    .fill(BG)
                                    .inner_margin(egui::Margin::symmetric(16, 0)),
                            )
                            .show_inside(ui, |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new("🔊")
                                            .size(17.0)
                                            .color(MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(&channel_name)
                                            .strong()
                                            .size(15.5)
                                            .color(TEXT),
                                    );
                                    if let Some(t) = elapsed {
                                        ui.label(
                                            egui::RichText::new(t)
                                                .color(GREEN)
                                                .size(12.0),
                                        );
                                    }
                                });
                            });
                        let (line, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(line, 0.0, egui::Color32::from_rgb(30, 31, 34));
                        render_voice_view(ui, state, vc, &cmd_tx, &mut images);
                        return;
                    }
                    state.voice_view = None;
                }

                let Some(selected_id) = state.selected_channel else {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new("Vælg en kanal eller samtale til venstre")
                                .color(MUTED),
                        );
                    });
                    return;
                };

                let title = channel_title(state, selected_id);
                let is_dm = state.dm_for_channel(selected_id).is_some();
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

                egui::TopBottomPanel::top("chat_header")
                    .resizable(false)
                    .exact_height(48.0)
                    .frame(
                        egui::Frame::none()
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(16, 0)),
                    )
                    .show_inside(ui, |ui| {
                        let wide_header = ui.ctx().screen_rect().width() >= 1160.0;
                        ui.horizontal_centered(|ui| {
                            ui.label(
                                egui::RichText::new(if is_dm { "@" } else { "#" })
                                    .size(20.0)
                                    .color(MUTED),
                            );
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
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("📌").size(15.0),
                                            )
                                            .fill(egui::Color32::TRANSPARENT)
                                            .stroke(egui::Stroke::NONE),
                                        )
                                        .on_hover_text("Vis pinnede beskeder")
                                        .clicked()
                                    {
                                        let _ = cmd_tx.send(UiCommand::GetPinned {
                                            channel_id: selected_id,
                                        });
                                    }
                                    let (search_label, search_w) = if wide_header {
                                        ("🔍  Søg   Ctrl+K", 182.0)
                                    } else {
                                        ("🔍  Søg", 104.0)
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
                                        .on_hover_text("Søg i beskeder og filer (Ctrl+K)")
                                        .clicked()
                                    {
                                        open_search = true;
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
                    egui::Window::new("Slet besked")
                        .collapsible(false)
                        .resizable(false)
                        .pivot(egui::Align2::CENTER_CENTER)
                        .default_pos(ui.ctx().screen_rect().center())
                        .show(ui.ctx(), |ui| {
                            ui.label("Er du sikker på, at du vil slette denne besked?");
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("Ja, slet").color(WHITE),
                                        )
                                        .fill(RED),
                                    )
                                    .clicked()
                                {
                                    confirmed = true;
                                }
                                if ui.button("Annuller").clicked() {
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

                egui::Frame::none()
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 0,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        if let Some(err) = state.error.clone() {
                            ui.add_space(8.0);
                            egui::Frame::none()
                                .fill(RED_BG)
                                .rounding(6.0)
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
                            format!("Send en besked til @{display_name}")
                        } else {
                            format!("Send en besked til #{display_name}")
                        };
                        egui::TopBottomPanel::bottom("chat_input")
                            .resizable(false)
                            .frame(
                                egui::Frame::none()
                                    .inner_margin(egui::Margin::symmetric(0, 14)),
                            )
                            .show_inside(ui, |ui| {
                                egui::Frame::none()
                                    .fill(CARD)
                                    .rounding(8.0)
                                    .inner_margin(egui::Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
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
                                                    egui::RichText::new(format!(
                                                        "↪ Svar til {target_name}"
                                                    ))
                                                    .color(MUTED)
                                                    .size(11.5),
                                                );
                                                if ui.small_button("Annuller").clicked() {
                                                    state.reply_target = None;
                                                }
                                            });
                                        }
                                        ui.horizontal(|ui| {
                                            let width = (ui.available_width() - 100.0).max(60.0);
                                            let resp = ui.add(
                                                egui::TextEdit::singleline(&mut state.input)
                                                    .frame(false)
                                                    .hint_text(hint)
                                                    .desired_width(width)
                                                    .text_color(TEXT),
                                            );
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
                                            if emoji_resp
                                                .on_hover_text("Vælg emoji")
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
                                            let ready = !state.input.trim().is_empty();
                                            let clicked = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Send")
                                                            .color(WHITE)
                                                            .strong(),
                                                    )
                                                    .fill(if ready { BLURPLE } else { SEL_BG }),
                                                )
                                                .clicked();

                                            if (enter || clicked) && ready {
                                                let mut content =
                                                    std::mem::take(&mut state.input);
                                                if state.prefs.convert_ascii_emoji {
                                                    content = convert_ascii_emoji(&content);
                                                }
                                                state.error = None;
                                                let reply_to = state.reply_target.take();
                                                let _ = cmd_tx.send(UiCommand::SendMessage {
                                                    channel_id: selected_id,
                                                    content,
                                                    reply_to,
                                                    parent_message_id: None,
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
                                        egui::RichText::new("Henter beskeder...")
                                            .color(MUTED),
                                    );
                                } else if messages.is_empty() {
                                    ui.label(
                                        egui::RichText::new(
                                            "Ingen beskeder endnu. Skriv den første besked herunder.",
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
            config::save(&self.config);
        }

        // Pinned messages window.
        if let Some(state) = self.state.as_mut() {
            if let Some(pinned) = state.pinned_messages.clone() {
                let mut keep_open = true;
                let mut close_clicked = false;
                let mut unpin: Option<i64> = None;
                egui::Window::new(format!("Pinnede beskeder ({})", pinned.len()))
                    .title_bar(false)
                    .default_width(420.0)
                    .collapsible(false)
                    .pivot(egui::Align2::CENTER_CENTER)
                    .default_pos(ctx.screen_rect().center())
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Pinnede beskeder ({})",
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
                            ui.weak("Ingen pinnede beskeder i denne kanal.");
                        }
                        let can_pin = has_permission(&state.permissions, "PIN_MESSAGES");
                        for m in &pinned {
                            let author = state.user_name(m.user_id.unwrap_or(0));
                            let text = m.plain_text();
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(author);
                                ui.label(":");
                                if text.is_empty() && !m.files.is_empty() {
                                    ui.label(egui::RichText::new("(vedhæftet fil)").italics());
                                } else {
                                    ui.label(text);
                                }
                            });
                            if can_pin && ui.small_button("Fjern pin").clicked() {
                                unpin = Some(m.id);
                            }
                            ui.separator();
                        }
                        if ui.button("Luk").clicked() {
                            close_clicked = true;
                        }
                    });
                if let Some(message_id) = unpin {
                    let _ = cmd_tx.send(UiCommand::TogglePin { message_id });
                }
                if !keep_open || close_clicked {
                    state.pinned_messages = None;
                }
            }
        }

        // Add category dialog.
        if self.add_category_open {
            let mut keep_open = true;
            egui::Window::new("Tilføj kategori")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .pivot(egui::Align2::CENTER_CENTER)
                .default_pos(ctx.screen_rect().center())
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Tilføj kategori")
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
                    ui.label("Navn på kategori");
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
                            egui::Button::new("Opret"),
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
            config::save(&self.config);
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
                config::save(&self.config);
                if let Some(state) = self.state.as_mut() {
                    state.screen_quality = screen_quality_from_prefs(&prefs);
                    state.media.hardware_acceleration = prefs.hardware_acceleration;
                    state.media.gpu_name = prefs.gpu_name.clone();
                }
            }
        }
        if let Some(state) = self.state.as_mut() {
            if state.composer_emoji_open {
                let screen = ctx.screen_rect();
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
        "idle" => ("Fraværende", egui::Color32::from_rgb(240, 180, 60)),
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
        .constrain_to(ctx.screen_rect())
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .rounding(8.0)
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
                        Some(("Bannet", RED))
                    } else if is_deleted {
                        Some(("Slettet", MUTED))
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
                                        egui::Frame::none()
                                            .fill(bg)
                                            .stroke(egui::Stroke::new(1.0, *color))
                                            .rounding(4.0)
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
                            egui::RichText::new(format!("Medlem siden {member_since}"))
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
                                        "Moderér",
                                    )
                                {
                                    moderate_clicked = true;
                                }
                                if show_dm
                                    && popover_icon_button(
                                        ui,
                                        crate::icons::LineIcon::MessageSquare,
                                        "Send DM",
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
    let resp = egui::Frame::none()
        .fill(egui::Color32::from_rgb(30, 31, 34))
        .rounding(4.0)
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
    egui::Frame::none()
        .fill(egui::Color32::from_rgb(30, 31, 34))
        .rounding(4.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(&stream.label)
                        .color(TEXT)
                        .size(11.5)
                        .strong(),
                );
                stat_pill(
                    ui,
                    "Rate",
                    &format_bitrate_bps(stream.bitrate_bps),
                    "Hvor meget data denne strøm sender eller modtager lige nu.",
                    TEXT,
                );
                stat_pill(
                    ui,
                    "Data",
                    &format_data_bytes(stream.bytes),
                    "Samlet datamængde for denne strøm.",
                    TEXT,
                );
                stat_pill(
                    ui,
                    "Pakker",
                    &stream.packets.to_string(),
                    "Samlet antal RTP-pakker for denne strøm.",
                    TEXT,
                );
                if let Some(loss) = stream.loss_pct {
                    stat_pill(
                        ui,
                        "Tab",
                        &format_opt_pct(Some(loss)),
                        "Hvor stor en del af pakkerne i denne strøm der er tabt.",
                        loss_tone(Some(loss)),
                    );
                }
                if let Some(rtt) = stream.rtt_ms {
                    stat_pill(
                        ui,
                        "RTT",
                        &format_opt_ms(Some(rtt)),
                        "Tid for en pakke frem og tilbage på denne strøm.",
                        TEXT,
                    );
                }
                if stream.nacks > 0 {
                    stat_pill(
                        ui,
                        "NACK",
                        &stream.nacks.to_string(),
                        "Antal anmodninger om at sende tabte pakker igen.",
                        MUTED,
                    );
                }
                if stream.plis > 0 {
                    stat_pill(
                        ui,
                        "PLI",
                        &stream.plis.to_string(),
                        "Antal anmodninger om et nyt nøglebillede i videoen.",
                        MUTED,
                    );
                }
                if stream.firs > 0 {
                    stat_pill(
                        ui,
                        "FIR",
                        &stream.firs.to_string(),
                        "Antal anmodninger om at genstarte videobilledet.",
                        MUTED,
                    );
                }
            });
        });
}

fn transport_stats_section(ui: &mut egui::Ui, stats: &VoiceTransportStats) {
    egui::Frame::none()
        .fill(CARD_DARK)
        .stroke(egui::Stroke::new(1.0, BORDER))
        .rounding(6.0)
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
                    &stats.state,
                    "Om forbindelsen til denne transport er sat op.",
                    transport_tone(&stats.state),
                );
                stat_pill(
                    ui,
                    "ICE",
                    &stats.ice,
                    "ICE finder den netværksrute, som lyd og video skal bruge.",
                    transport_tone(&stats.ice),
                );
                stat_pill(
                    ui,
                    "DTLS",
                    &stats.dtls,
                    "DTLS krypterer forbindelsen mellem dig og serveren.",
                    transport_tone(&stats.dtls),
                );
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                stat_pill(
                    ui,
                    "Sendt nu",
                    &format_bitrate_bps(stats.bitrate_sent_bps),
                    "Hvor meget data du sender lige nu over denne transport.",
                    TEXT,
                );
                stat_pill(
                    ui,
                    "Modtaget nu",
                    &format_bitrate_bps(stats.bitrate_received_bps),
                    "Hvor meget data du modtager lige nu over denne transport.",
                    TEXT,
                );
                stat_pill(
                    ui,
                    "RTT",
                    &format_opt_ms(stats.rtt_ms),
                    "Hvor lang tid en pakke tager frem og tilbage (rundtur-tid).",
                    TEXT,
                );
                if let Some(bps) = stats.available_out_bps {
                    stat_pill(
                        ui,
                        "Ledig ud",
                        &format_bitrate_bps(bps),
                        "Skøn over hvor meget båndbredde du kan sende med.",
                        TEXT,
                    );
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                stat_pill(
                    ui,
                    "Sendt",
                    &format_data_bytes(stats.bytes_sent),
                    "Samlet datamængde sendt over denne transport.",
                    TEXT,
                );
                stat_pill(
                    ui,
                    "Modtaget",
                    &format_data_bytes(stats.bytes_received),
                    "Samlet datamængde modtaget over denne transport.",
                    TEXT,
                );
                stat_pill(
                    ui,
                    "Tab sendt",
                    &format_opt_pct(stats.loss_sent_pct),
                    "Hvor stor en del af de sendte pakker der er tabt.",
                    loss_tone(stats.loss_sent_pct),
                );
                stat_pill(
                    ui,
                    "Tab modtaget",
                    &format_opt_pct(stats.loss_received_pct),
                    "Hvor stor en del af de modtagne pakker der er tabt.",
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
                _ => "Ingen valgt netværksrute endnu (ICE er ikke færdig).".to_string(),
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(route)
                        .monospace()
                        .size(10.5)
                        .color(MUTED),
                ),
            )
            .on_hover_text("Den valgte netværksrute: din adresse → serverens adresse.");
            if stats.streams.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("Ingen mediestrømme rapporteret endnu.")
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
    egui::Window::new("Transport-statistik")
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
                    egui::RichText::new("Transport-statistik")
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
                egui::RichText::new("Live tal fra lyd- og videoforbindelsen. Opdateres ca. hvert sekund.")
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
                    egui::RichText::new("Venter på første måling fra motoren ...")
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
        ui.label(egui::RichText::new("Opløsning").color(MUTED).size(12.0));
        let res_label = format!("{}x{}", prefs.screen_width, prefs.screen_height);
        egui::ComboBox::from_id_salt((id_prefix, "res"))
            .selected_text(res_label)
            .width(106.0)
            .show_ui(ui, |ui| {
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
            })
            .response
            .on_hover_text(
                "Hvor skarpt skærmbilledet er. Vælg 2560x1440 (1440p) for 1440p.",
            );
        ui.label(egui::RichText::new("FPS").color(MUTED).size(12.0));
        egui::ComboBox::from_id_salt((id_prefix, "fps"))
            .selected_text(prefs.screen_fps.to_string())
            .width(62.0)
            .show_ui(ui, |ui| {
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
            })
            .response
            .on_hover_text("Hvor mange billeder i sekundet. 60 giver mere flydende video.");
        ui.label(egui::RichText::new("Internetbrug").color(MUTED).size(12.0));
        let bitrate = ui
            .add(
                egui::DragValue::new(&mut prefs.screen_bitrate_kbps)
                    .range(500..=50_000)
                    .speed(250.0)
                    .suffix(" kbit/s"),
            )
            .on_hover_text("Højere tal giver skarpere video, men bruger mere internet.");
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
            .unwrap_or_else(|| "# Kanal".to_string())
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
            .on_hover_text("Luk samtale");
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
    let resp = resp.on_hover_text(format!("Direkte besked med {name}"));
    (resp, closed)
}

fn relative_time(ms: i64) -> String {
    let now = Local::now().timestamp_millis();
    let secs = ((now - ms).max(0) / 1000) as i64;
    if secs < 60 {
        "nu".to_string()
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else if secs < 86_400 {
        format!("{} t", secs / 3600)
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
                "Plugin".to_string()
            } else {
                "Ukendt".to_string()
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
        .unwrap_or_else(|| "Ingen tekst".to_string());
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
        format!("{} svar", thread.reply_count),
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
            state.select_channel(channel.id);
            state.editing = None;
            state.emoji_picker_for = None;
            state.reply_target = None;
            state.thread_open = None;
            state.thread_input.clear();
            state.thread_loading = false;
            state.scroll_to_message = None;
            state.confirm_delete_message = None;
            state.pinned_messages = None;
            state.input_focus = true;
            state.error = None;
            let _ = cmd_tx.send(UiCommand::SelectChannel {
                channel_id: channel.id,
            });
        }
    } else if channel.is_voice() {
        let joined = state.local_voice_channel == Some(channel.id);
        let selected = state.voice_view == Some(channel.id);
        let members: Vec<(i64, String, egui::Color32, bool, bool)> = state
            .voice_members(channel.id)
            .into_iter()
            .map(|(user_id, st)| {
                (
                    user_id,
                    state.user_name(user_id),
                    user_profile_color(state, user_id),
                    st.mic_muted || st.server_muted,
                    st.sound_muted,
                )
            })
            .collect();
        let elapsed = if joined || !members.is_empty() {
            state.voice_elapsed(channel.id)
        } else {
            None
        };
        let label = match &elapsed {
            Some(t) => format!("{}  {}", channel.name, t),
            None => channel.name.clone(),
        };
        let resp = sidebar_row(ui, selected, joined, "🔊", &label, None).on_hover_text(
            if joined {
                "Du er i denne stemmekanal"
            } else {
                "Klik for at deltage"
            },
        );
        if resp.clicked() {
            state.voice_view = Some(channel.id);
            if !joined {
                state.error = None;
                let _ = cmd_tx.send(UiCommand::JoinVoice {
                    channel_id: channel.id,
                    mic_muted: state.pending_mic_muted,
                    sound_muted: state.pending_sound_muted,
                });
            }
        }
        for (id, name, color, mic_muted, sound_muted) in members {
            let clickable = !state.is_deleted_user(id);
            let row = ui.horizontal(|ui| {
                ui.add_space(26.0);
                let tex = state
                    .users
                    .iter()
                    .find(|u| u.id == id)
                    .and_then(|u| images::user_avatar_url(&state.base_url, u))
                    .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                let _ = avatar_tex(ui, &name, Some(color), 8.5, false, tex);
                ui.label(
                    egui::RichText::new(truncate_chars(&name, 18))
                        .color(if id == state.own_user_id { TEXT_SOFT } else { MUTED })
                        .size(12.5),
                );
                let mut flags = Vec::new();
                if mic_muted {
                    flags.push("mic fra");
                }
                if sound_muted {
                    flags.push("lyd fra");
                }
                if !flags.is_empty() {
                    ui.label(
                        egui::RichText::new(flags.join(", "))
                            .color(RED)
                            .size(11.0),
                    );
                }
            });
            if clickable {
                let resp = ui
                    .interact(
                        row.response.rect,
                        ui.id().with(("voice_member", id)),
                        egui::Sense::click(),
                    )
                    .on_hover_text("Vis profil");
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    let pos = egui::pos2(
                        row.response.rect.right() + 8.0,
                        row.response.rect.bottom(),
                    );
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
        return None;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.share_picker_open = false;
        return None;
    }
    let mut close = false;
    let mut share_now = false;
    let mut chosen: Option<CaptureTarget> = state.share_selected;
    let mut tab = state.share_tab;
    let mut prefs_changed = false;

    egui::Window::new("share_picker")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.screen_rect().center())
        .fixed_size([760.0, 580.0])
        .frame(
            egui::Frame::none()
                .fill(SIDEBAR)
                .rounding(12.0)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .inner_margin(egui::Margin::symmetric(20, 18)),
        )
        .show(ctx, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Del din skærm")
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
                egui::RichText::new("Vælg hvilken skærm eller hvilket program du vil dele.")
                    .color(MUTED)
                    .size(12.5),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                for (i, label) in ["Hele skærmen", "Programmer"].iter().enumerate() {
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
                .max_height(326.0)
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
                                    "Ingen åbne programmer fundet. Åbn det program, du vil dele, og prøv igen."
                                } else {
                                    "Ingen skærme fundet."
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
                    Some(t) => format!(
                        "Valgt: {}",
                        state
                            .share_targets
                            .iter()
                            .find(|i| i.target == t)
                            .map(|i| i.title.clone())
                            .unwrap_or_default()
                    ),
                    None => "Vælg en skærm eller et program".to_string(),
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
                                egui::RichText::new("Del").color(WHITE).strong(),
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
                            egui::Button::new(egui::RichText::new("Annuller").color(TEXT))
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
    let members: Vec<(i64, String, egui::Color32, bool, bool)> = state
        .voice_members(channel_id)
        .into_iter()
        .map(|(id, st)| {
            (
                id,
                state.user_name(id),
                user_profile_color(state, id),
                st.mic_muted || st.server_muted,
                st.sound_muted,
            )
        })
        .collect();
    let mut frames = std::mem::take(&mut state.voice_frames);
    let mut frame_keys: Vec<String> = frames.keys().cloned().collect();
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
                "Din skærm".to_string()
            } else if k == "own-camera" {
                "Dit kamera".to_string()
            } else if let Some(rest) = k.strip_prefix("screen:") {
                format!("Skærm: {}", state.user_name(rest.parse().unwrap_or(0)))
            } else if let Some(rest) = k.strip_prefix("video:") {
                format!("Kamera: {}", state.user_name(rest.parse().unwrap_or(0)))
            } else {
                k.clone()
            };
            (k.clone(), label)
        })
        .collect();

    // Refresh the list of apps that can be chosen as screen-audio source.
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

    let mut update: Option<(bool, bool)> = None;
    let mut toggle_cam = false;
    let mut leave = false;
    if joined {
        // Bottom control box, Discord style floating on the background.
        egui::TopBottomPanel::bottom("voice_controls")
            .resizable(false)
            .default_height(132.0)
            .frame(egui::Frame::none().fill(BG))
            .show_inside(ui, |ui| {
                ui.add_space(6.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    egui::Frame::none()
                        .fill(CARD_DARK)
                        .stroke(egui::Stroke::new(1.0, BORDER))
                        .rounding(12.0)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                                let mic_on = !own_state.mic_muted;
                                if ui
                                    .add(
                                        egui::Button::new(if mic_on {
                                            "Mikrofon til"
                                        } else {
                                            "Mikrofon fra"
                                        })
                                        .min_size(egui::vec2(94.0, 36.0))
                                        .fill(if mic_on { GREEN_BG } else { RED_BG }),
                                    )
                                    .on_hover_text("Slå mikrofonen til eller fra")
                                    .clicked()
                                {
                                    update =
                                        Some((!own_state.mic_muted, own_state.sound_muted));
                                }
                                let sound_on = !own_state.sound_muted;
                                if ui
                                    .add(
                                        egui::Button::new(if sound_on {
                                            "Lyd til"
                                        } else {
                                            "Lyd fra"
                                        })
                                        .min_size(egui::vec2(78.0, 36.0))
                                        .fill(if sound_on { GREEN_BG } else { RED_BG }),
                                    )
                                    .on_hover_text("Slå lyden til eller fra")
                                    .clicked()
                                {
                                    update =
                                        Some((own_state.mic_muted, !own_state.sound_muted));
                                }
                                if ui
                                    .add(
                                        egui::Button::new(if own_state.webcam_enabled {
                                            "Kamera til"
                                        } else {
                                            "Kamera"
                                        })
                                        .min_size(egui::vec2(76.0, 36.0))
                                        .fill(if own_state.webcam_enabled {
                                            GREEN_BG
                                        } else {
                                            CARD
                                        }),
                                    )
                                    .on_hover_text("Slå kameraet til eller fra")
                                    .clicked()
                                {
                                    toggle_cam = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(if own_state.sharing_screen {
                                            "Skærm til"
                                        } else {
                                            "Skærm"
                                        })
                                        .min_size(egui::vec2(76.0, 36.0))
                                        .fill(if own_state.sharing_screen {
                                            GREEN_BG
                                        } else {
                                            CARD
                                        }),
                                    )
                                    .on_hover_text(if own_state.sharing_screen {
                                        "Stop skærmdelingen"
                                    } else {
                                        "Vælg skærm eller program at dele"
                                    })
                                    .clicked()
                                {
                                    state.error = None;
                                    if own_state.sharing_screen {
                                        let _ = cmd_tx.send(UiCommand::ToggleScreenShare {
                                            audio_pid: state.share_audio_pid,
                                            audio_enabled: state.prefs.share_system_audio,
                                            quality: state.screen_quality,
                                            target: state.capture_target,
                                        });
                                    } else {
                                        open_share_picker(state);
                                    }
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("Afbryd").color(WHITE),
                                        )
                                        .min_size(egui::vec2(78.0, 36.0))
                                        .fill(RED),
                                    )
                                    .on_hover_text("Forlad opkaldet")
                                    .clicked()
                                {
                                    leave = true;
                                }
                            });
                            ui.add_space(6.0);
                            if !state.prefs.share_system_audio {
                                ui.label(
                                    egui::RichText::new(
                                        "Skærmlyd er slået fra i Enheder.",
                                    )
                                    .color(MUTED)
                                    .size(12.0),
                                );
                            }
                            ui.add_enabled_ui(state.prefs.share_system_audio, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("Skærmlyd:")
                                        .color(MUTED)
                                        .size(12.0),
                                );
                                let selected = state
                                    .share_audio_pid
                                    .and_then(|pid| {
                                        state
                                            .share_audio_apps
                                            .iter()
                                            .find(|a| a.pid == pid)
                                            .map(|a| a.name.clone())
                                    })
                                    .unwrap_or_else(|| "Hele systemet".to_string());
                                let apps: Vec<(u32, String)> = state
                                    .share_audio_apps
                                    .iter()
                                    .map(|a| (a.pid, a.name.clone()))
                                    .collect();
                                let combo_w =
                                    (ui.available_width() - 4.0).clamp(100.0, 210.0);
                                ui.add_enabled_ui(!own_state.sharing_screen, |ui| {
                                    egui::ComboBox::from_id_salt("share-audio-source")
                                        .selected_text(selected)
                                        .width(combo_w)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut state.share_audio_pid,
                                                None,
                                                "Hele systemet",
                                            );
                                            for (pid, name) in apps {
                                                ui.selectable_value(
                                                    &mut state.share_audio_pid,
                                                    Some(pid),
                                                    name,
                                                );
                                            }
                                        })
                                        .response
                                        .on_hover_text(
                                            "Al systemlyd undtagen Sharkord. Vælg et spil eller en app for kun at dele dens lyd.",
                                        );
                                });
                            });
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new("Kvalitet:")
                                        .color(MUTED)
                                        .size(12.0),
                                );
                                ui.add_enabled_ui(!own_state.sharing_screen, |ui| {
                                    if screen_quality_controls(ui, &mut state.prefs, "voice") {
                                        state.screen_quality =
                                            screen_quality_from_prefs(&state.prefs);
                                    }
                                });
                            });
                        });
                });
            });
    }

    egui::Frame::none()
        .inner_margin(egui::Margin::symmetric(16, 8))
        .show(ui, |ui| {
            if let Some(err) = state.error.clone() {
                egui::Frame::none()
                    .fill(RED_BG)
                    .rounding(6.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.colored_label(egui::Color32::from_rgb(248, 160, 160), err);
                    });
                ui.add_space(6.0);
            }
            let panel_width = ui.available_width();
            let panel_height = ui.available_height().max(120.0);
            egui::Frame::none()
                .fill(RAIL)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .rounding(10.0)
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.set_min_size(egui::vec2(
                        (panel_width - 24.0).max(60.0),
                        (panel_height - 24.0).max(60.0),
                    ));
                    if !frame_keys.is_empty() {
                        let inner_w = (panel_width - 24.0).max(60.0);
                        let inner_h = (panel_height - 24.0).max(60.0);
                        ui.vertical(|ui| {
                            ui.set_width(inner_w);
                            let n = frame_keys.len() as f32;
                            let max_h = ((inner_h - 24.0 * (n - 1.0)) / n).max(80.0);
                            for key in &frame_keys {
                                let Some(fr) = frames.get_mut(key) else {
                                    continue;
                                };
                                if let Some(label) = frame_labels.get(key) {
                                    ui.label(
                                        egui::RichText::new(label).color(MUTED).size(12.0),
                                    );
                                }
                                let aspect = fr.width as f32 / fr.height.max(1) as f32;
                                let mut w = inner_w;
                                let mut h = w / aspect;
                                if h > max_h {
                                    h = max_h;
                                    w = h * aspect;
                                }
                                if let Some(tex_id) =
                                    ensure_voice_texture(ui.ctx(), key, fr)
                                {
                                    ui.add(
                                        egui::Image::new(egui::load::SizedTexture::new(
                                            tex_id,
                                            egui::vec2(w, h),
                                        ))
                                        .rounding(8.0),
                                    );
                                }
                                ui.add_space(10.0);
                            }
                        });
                    } else if members.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(((panel_height - 24.0 - 20.0) / 2.0).max(0.0));
                            ui.label(
                                egui::RichText::new("Ingen i stemmekanalen endnu.")
                                    .color(MUTED),
                            );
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
                        let spacing = 10.0;
                        let tile_w = ((panel_width - 24.0
                            - spacing * (cols as f32 - 1.0))
                            / cols as f32)
                            .max(120.0);
                        let tile_h = ((panel_height - 24.0
                            - spacing * (rows as f32 - 1.0))
                            / rows as f32)
                            .max(120.0);
                        let avatar_radius = if count == 1 { 72.0 } else { 42.0 };
                        egui::Grid::new("voice_tiles")
                            .spacing([spacing, spacing])
                            .num_columns(cols)
                            .show(ui, |ui| {
                                for (i, (id, name, color, mic_muted, sound_muted)) in
                                    members.iter().enumerate()
                                {
                                    let tile = egui::Frame::none()
                                        .fill(CARD_DARK)
                                        .rounding(10.0)
                                        .inner_margin(8.0)
                                        .show(ui, |ui| {
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(tile_w - 16.0, tile_h - 16.0),
                                                egui::Layout::top_down(
                                                    egui::Align::Center,
                                                ),
                                                |ui| {
                                                    let block = avatar_radius * 2.0 + 46.0;
                                                    let top = ((tile_h - 16.0 - block) / 2.0)
                                                        .max(8.0);
                                                    ui.add_space(top);
                                                    let tex = state
                                                        .users
                                                        .iter()
                                                        .find(|u| u.id == *id)
                                                        .and_then(|u| {
                                                            images::user_avatar_url(
                                                                &state.base_url,
                                                                u,
                                                            )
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
                                                    ui.add_space(8.0);
                                                    ui.label(
                                                        egui::RichText::new(name)
                                                            .strong()
                                                            .size(16.0)
                                                            .color(TEXT),
                                                    );
                                                    let mut flags = Vec::new();
                                                    if *id == own_user_id {
                                                        flags.push("dig");
                                                    }
                                                    if *mic_muted {
                                                        flags.push("mikrofon fra");
                                                    }
                                                    if *sound_muted {
                                                        flags.push("lyd fra");
                                                    }
                                                    if !flags.is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(
                                                                flags.join(" · "),
                                                            )
                                                            .color(MUTED)
                                                            .size(12.0),
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                    if !state.is_deleted_user(*id) {
                                        let resp = ui
                                            .interact(
                                                tile.response.rect,
                                                ui.id().with(("voice_tile", *id)),
                                                egui::Sense::click(),
                                            )
                                            .on_hover_text("Vis profil");
                                        if resp.hovered() {
                                            ui.ctx().set_cursor_icon(
                                                egui::CursorIcon::PointingHand,
                                            );
                                        }
                                        if resp.clicked() {
                                            let pos = egui::pos2(
                                                tile.response.rect.left(),
                                                tile.response.rect.top(),
                                            );
                                            open_user_popover(
                                                state,
                                                *id,
                                                pos,
                                                egui::Align2::LEFT_TOP,
                                            );
                                        }
                                    }
                                    if (i + 1) % cols == 0 {
                                        ui.end_row();
                                    }
                                }
                            });
                    }
                });
        });
    state.voice_frames = frames;

    if !joined {
        ui.add_space(6.0);
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new("Forbinder til stemmekanalen...").color(MUTED),
            );
            ui.add_space(4.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Deltag i stemmekanalen").color(WHITE),
                    )
                    .fill(BLURPLE),
                )
                .on_hover_text("Prøv at deltage igen")
                .clicked()
            {
                state.error = None;
                let _ = cmd_tx.send(UiCommand::JoinVoice {
                    channel_id,
                    mic_muted: state.pending_mic_muted,
                    sound_muted: state.pending_sound_muted,
                });
            }
            let mut pending_mic = state.pending_mic_muted;
            let mut pending_sound = state.pending_sound_muted;
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(if pending_mic {
                            "Mikrofon fra"
                        } else {
                            "Mikrofon til"
                        })
                        .fill(if pending_mic { RED_BG } else { CARD }),
                    )
                    .on_hover_text("Vælg om din mikrofon skal være slået fra, når du deltager")
                    .clicked()
                {
                    pending_mic = !pending_mic;
                }
                if ui
                    .add(
                        egui::Button::new(if pending_sound {
                            "Lyd fra"
                        } else {
                            "Lyd til"
                        })
                        .fill(if pending_sound { RED_BG } else { CARD }),
                    )
                    .on_hover_text("Vælg om du vil høre lyd, når du deltager")
                    .clicked()
                {
                    pending_sound = !pending_sound;
                }
            });
            state.pending_mic_muted = pending_mic;
            state.pending_sound_muted = pending_sound;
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
        let _ = cmd_tx.send(UiCommand::ToggleCamera);
    }
    if leave {
        let _ = cmd_tx.send(UiCommand::LeaveVoice);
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
    resp.on_hover_text("Luk").clicked()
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

/// Show standard Sharkord shortcodes (like "+1" or "tada") as emoji.
/// All GitHub/Discord shortcodes are in the emoji table; unknown codes fall
/// back to `:code:`.
fn emoji_display(code: &str) -> String {
    if code.chars().any(|c| !c.is_ascii_graphic()) {
        return code.to_string();
    }
    if let Some(glyph) = crate::emojis::glyph_for_shortcode(code) {
        return glyph.to_string();
    }
    match code {
        "thumbsup" | "thumbs_up" => crate::emojis::glyph_for_shortcode("+1")
            .unwrap_or("👍")
            .to_string(),
        "thumbsdown" | "thumbs_down" => crate::emojis::glyph_for_shortcode("-1")
            .unwrap_or("👎")
            .to_string(),
        _ => format!(":{code}:"),
    }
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

    let query = search.trim().to_lowercase();
    let mut items: Vec<PickerItem> = Vec::new();
    if !query.is_empty() {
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
    } else if category == crate::emojis::CUSTOM_CATEGORY {
        for (name, url) in &custom {
            items.push(PickerItem::Custom {
                name: name.clone(),
                url: url.clone(),
            });
        }
    } else if category == 0 {
        for code in &recent {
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

    let area = egui::Area::new(egui::Id::new(id_salt))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(SIDEBAR)
                .stroke(egui::Stroke::new(1.0, BORDER))
                .rounding(10.0)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(336.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Emoji")
                                .strong()
                                .color(TEXT)
                                .size(13.0),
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
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut search)
                            .hint_text("Søg emoji...")
                            .desired_width(316.0)
                            .text_color(TEXT),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
                        for (i, cat) in crate::emojis::CATEGORIES.iter().enumerate() {
                            if i == 0 && recent.is_empty() {
                                continue;
                            }
                            let selected = query.is_empty() && category == i;
                            let btn = egui::Button::new(
                                egui::RichText::new(cat.icon).size(15.0),
                            )
                            .fill(if selected { SEL_BG } else { CARD_DARK })
                            .stroke(if selected {
                                egui::Stroke::new(1.0, BORDER)
                            } else {
                                egui::Stroke::NONE
                            })
                            .min_size(egui::vec2(28.0, 26.0));
                            if ui.add(btn).on_hover_text(cat.label).clicked() {
                                category = i;
                            }
                        }
                        if !custom.is_empty() {
                            let selected = query.is_empty()
                                && category == crate::emojis::CUSTOM_CATEGORY;
                            let btn = egui::Button::new(
                                egui::RichText::new("★").size(14.0),
                            )
                            .fill(if selected { SEL_BG } else { CARD_DARK })
                            .stroke(if selected {
                                egui::Stroke::new(1.0, BORDER)
                            } else {
                                egui::Stroke::NONE
                            })
                            .min_size(egui::vec2(28.0, 26.0));
                            if ui
                                .add(btn)
                                .on_hover_text("Serverens egne emojis")
                                .clicked()
                            {
                                category = crate::emojis::CUSTOM_CATEGORY;
                            }
                        }
                    });
                    ui.separator();
                    let title = if !query.is_empty() {
                        format!("Søgeresultat ({})", items.len())
                    } else if category == crate::emojis::CUSTOM_CATEGORY {
                        "Serverens emojis".to_string()
                    } else {
                        crate::emojis::CATEGORIES[category.min(8)].label.to_string()
                    };
                    ui.label(egui::RichText::new(title).color(MUTED).size(11.0));
                    if items.is_empty() {
                        ui.add_space(18.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new("Ingen emojis fundet.")
                                    .color(MUTED)
                                    .size(12.0),
                            );
                        });
                        ui.add_space(18.0);
                    } else {
                        let row_count = (items.len() + 7) / 8;
                        ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
                        egui::ScrollArea::vertical()
                            .max_height(252.0)
                            .auto_shrink([false, false])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                            )
                            .show_rows(ui, 34.0, row_count, |ui, row_range| {
                                for row in row_range {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing =
                                            egui::vec2(2.0, 0.0);
                                        let start = row * 8;
                                        let end = ((row + 1) * 8).min(items.len());
                                        for item in &items[start..end] {
                                            match item {
                                                PickerItem::Native { shortcode, glyph } => {
                                                    let (rect, resp) = ui.allocate_exact_size(
                                                        egui::vec2(36.0, 32.0),
                                                        egui::Sense::click(),
                                                    );
                                                    if resp.hovered() {
                                                        ui.painter().rect_filled(
                                                            rect,
                                                            5.0,
                                                            HOVER,
                                                        );
                                                    }
                                                    ui.painter().text(
                                                        rect.center(),
                                                        egui::Align2::CENTER_CENTER,
                                                        *glyph,
                                                        egui::FontId::proportional(20.0),
                                                        TEXT,
                                                    );
                                                    let resp = resp
                                                        .on_hover_text(format!(":{shortcode}:"));
                                                    if resp.clicked() {
                                                        picked = Some(shortcode.to_string());
                                                    }
                                                }
                                                PickerItem::Custom { name, url } => {
                                                    let (rect, resp) = ui.allocate_exact_size(
                                                        egui::vec2(36.0, 32.0),
                                                        egui::Sense::click(),
                                                    );
                                                    if resp.hovered() {
                                                        ui.painter().rect_filled(
                                                            rect,
                                                            5.0,
                                                            HOVER,
                                                        );
                                                    }
                                                    let tex = url.as_ref().and_then(|u| {
                                                        images.texture(ctx, cmd_tx, u)
                                                    });
                                                    if let Some(tex) = tex {
                                                        let img_rect =
                                                            egui::Rect::from_center_size(
                                                                rect.center(),
                                                                egui::vec2(22.0, 22.0),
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
                                                    } else {
                                                        ui.painter().text(
                                                            rect.center(),
                                                            egui::Align2::CENTER_CENTER,
                                                            "?",
                                                            egui::FontId::proportional(16.0),
                                                            MUTED,
                                                        );
                                                    }
                                                    let resp =
                                                        resp.on_hover_text(format!(":{name}:"));
                                                    if resp.clicked() {
                                                        picked = Some(name.clone());
                                                    }
                                                }
                                            }
                                        }
                                    });
                                }
                            });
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
        let frame = egui::Frame::none()
            .fill(CARD_DARK)
            .rounding(4.0)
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
                .on_hover_text(format!("Åbn i browseren: {url}"));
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
        Some(u) if u.is_deleted() => "Slettet bruger".to_string(),
        Some(u) => u.name.clone(),
        None => {
            if message.plugin_id.is_some() {
                "Plugin".to_string()
            } else if let Some(id) = message.user_id {
                state.user_name(id)
            } else {
                "Ukendt".to_string()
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
            let avatar_resp = avatar_resp.on_hover_text("Send direkte besked");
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
                        name.push_str(" (dig)");
                    }
                    ui.label(egui::RichText::new(name).strong().size(14.5).color(TEXT));
                    ui.label(egui::RichText::new(&time).color(MUTED).size(11.0));
                    if let Some((_, text)) = state.editing.as_mut() {
                        let resp = ui.add(
                            egui::TextEdit::singleline(text)
                                .desired_width(340.0)
                                .hint_text("Rediger besked..."),
                        );
                        let enter = resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Gem").color(WHITE).strong(),
                                )
                                .fill(BLURPLE),
                            )
                            .clicked()
                            || enter
                        {
                            save_text = Some(text.clone());
                        }
                        if ui.button("Annuller").clicked() {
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
                    .unwrap_or_else(|| "Ukendt".to_string());
                let snippet = sharkord_core::html::html_to_text(
                    reply.get("content").and_then(Value::as_str).unwrap_or(""),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "↪ Svar til {reply_author}: {}",
                        truncate_chars(&snippet, 90)
                    ))
                    .color(MUTED)
                    .size(11.5),
                );
            }
            ui.horizontal_wrapped(|ui| {
                let mut name = author.clone();
                if own {
                    name.push_str(" (dig)");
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
                        .on_hover_text("Send direkte besked");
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
                    ui.label(egui::RichText::new("(redigeret)").color(MUTED).size(11.0));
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
                        let custom_tex = images::find_custom_emoji(state, &reaction.emoji)
                            .and_then(|e| images::emoji_file_url(&state.base_url, e))
                            .and_then(|url| images.texture(ctx, cmd_tx, &url));
                        let clicked = if let Some(tex) = custom_tex {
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
                                egui::RichText::new(format!("{} svar", count))
                                    .color(BLURPLE)
                                    .size(12.0),
                            )
                            .fill(egui::Color32::TRANSPARENT),
                        )
                        .on_hover_text("Åbn tråd")
                        .clicked()
                    {
                        thread_clicked = true;
                    }
                    if followed_unread > 0 {
                        ui.label(
                            egui::RichText::new(format!("{} nye", followed_unread.min(99)))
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

    // Discord-style hover toolbar: actions only show for the message under the pointer.
    let can_actions = can_manage || can_edit || can_pin || can_react || can_send;
    let msg_rect = msg_resp.response.rect;
    let direct_hover = msg_resp.response.hovered();
    let was_hovered = state.hovered_message == Some(message.id);
    if direct_hover {
        state.hovered_message = Some(message.id);
    }
    let clip = ui.clip_rect();
    let visible = msg_rect.bottom() > clip.top() && msg_rect.top() < clip.bottom();
    let show_actions = visible
        && !editing_this
        && can_actions
        && (direct_hover || was_hovered || picking);
    let mut toolbar_hovered = false;
    if show_actions {
        let top = msg_rect
            .top()
            .clamp(clip.top() + 4.0, (clip.bottom() - 32.0).max(clip.top() + 4.0));
        let area = egui::Area::new(egui::Id::new(("msg_actions", message.id)))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::RIGHT_TOP)
            .fixed_pos(egui::pos2(clip.right() - 6.0, top))
            .constrain_to(clip)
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
                    egui::Frame::none()
                        .fill(CARD_DARK)
                        .stroke(egui::Stroke::new(1.0, BORDER))
                        .rounding(6.0)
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
                                if can_react && action(ui, "Reager") {
                                    start_react_pick = true;
                                }
                                if can_send
                                    && !in_thread
                                    && message.parent_message_id.is_none()
                                    && action(ui, "Svar")
                                {
                                    start_reply = true;
                                }
                                if can_send
                                    && !in_thread
                                    && message.parent_message_id.is_none()
                                    && action(ui, "Tråd")
                                {
                                    open_thread = true;
                                }
                                if can_edit && action(ui, "Rediger") {
                                    start_edit = true;
                                }
                                if can_pin {
                                    let label = if message.pinned == Some(true) {
                                        "Fjern pin"
                                    } else {
                                        "Pin"
                                    };
                                    if action(ui, label) {
                                        toggle_pin = true;
                                    }
                                }
                                if can_manage && action(ui, "Slet") {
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
        let screen = ctx.screen_rect();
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
            state.error = Some("Beskeden kan ikke være tom.".to_string());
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
                .on_hover_text(format!("Åbn i browseren: {target}"))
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
        let text = message.plain_text();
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
                        .on_hover_text(format!("Åbn i browseren: {url}"))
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

impl eframe::App for SharkordApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(ev) = self.ev_rx.try_recv() {
            self.on_event(ctx, ev);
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
        if self.config.prefs.hotkeys_enabled && !ctx.wants_keyboard_input() {
            if let Some(state) = self.state.as_mut() {
                if let Some(vc) = state.local_voice_channel {
                    let own = state
                        .voice_users
                        .get(&vc)
                        .and_then(|m| m.get(&state.own_user_id))
                        .cloned()
                        .unwrap_or_default();
                    let mut toggle: Option<(bool, bool)> = None;
                    if combo_matches(ctx, &self.config.prefs.hotkey_toggle_mic) {
                        toggle = Some((!own.mic_muted, own.sound_muted));
                    } else if combo_matches(ctx, &self.config.prefs.hotkey_toggle_sound) {
                        toggle = Some((own.mic_muted, !own.sound_muted));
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
                } else {
                    if combo_matches(ctx, &self.config.prefs.hotkey_toggle_mic) {
                        state.pending_mic_muted = !state.pending_mic_muted;
                    }
                    if combo_matches(ctx, &self.config.prefs.hotkey_toggle_sound) {
                        state.pending_sound_muted = !state.pending_sound_muted;
                    }
                }
            }
        }

        // Remember the last text channel / DM for Auto-Join Last Channel.
        if let Some(selected) = self.state.as_ref().and_then(|s| s.selected_channel) {
            if self.config.prefs.last_channel_id != Some(selected) {
                self.config.prefs.last_channel_id = Some(selected);
                config::save(&self.config);
            }
        }

        // Keep client preferences saved when they are changed directly in the
        // voice view or the share dialog.
        if let Some(state) = self.state.as_ref() {
            if state.prefs != self.config.prefs {
                self.config.prefs = state.prefs.clone();
                config::save(&self.config);
            }
        }

        if let Some(state) = self.state.as_mut() {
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
            self.ui_session(ctx);
        } else {
            egui::CentralPanel::default().show(ctx, |ui| {
                self.ui_connect(ui);
            });
        }

        // Wake up often so events from the network thread show up quickly.
        ctx.request_repaint_after(Duration::from_millis(80));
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

